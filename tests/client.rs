//! The std client against loopback servers, through pimalaya-stream's
//! network host and io-http's layer.

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use io_jmap::{
    client::{JmapClient, JmapClientStd},
    rfc8620::event_source::{JmapCloseAfter, subscribe::JmapEventSourceOptions},
};
use secrecy::SecretString;
use url::Url;

/// Serves `listener`, handing every request on a connection to `answer`
/// with its path, the reader past its body and the connection to write
/// on; `answer` gives whether the connection stays open for the next
/// request. Counts the connections.
fn serve<A>(listener: TcpListener, accepted: Arc<AtomicUsize>, answer: A)
where
    A: Fn(&str, &mut BufReader<TcpStream>, &mut TcpStream) -> bool + Send + Clone + 'static,
{
    for stream in listener.incoming() {
        let stream = stream.unwrap();
        accepted.fetch_add(1, Ordering::SeqCst);
        let answer = answer.clone();

        thread::spawn(move || {
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut out = stream;

            loop {
                let mut line = String::new();

                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }

                let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                let mut len = 0;

                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();

                    if header == "\r\n" {
                        break;
                    }

                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        len = value.trim().parse().unwrap();
                    }
                }

                let mut body = vec![0; len];
                reader.read_exact(&mut body).unwrap();

                if !answer(&path, &mut reader, &mut out) {
                    break;
                }
            }
        });
    }
}

/// Writes a 200 carrying the JSON `body`, the connection kept alive.
fn json(out: &mut TcpStream, body: &str) -> bool {
    let len = body.len();
    let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json";
    write!(out, "{head}\r\nContent-Length: {len}\r\n\r\n{body}").unwrap();
    true
}

/// Writes the head of a chunked event stream.
fn events_head(out: &mut TcpStream) -> std::io::Result<()> {
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream";
    write!(out, "{head}\r\nTransfer-Encoding: chunked\r\n\r\n")
}

/// Writes one ping frame (RFC 8620 §7.3) as a chunk.
fn events_ping(out: &mut TcpStream) -> std::io::Result<()> {
    let ping = "event: ping\ndata: {\"interval\":1}\n\n";
    write!(out, "{:x}\r\n{ping}\r\n", ping.len())
}

