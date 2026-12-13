//! # Command tests
//!
//! The commands of `JmapRun` and `JmapRunAsync` on test catalogues over a
//! scripted net module standing in for the servers, through io-http's
//! layer: redirects, connections per origin, the Event Source, and the
//! errors a caller reads.

mod scripted;

use std::{
    error::Error,
    future::Future,
    pin::pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};

use io_free::io::Io;
use io_http::{
    coroutine::{Http, HttpSendError},
    rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN,
    rfc9112::send::Http11SendError,
};
use io_jmap::{
    client::{JmapClientState, JmapRun, JmapRunAsync, error::JmapClientError},
    rfc8620::{
        blob_download::{JmapBlobDownloadError, jmap_blob_download},
        blob_upload::JmapBlobUploadError,
        error::JmapMethodError,
        event_source::{
            JmapCloseAfter, JmapStateChangeParseError,
            subscribe::{JmapEventSourceError, JmapEventSourceEvent, JmapEventSourceOptions},
        },
        get::JmapGetError,
        send::JmapSendError,
        session::{JmapSession, JmapSessionAccountError},
        session_get::JmapSessionGetError,
        set::JmapSetError,
    },
    rfc8621::{
        email::{get::jmap_email_get, set::JmapEmailSetError},
        mailbox::{
            get::{JmapMailboxGetError, jmap_mailbox_get},
            query::JmapMailboxQueryError,
            set::jmap_mailbox_set,
        },
        vacation_response::set::JmapVacationResponseSetError,
    },
};
use io_net::NetError;
use secrecy::SecretString;
use url::Url;

use crate::scripted::{fail, layered, script, send};

const IO: Io<Http> = Io::new();

mod blocking {
    io_free::app! {
        net: crate::scripted::net;
    }
}

mod futures {
    io_free::app_async! {
        net: crate::scripted::net;
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());

    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
    }
}

fn assert_send<T: Send>(_: T) {}

/// A response of `status` carrying `headers` and the JSON `body`.
fn http(status: &str, headers: &[&str], body: &str) -> Vec<u8> {
    let mut head = format!("HTTP/1.1 {status}\r\n");

    for header in headers {
        head.push_str(header);
        head.push_str("\r\n");
    }

    let len = body.len();
    format!("{head}Content-Length: {len}\r\n\r\n{body}").into_bytes()
}

/// A 200 carrying `body`.
fn ok(body: &str) -> Vec<u8> {
    http("200 OK", &[], body)
}

/// A redirect to `location`, with `headers`.
fn redirect(location: &str, headers: &[&str]) -> Vec<u8> {
    let location = format!("Location: {location}");
    let mut all = vec![location.as_str()];
    all.extend_from_slice(headers);
    http("301 Moved Permanently", &all, "")
}

/// A session whose API is on `base`, its blobs on `blobs`, its Event
/// Source a template on `base`.
fn session_json(base: &str, blobs: &str) -> String {
    serde_json::json!({
        "username": "alice",
        "accounts": {},
        "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
        "capabilities": { "urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {} },
        "apiUrl": format!("{base}/api"),
        "downloadUrl": format!("{blobs}/download/{{accountId}}/{{blobId}}/{{name}}"),
        "uploadUrl": format!("{base}/upload/{{accountId}}"),
        "eventSourceUrl": format!("{base}/events?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
        "state": "s",
    })
    .to_string()
}

/// The session of `session_json` on `https://mail.example.com`.
fn session() -> JmapSession {
    let base = "https://mail.example.com";
    serde_json::from_str(&session_json(base, base)).unwrap()
}

/// A `Mailbox/get` response listing `names`.
fn mailboxes(names: &[&str]) -> String {
    let list: Vec<_> = names
        .iter()
        .map(|name| serde_json::json!({ "id": name, "name": name }))
        .collect();

    serde_json::json!({
        "methodResponses": [["Mailbox/get", {
            "accountId": "A",
            "state": "m1",
            "list": list,
            "notFound": [],
        }, "c0"]],
        "sessionState": "s",
    })
    .to_string()
}

/// The head of a chunked event stream and one ping frame (RFC 8620 §7.3).
fn events_with_a_ping() -> Vec<u8> {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream";
    let ping = "event: ping\ndata: {\"interval\":1}\n\n";
    let len = ping.len();
    format!("{head}\r\nTransfer-Encoding: chunked\r\n\r\n{len:x}\r\n{ping}\r\n").into_bytes()
}

fn state() -> JmapClientState {
    JmapClientState::new(SecretString::from("Bearer t"))
}

fn state_with_session(base: &str, blobs: &str) -> JmapClientState {
    let mut state = state();
    let session = serde_json::from_str(&session_json(base, blobs)).unwrap();
    state.session = Some(Arc::new(session));
    state
}

/// Runs a session discovery on `https://mail.example.com` against
/// `replies`, giving its result and the catalogue.
fn session_get(replies: &[Vec<u8>]) -> (Result<String, JmapClientError>, blocking::App<'static>) {
    let mut app = blocking::App::new(&());
    let mut state = state();
    let url: Url = "https://mail.example.com".parse().unwrap();

    app.modules.net.reply(replies.iter().map(Vec::as_slice));
    let username = app.jmap_session_get(&mut state, &url);
    let username = username.map(|session| session.username.clone());

    assert_eq!(
        state.session.as_ref().map(|s| s.username.clone()),
        username.as_ref().ok().cloned()
    );

    (username, app)
}

/// The session request goes on a TLS connection offering `http/1.1`, and
/// the redirect it gets on its origin is followed on that connection.
#[test]
fn session_get_follows_a_same_origin_redirect() {
    let session = session_json("https://mail.example.com", "");
    let (username, app) = session_get(&[redirect("/jmap/session", &[]), ok(&session)]);

    assert_eq!(username.unwrap(), "alice");
    assert_eq!(
        app.modules.net.lines(),
        [
            "GET /.well-known/jmap HTTP/1.1",
            "GET /jmap/session HTTP/1.1"
        ]
    );
    assert_eq!(
        app.modules.net.log[0],
        r#"connect tls mail.example.com:443 ["http/1.1"] 0"#
    );
    assert_eq!(app.modules.net.log.len(), 5);
    app.modules.net.done();
}

#[test]
fn session_get_refuses_a_cross_origin_redirect() {
    let location = "https://other.example.com/jmap/session";
    let (username, app) = session_get(&[redirect(location, &[])]);

    assert!(matches!(
        username,
        Err(JmapClientError::SessionGet(JmapSessionGetError::UnexpectedRedirect(url)))
            if url.as_str() == location
    ));
    assert_eq!(app.modules.net.lines().len(), 1);
}

/// The connection is the layer's: a redirect closing it is followed on a
/// new one.
#[test]
fn session_get_follows_a_redirect_closing_the_connection() {
    let session = session_json("https://mail.example.com", "");
    let closing = redirect("/jmap/session", &["Connection: close"]);
    let (username, app) = session_get(&[closing, ok(&session)]);

    assert_eq!(username.unwrap(), "alice");
    assert_eq!(app.modules.net.lines().len(), 2);
    assert!(app.modules.net.log.contains(&"close 0".to_owned()));
    assert_eq!(
        app.modules.net.log.last().map(String::as_str),
        Some("read 1")
    );
}

#[test]
fn session_get_stops_after_five_redirects() {
    let replies: Vec<_> = (0..6).map(|_| redirect("/jmap/session", &[])).collect();
    let (username, app) = session_get(&replies);

    assert!(matches!(
        username,
        Err(JmapClientError::SessionGet(
            JmapSessionGetError::UnexpectedRedirect(_)
        ))
    ));
    assert_eq!(app.modules.net.lines().len(), 6);
}

/// The commands run on an asynchronous catalogue as on a blocking one,
/// their futures moving onto a spawned task.
#[test]
fn commands_run_as_send_futures() {
    let mut app = futures::App::new(&());
    let mut state = state();
    let url: Url = "https://mail.example.com".parse().unwrap();
    let session = session_json("https://mail.example.com", "");
    app.modules.net.reply([ok(&session).as_slice()]);

    let session = block_on(app.jmap_session_get(&mut state, &url)).unwrap();
    assert_eq!(session.username, "alice");

    let opts = JmapEventSourceOptions::default();
    assert_send(app.jmap_session_get(&mut state, &url));
    assert_send(app.jmap_mailbox_get(&mut state, Default::default()));
    assert_send(app.jmap_email_changes(&mut state, "s1", Default::default()));
    assert_send(app.jmap_event_source_open(
        &mut state,
        &["Email"],
        30,
        JmapCloseAfter::State,
        opts,
    ));
    assert_send(app.jmap_blob_download(&mut state, &url));
}

#[test]
fn a_command_before_the_session_fails_without_a_request() {
    let mut app = blocking::App::new(&());
    let mut state = state();

    let err = app.jmap_mailbox_get(&mut state, Default::default());

    assert!(matches!(err, Err(JmapClientError::MissingSession)));
    assert!(app.modules.net.log.is_empty());
}

/// The session, a mailbox listing and two blobs on another origin: one
/// connection per origin, each kept for the requests after.
#[test]
fn requests_share_one_connection_per_origin() {
    let mut app = blocking::App::new(&());
    let mut state = state();
    let url: Url = "http://api.example.com".parse().unwrap();
    let session = session_json("http://api.example.com", "http://blobs.example.com");

    app.modules.net.reply([
        ok(&session).as_slice(),
        &ok(&mailboxes(&["Inbox"])),
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nB1",
        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nB2",
    ]);

    let session = app.jmap_session_get(&mut state, &url).unwrap();
    let out = app
        .jmap_mailbox_get(&mut state, Default::default())
        .unwrap();
    assert_eq!(out.mailboxes[0].name.as_deref(), Some("Inbox"));

    for blob in ["B1", "B2"] {
        let download_url = session
            .resolve_download_url("A", blob, "x.eml", "message/rfc822")
            .unwrap();
        let data = app.jmap_blob_download(&mut state, &download_url).unwrap();
        assert_eq!(data, blob.as_bytes());
    }

    let connects: Vec<_> = app
        .modules
        .net
        .log
        .iter()
        .filter(|e| e.starts_with("connect"))
        .collect();
    assert_eq!(
        connects,
        [
            "connect api.example.com:80 0",
            "connect blobs.example.com:80 1"
        ]
    );
    app.modules.net.done();
}

/// A blob download redirected on its own origin is followed, one
/// redirected to another origin fails unsent, as io-http's layer replies
/// the coroutine's proposal.
#[test]
fn blob_download_follows_a_redirect_on_its_origin_only() {
    let base = "http://api.example.com";
    let mut app = blocking::App::new(&());
    let mut state = state_with_session(base, base);
    let session = Arc::clone(state.session.as_ref().unwrap());

    app.modules.net.reply([
        redirect("/blobs/B1", &[]).as_slice(),
        &ok("blob B1"),
        &redirect("http://other.example.com/blob", &[]),
    ]);

    let download = |blob| {
        let resolved = session.resolve_download_url("A", blob, "x.eml", "message/rfc822");
        resolved.unwrap()
    };

    let data = app.jmap_blob_download(&mut state, &download("B1")).unwrap();
    assert_eq!(data, b"blob B1");

    let err = app
        .jmap_blob_download(&mut state, &download("B2"))
        .unwrap_err();
    assert!(err.to_string().contains("unexpected redirect"), "{err}");

    assert_eq!(
        app.modules.net.lines(),
        [
            "GET /download/A/B1/x.eml HTTP/1.1",
            "GET /blobs/B1 HTTP/1.1",
            "GET /download/A/B2/x.eml HTTP/1.1",
        ]
    );
    let connects = app
        .modules
        .net
        .log
        .iter()
        .filter(|e| e.starts_with("connect"));
    assert_eq!(
        connects.collect::<Vec<_>>(),
        ["connect api.example.com:80 0"]
    );
}

/// A server sending only pings: each hands control back, so that a caller
/// checks its own stop condition at the server's pace.
#[test]
fn pings_hand_control_back() {
    let mut app = blocking::App::new(&());
    let mut state = state_with_session("http://api.example.com", "");
    app.modules.net.reply([events_with_a_ping().as_slice()]);

    let opts = JmapEventSourceOptions::default();
    let close_after = JmapCloseAfter::No;
    let mut source = app
        .jmap_event_source_open(&mut state, &["Email"], 1, close_after, opts)
        .unwrap();

    let next = app.jmap_event_source_next(&mut state, &mut source);
    assert!(
        matches!(next, Ok(Some(JmapEventSourceEvent::Ping))),
        "{next:?}"
    );

    app.jmap_event_source_close(&mut state, source).unwrap();
    assert_eq!(
        app.modules.net.lines(),
        ["GET /events?types=Email&closeafter=no&ping=1 HTTP/1.1"]
    );
    assert_eq!(
        app.modules.net.log.last().map(String::as_str),
        Some("close 0")
    );
}

/// A source given up without its close, as a caller bailing out with `?`
/// does: its connection is closed before the next command sends.
#[test]
fn dropped_event_source_is_closed_at_the_next_command() {
    let mut app = blocking::App::new(&());
    let mut state = state_with_session("http://api.example.com", "");

    app.modules
        .net
        .reply([events_with_a_ping().as_slice(), &ok(&mailboxes(&[]))]);

    let opts = JmapEventSourceOptions::default();
    let source = app
        .jmap_event_source_open(&mut state, &["Email"], 30, JmapCloseAfter::No, opts)
        .unwrap();

    drop(source);
    app.jmap_mailbox_get(&mut state, Default::default())
        .unwrap();

    assert_eq!(
        app.modules.net.log,
        [
            "connect api.example.com:80 0",
            "write 0",
            "read 0",
            "close 0",
            "connect api.example.com:80 1",
            "write 1",
            "read 1",
        ]
    );
}

/// The same network failure reads the same whatever the method, and a
/// failure of JMAP's own reads as none.
#[test]
fn http_send_error_tells_the_network_from_a_refusal() {
    let session = session();
    let auth = SecretString::from("Bearer t");

    let connect = fail(HttpSendError::Connect(NetError::TimedOut));
    let set = jmap_mailbox_set(IO, &session, &auth, Default::default());
    let err = JmapClientError::from(script(set, vec![connect]).output.unwrap_err());
    assert!(
        matches!(err.http_send_error(), Some(HttpSendError::Connect(_))),
        "{err:?}"
    );

    let lost = fail(HttpSendError::Net(NetError::Eof));
    let get = jmap_email_get(IO, &session, &auth, Vec::new(), Default::default());
    let err = JmapClientError::from(script(get, vec![lost]).output.unwrap_err());
    assert!(
        matches!(err.http_send_error(), Some(HttpSendError::Net(_))),
        "{err:?}"
    );

    let cut = fail(HttpSendError::Send(Http11SendError::Eof));
    let url: Url = "https://mail.example.com/blob".parse().unwrap();
    let download = jmap_blob_download(IO, &auth, &url, HTTP_DEFAULT_MAX_BODY_LEN);
    let err = JmapClientError::from(script(download, vec![cut]).output.unwrap_err());
    assert!(
        matches!(err.http_send_error(), Some(HttpSendError::Send(_))),
        "{err:?}"
    );

    let get = jmap_mailbox_get(IO, &session, &auth, Default::default());
    let err = JmapClientError::from(script(get, vec![send(403, b"")]).output.unwrap_err());
    assert!(err.http_send_error().is_none(), "{err:?}");

    assert!(JmapClientError::MissingSession.http_send_error().is_none());
}

/// A request refused before any byte of it was sent (a scheme the layer
/// does not speak, a credential breaking the head) is no failure of the
/// exchange.
#[test]
fn http_send_error_is_none_for_a_refusal() {
    let max = HTTP_DEFAULT_MAX_BODY_LEN;
    let auth = SecretString::from("Bearer t");
    let ftp: Url = "ftp://mail.example.com/blob".parse().unwrap();
    let download = jmap_blob_download(IO, &auth, &ftp, max);
    let err = JmapClientError::from(layered(download, &[]).0.unwrap_err());
    assert!(err.http_send_error().is_none(), "{err:?}");

    let injected = SecretString::from("Bearer t\r\nX-Injected: 1");
    let url: Url = "https://mail.example.com/blob".parse().unwrap();
    let download = jmap_blob_download(IO, &injected, &url, max);
    let err = JmapClientError::from(layered(download, &[]).0.unwrap_err());
    assert!(err.http_send_error().is_none(), "{err:?}");
}

/// Each message of a chain says its own level once: none repeats the
/// message of the error its `source` returns (GUIDELINES crate-009).
#[test]
fn no_error_message_repeats_its_source() {
    let lost = || HttpSendError::Connect(NetError::Eof);
    let send = || JmapSendError::Send(lost());
    let forbidden = || JmapMethodError::Forbidden { description: None };
    let parse = || serde_json::from_str::<u8>("x").unwrap_err();

    let errors: Vec<Box<dyn Error>> = vec![
        Box::new(send()),
        Box::new(JmapSendError::ParseResponse(parse())),
        Box::new(JmapGetError::Send(send())),
        Box::new(JmapGetError::Method(forbidden())),
        Box::new(JmapSetError::Send(send())),
        Box::new(JmapMailboxGetError::Get(JmapGetError::Send(send()))),
        Box::new(JmapMailboxGetError::Account(JmapSessionAccountError(
            "urn:ietf:params:jmap:mail".into(),
        ))),
        Box::new(JmapMailboxQueryError::Send(send())),
        Box::new(JmapMailboxQueryError::QueryMethod(forbidden())),
        Box::new(JmapEmailSetError::Set(JmapSetError::Method(forbidden()))),
        Box::new(JmapVacationResponseSetError::Send(send())),
        Box::new(JmapSessionGetError::Send(lost())),
        Box::new(JmapSessionGetError::ParseSession(parse())),
        Box::new(JmapEventSourceError::Send(lost())),
        Box::new(JmapEventSourceError::DecodeFrame(
            JmapStateChangeParseError::InvalidJson(parse()),
        )),
        Box::new(JmapBlobDownloadError::Send(lost())),
        Box::new(JmapBlobUploadError::Send(lost())),
        Box::new(JmapClientError::MailboxGet(JmapMailboxGetError::Get(
            JmapGetError::Send(send()),
        ))),
    ];

    for err in errors {
        let mut cur: Option<&dyn Error> = Some(err.as_ref());
        let mut chain = Vec::new();

        while let Some(err) = cur {
            chain.push(err.to_string());
            cur = err.source();
        }

        for pair in chain.windows(2) {
            assert!(!pair[0].contains(&pair[1]), "{chain:#?}");
        }
    }
}