/// A session whose API and Event Source are on `base`.
fn session(base: &str) -> String {
    serde_json::json!({
        "username": "alice",
        "accounts": {},
        "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
        "capabilities": { "urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {} },
        "apiUrl": format!("{base}/api"),
        "downloadUrl": "",
        "uploadUrl": "",
        "eventSourceUrl": format!("{base}/events?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
        "state": "s",
    })
    .to_string()
}

/// An empty `Mailbox/get` response.
fn no_mailboxes() -> String {
    serde_json::json!({
        "methodResponses": [["Mailbox/get", {
            "accountId": "A",
            "state": "m1",
            "list": [],
            "notFound": [],
        }, "c0"]],
        "sessionState": "s",
    })
    .to_string()
}

/// The session, a mailbox listing and two blobs on another origin: one
/// connection per origin, each kept for the requests after.
#[test]
fn requests_share_one_connection_per_origin() {
    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let blobs = TcpListener::bind("127.0.0.1:0").unwrap();
    let api_url = format!("http://{}", api.local_addr().unwrap());
    let blob_url = format!("http://{}", blobs.local_addr().unwrap());

    let session = serde_json::json!({
        "username": "alice",
        "accounts": {},
        "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
        "capabilities": { "urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {} },
        "apiUrl": format!("{api_url}/api"),
        "downloadUrl": format!("{blob_url}/download/{{accountId}}/{{blobId}}/{{name}}"),
        "uploadUrl": format!("{api_url}/upload/{{accountId}}"),
        "eventSourceUrl": format!("{api_url}/events"),
        "state": "s",
    })
    .to_string();
    let mailboxes = serde_json::json!({
        "methodResponses": [["Mailbox/get", {
            "accountId": "A",
            "state": "m1",
            "list": [{ "id": "M1", "name": "Inbox" }],
            "notFound": [],
        }, "c0"]],
        "sessionState": "s",
    })
    .to_string();

    let api_connections = Arc::new(AtomicUsize::new(0));
    let blob_connections = Arc::new(AtomicUsize::new(0));

    let accepted = api_connections.clone();
    thread::spawn(move || {
        serve(api, accepted, move |path, _, out| match path {
            "/.well-known/jmap" => json(out, &session),
            _ => json(out, &mailboxes),
        })
    });

    let accepted = blob_connections.clone();
    thread::spawn(move || {
        serve(blobs, accepted, |path, _, out| {
            json(out, &format!("blob at {path}"))
        })
    });

    let url: Url = api_url.parse().unwrap();
    let auth = SecretString::from("Bearer t");
    let mut client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();
    assert_eq!(client.session().unwrap().username, "alice");

    let out = client.mailbox_get(Default::default()).unwrap();
    assert_eq!(out.mailboxes[0].name.as_deref(), Some("Inbox"));

    for blob in ["B1", "B2"] {
        let session = client.session().unwrap();
        let download_url = session
            .resolve_download_url("A", blob, "x.eml", "message/rfc822")
            .unwrap();
        let data = client.blob_download(&download_url).unwrap();
        let expected = format!("blob at /download/A/{blob}/x.eml");
        assert_eq!(String::from_utf8(data).unwrap(), expected);
    }

    assert_eq!(api_connections.load(Ordering::SeqCst), 1);
    assert_eq!(blob_connections.load(Ordering::SeqCst), 1);
}

/// A redirect closing its connection: the layer opens a new one for the
/// request it leads to.
#[test]
fn session_redirect_closing_the_connection_is_followed_on_a_new_one() {
    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", api.local_addr().unwrap());
    let session = session(&base);
    let accepted = Arc::new(AtomicUsize::new(0));

    let connections = accepted.clone();
    thread::spawn(move || {
        serve(api, connections, move |path, _, out| match path {
            "/.well-known/jmap" => {
                let head = "HTTP/1.1 301 Moved Permanently\r\nLocation: /jmap/session";
                write!(
                    out,
                    "{head}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                )
                .unwrap();
                false
            }
            _ => json(out, &session),
        })
    });

    let url: Url = base.parse().unwrap();
    let auth = SecretString::from("Bearer t");
    let client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();

    assert_eq!(client.session().unwrap().username, "alice");
    assert_eq!(accepted.load(Ordering::SeqCst), 2);
}

/// A blob download redirected on its own origin is followed, one
/// redirected to another origin fails unsent, as io-http's layer
/// replies the coroutine's proposal.
#[test]
fn blob_download_follows_a_redirect_on_its_origin_only() {
    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let other = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", api.local_addr().unwrap());
    let other_url = format!("http://{}/blob", other.local_addr().unwrap());

    let session = serde_json::json!({
        "username": "alice",
        "accounts": {},
        "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
        "capabilities": { "urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {} },
        "apiUrl": format!("{base}/api"),
        "downloadUrl": format!("{base}/download/{{accountId}}/{{blobId}}/{{name}}"),
        "uploadUrl": "",
        "eventSourceUrl": "",
        "state": "s",
    })
    .to_string();

    let (served, seen) = mpsc::channel();
    let api_connections = Arc::new(AtomicUsize::new(0));
    let other_connections = Arc::new(AtomicUsize::new(0));

    let accepted = api_connections.clone();
    let location = other_url.clone();
    thread::spawn(move || {
        serve(api, accepted, move |path, _, out| match path {
            "/.well-known/jmap" => json(out, &session),
            "/download/A/B1/x.eml" => {
                let head = "HTTP/1.1 302 Found\r\nLocation: /blobs/B1";
                write!(out, "{head}\r\nContent-Length: 0\r\n\r\n").unwrap();
                true
            }
            "/download/A/B2/x.eml" => {
                let head = format!("HTTP/1.1 302 Found\r\nLocation: {location}");
                write!(out, "{head}\r\nContent-Length: 0\r\n\r\n").unwrap();
                true
            }
            _ => {
                served.send(path.to_owned()).unwrap();
                json(out, &format!("blob at {path}"))
            }
        })
    });

    let accepted = other_connections.clone();
    thread::spawn(move || serve(other, accepted, |_, _, out| json(out, "elsewhere")));

    let url: Url = base.parse().unwrap();
    let auth = SecretString::from("Bearer t");
    let mut client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();

    let download = |client: &JmapClientStd, blob| {
        let session = client.session().unwrap();
        let resolved = session.resolve_download_url("A", blob, "x.eml", "message/rfc822");
        resolved.unwrap()
    };

    let followed = download(&client, "B1");
    let data = client.blob_download(&followed).unwrap();
    assert_eq!(String::from_utf8(data).unwrap(), "blob at /blobs/B1");
    assert_eq!(seen.try_recv().unwrap(), "/blobs/B1");

    let refused = download(&client, "B2");
    let err = client.blob_download(&refused).unwrap_err();
    assert!(err.to_string().contains("unexpected redirect"), "{err}");
    assert_eq!(other_connections.load(Ordering::SeqCst), 0);
}

/// A server sending only pings: each hands control back, so that a
/// caller checks its own stop condition at the server's pace.
#[test]
fn pings_hand_control_back() {
    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", api.local_addr().unwrap());
    let session = session(&base);

    thread::spawn(move || {
        serve(api, Default::default(), move |path, _, out| {
            if !path.starts_with("/events") {
                return json(out, &session);
            }

            if events_head(out).is_err() {
                return false;
            }

            while events_ping(out).is_ok() {
                thread::sleep(Duration::from_millis(100));
            }

            false
        })
    });

    let (tx, rx) = mpsc::channel();

    thread::spawn(move || {
        let url: Url = base.parse().unwrap();
        let auth = SecretString::from("Bearer t");
        let mut client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();
        let opts = JmapEventSourceOptions::default();
        let close_after = JmapCloseAfter::No;
        let mut source = client
            .event_source_open(&["Email"], 1, close_after, opts)
            .unwrap();

        let next = client.event_source_next(&mut source);
        let _ = tx.send(format!("{next:?}"));
        let _ = client.event_source_close(source);
    });

    let next = rx.recv_timeout(Duration::from_secs(5));
    assert_eq!(next.as_deref(), Ok("Ok(Some(Ping))"), "blocked after pings");
}

/// A source given up without its close, as a caller bailing out with `?`
/// does: the client closes its connection at its next request.
#[test]
fn dropped_event_source_is_closed_at_the_next_request() {
    let api = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", api.local_addr().unwrap());
    let session = session(&base);
    let events_closed = Arc::new(AtomicBool::new(false));

    let closed = events_closed.clone();
    thread::spawn(move || {
        serve(api, Default::default(), move |path, reader, out| {
            if path.starts_with("/.well-known") {
                return json(out, &session);
            }

            if !path.starts_with("/events") {
                return json(out, &no_mailboxes());
            }

            events_head(out).unwrap();
            events_ping(out).unwrap();
            let _ = reader.read_to_end(&mut Vec::new());
            closed.store(true, Ordering::SeqCst);
            false
        })
    });

    let url: Url = base.parse().unwrap();
    let auth = SecretString::from("Bearer t");
    let mut client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();
    let opts = JmapEventSourceOptions::default();
    let source = client
        .event_source_open(&["Email"], 30, JmapCloseAfter::No, opts)
        .unwrap();

    drop(source);
    client.mailbox_get(Default::default()).unwrap();

    for _ in 0..50 {
        if events_closed.load(Ordering::SeqCst) {
            return;
        }

        thread::sleep(Duration::from_millis(20));
    }

    panic!("the connection of the dropped source is still open");
}
