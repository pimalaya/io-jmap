//! # RFC 8620 tests
//!
//! The core of JMAP through the public API: the coroutines on a scripted host
//! answering with canned HTTP responses, no network, one module per coroutine
//! or type.

extern crate alloc;

mod scripted;

use io_free::io::Io;
use io_http::coroutine::{Http, HttpOutput};
use io_jmap::rfc8620::{
    session::JmapSession,
    session_get::{JmapSessionGetError, jmap_session_get},
};
use secrecy::SecretString;
use url::Url;

use crate::scripted::*;

const IO: Io<Http> = Io::new();

const SESSION_JSON: &[u8] = br#"{
  "username": "user@example.com",
  "accounts": {
    "acc1": {
      "name": "Test Account",
      "isPersonal": true,
      "isReadOnly": false,
      "accountCapabilities": {}
    }
  },
  "primaryAccounts": {
    "urn:ietf:params:jmap:mail": "acc1"
  },
  "capabilities": {
    "urn:ietf:params:jmap:core": {},
    "urn:ietf:params:jmap:mail": {}
  },
  "apiUrl": "https://example.com/jmap/api/",
  "downloadUrl": "https://example.com/jmap/download/{accountId}/{blobId}/{name}?accept={type}",
  "uploadUrl": "https://example.com/jmap/upload/{accountId}/",
  "eventSourceUrl": "https://example.com/jmap/eventsource/?types={types}&closeafter={closeafter}&ping={ping}",
  "state": "s1"
}"#;

fn run_session_get(reply: HttpOutput<'static>) -> Result<JmapSession, JmapSessionGetError> {
    let token = SecretString::from("Bearer test-token");
    let url = Url::parse("http://example.com/jmap/session/").unwrap();
    run(jmap_session_get(IO, &token, &url), reply)
}

#[test]
fn session_get_200() {
    let session = run_session_get(send(200, SESSION_JSON)).unwrap();

    assert_eq!(session.username, "user@example.com");
    assert_eq!(
        session.primary_account_id_for("urn:ietf:params:jmap:mail"),
        "acc1"
    );
}

#[test]
fn session_get_401() {
    let err = run_session_get(send(401, b"{}")).unwrap_err();
    assert!(err.to_string().contains("401"));
}

#[test]
fn session_get_invalid_json() {
    let err = run_session_get(send(200, b"not-json")).unwrap_err();
    assert!(matches!(err, JmapSessionGetError::ParseSession(_)));
}

/// A redirect to another origin is not followed: the credential would go
/// there.
#[test]
fn session_get_redirect() {
    let location = "http://api.example.com/jmap/session/";
    let reply = send_with(301, &[("Location", location)]);

    match run_session_get(reply) {
        Err(JmapSessionGetError::UnexpectedRedirect(url)) => {
            assert_eq!(url.as_str(), location);
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

mod session {
    use alloc::format;

    use io_jmap::rfc8620::session::*;
    use serde_json::{Value, json};

    fn session(capabilities: Value) -> JmapSession {
        serde_json::from_value(json!({
            "username": "",
            "accounts": {},
            "primaryAccounts": {},
            "capabilities": capabilities,
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "https://api.example.com/d/{accountId}/{blobId}/{name}?accept={type}",
            "uploadUrl": "https://api.example.com/u/{accountId}/",
            "eventSourceUrl": "",
            "state": "s1",
        }))
        .unwrap()
    }

    #[test]
    fn account_for_wants_a_named_non_empty_account() {
        let mut session = session(json!({}));
        let missing = JmapSessionAccountError("mail".into());
        assert_eq!(session.account_for("mail"), Err(missing.clone()));

        session.primary_accounts.insert("mail".into(), "".into());
        assert_eq!(session.account_for("mail"), Err(missing));

        session.primary_accounts.insert("mail".into(), "a1".into());
        assert_eq!(session.account_for("mail"), Ok("a1"));
    }

    #[test]
    fn core_limits_read_from_the_capability() {
        let session = session(json!({
            "urn:ietf:params:jmap:core": {
                "maxSizeUpload": 50000000,
                "maxObjectsInGet": 1000,
                "collationAlgorithms": ["i;ascii-casemap"],
            },
        }));

        let core = session.core_capability();

        assert_eq!(core.max_size_upload, Some(50_000_000));
        assert_eq!(core.max_objects_in_get, Some(1000));
        assert_eq!(core.max_objects_in_set, None);
        assert_eq!(core.collation_algorithms, ["i;ascii-casemap"]);
    }

    #[test]
    fn no_core_capability_reads_as_no_limit() {
        let core = session(json!({})).core_capability();

        assert_eq!(core.max_objects_in_get, None);
        assert!(core.collation_algorithms.is_empty());
    }

    #[test]
    fn templates_leave_no_variable_and_encode_ids() {
        let session = session(json!({}));

        let upload = session.resolve_upload_url("u42").unwrap();
        let download = session
            .resolve_download_url("u42", "a/b c", "message.eml", "message/rfc822")
            .unwrap();

        assert_eq!(upload.as_str(), "https://api.example.com/u/u42/");
        assert_eq!(
            download.as_str(),
            "https://api.example.com/d/u42/a%2Fb%20c/message.eml?accept=message%2Frfc822"
        );
    }

    /// The URLs a server hands out may carry a token in their userinfo or
    /// query, which the debug output of a session leaves out.
    #[test]
    fn debug_keeps_no_url_secret() {
        let secret = "https://alice:hunter2@api.example.com/jmap/?token=s3cr3t";
        let mut session = session(json!({}));
        session.api_url = secret.parse().unwrap();
        session.download_url = secret.into();
        session.upload_url = secret.into();
        session.event_source_url = secret.into();

        let debug = format!("{session:?}");

        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
        let shown = "https://[REDACTED]@api.example.com/jmap/?token=[REDACTED]";
        assert!(debug.contains(shown), "{debug}");
    }
}

mod session_get {
    use alloc::{
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    use io_free::io::Io;
    use io_http::{
        coroutine::{Http, HttpOutput, HttpRedirectDecision, HttpYield},
        rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN,
    };
    use io_jmap::rfc8620::{session::JmapSession, session_get::*};
    use secrecy::SecretString;
    use url::Url;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn make_url() -> Url {
        "https://api.example.com/".parse().unwrap()
    }

    fn session_json() -> &'static [u8] {
        br#"{
            "capabilities": {},
            "accounts": {},
            "primaryAccounts": {},
            "username": "alice",
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "https://api.example.com/jmap/download/{accountId}/{blobId}/{name}?accept={type}",
            "uploadUrl": "https://api.example.com/jmap/upload/{accountId}/",
            "eventSourceUrl": "https://api.example.com/jmap/eventsource/?types={types}&closeafter={closeafter}&ping={ping}",
            "state": "abc"
        }"#
    }

    fn session_get(
        url: &Url,
        replies: Vec<HttpOutput<'static>>,
    ) -> Run<Result<JmapSession, JmapSessionGetError>> {
        let auth = SecretString::from("Bearer test");
        script(jmap_session_get(IO, &auth, url), replies)
    }

    fn run(reply: HttpOutput<'static>) -> Result<JmapSession, JmapSessionGetError> {
        session_get(&make_url(), vec![reply]).output
    }

    fn paths(run: &Run<Result<JmapSession, JmapSessionGetError>>) -> Vec<String> {
        let requests = run.requests();
        let paths = requests.iter().map(|request| {
            assert_eq!(request.method, "GET");
            format!("{}{}", request.url.host_str().unwrap(), request.url.path())
        });
        paths.collect()
    }

    fn redirect(location: &str) -> HttpOutput<'static> {
        send_with(301, &[("Location", location)])
    }

    #[test]
    fn success_returns_ok() {
        let session = run(ok(session_json())).unwrap();
        assert_eq!(session.username, "alice");
    }

    #[test]
    fn http_error_returns_status() {
        let err = run(send(401, b"")).unwrap_err();
        assert!(matches!(err, JmapSessionGetError::HttpStatus(401)));
    }

    #[test]
    fn redirect_yields_redirect() {
        let location = "https://api2.example.com/.well-known/jmap";
        let err = run(redirect(location)).unwrap_err();

        match err {
            JmapSessionGetError::UnexpectedRedirect(url) => {
                assert_eq!(url.host_str(), Some("api2.example.com"));
            }
            err => panic!("expected UnexpectedRedirect, got {err:?}"),
        }
    }

    #[test]
    fn invalid_json_returns_parse_error() {
        let err = run(ok(b"{not json")).unwrap_err();
        assert!(matches!(err, JmapSessionGetError::ParseSession(_)));
    }

    #[test]
    fn uses_well_known_path_for_base_url() {
        let run = session_get(&make_url(), vec![ok(session_json())]);
        assert!(run.wire().contains("/.well-known/jmap"));
    }

    #[test]
    fn request_host_keeps_the_port() {
        let url = "https://api.example.com:8443/".parse().unwrap();
        let run = session_get(&url, vec![ok(session_json())]);
        let req = run.wire().to_ascii_lowercase();
        assert!(req.contains("\r\nhost: api.example.com:8443\r\n"), "{req}");
    }

    #[test]
    fn same_origin_redirect_is_followed_with_the_credential() {
        let replies = vec![redirect("/jmap/session"), ok(session_json())];
        let run = session_get(&make_url(), replies);

        assert_eq!(run.output.as_ref().unwrap().username, "alice");
        assert_eq!(
            paths(&run),
            [
                "api.example.com/.well-known/jmap",
                "api.example.com/jmap/session"
            ]
        );

        for request in run.requests() {
            let auth = request
                .headers
                .iter()
                .find(|(name, _)| name == "Authorization");
            assert_eq!(auth.map(|(_, value)| value.as_str()), Some("Bearer test"));
        }
    }

    #[test]
    fn sixth_redirect_is_refused() {
        let replies = (0..6).map(|_| redirect("/jmap/session")).collect();
        let run = session_get(&make_url(), replies);

        assert!(matches!(
            run.output,
            Err(JmapSessionGetError::UnexpectedRedirect(_))
        ));
        assert_eq!(run.requests().len(), 6);
    }

    /// The redirect not followed keeps the userinfo of the URL it came
    /// from, which the message leaves out, with the query.
    #[test]
    fn redirect_error_keeps_no_userinfo() {
        let url = "https://alice:hunter2@api.example.com/".parse().unwrap();
        let replies = (0..6)
            .map(|_| redirect("/jmap/session?token=s3cr3t"))
            .collect();
        let err = session_get(&url, replies).output.unwrap_err();
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(
            matches!(&err, JmapSessionGetError::UnexpectedRedirect(url) if url.password() == Some("hunter2")),
            "{err:?}"
        );
    }

    /// The authorization header values `run` sent, one per request.
    fn auths(run: &Run<Result<JmapSession, JmapSessionGetError>>) -> Vec<Option<String>> {
        let requests = run.requests();
        let auths = requests.iter().map(|request| {
            let auth = request
                .headers
                .iter()
                .find(|(name, _)| name == "Authorization");
            auth.map(|(_, value)| value.clone())
        });
        auths.collect()
    }

    #[test]
    fn redirects_ask_the_host_proposing_by_origin() {
        let replies = vec![redirect("/jmap/session"), ok(session_json())];
        let run = session_get(&make_url(), replies);
        let decides = run.decides();
        assert_eq!(decides.len(), 1);
        assert!(decides[0].same_origin);
        assert_eq!(decides[0].proposed, HttpRedirectDecision::FollowWithAuth);

        let location = "https://www.example.com/.well-known/jmap";
        let run = session_get(&make_url(), vec![redirect(location)]);
        let decides = run.decides();
        assert_eq!(decides.len(), 1);
        assert!(!decides[0].same_origin);
        assert_eq!(decides[0].proposed, HttpRedirectDecision::Stop);
        assert_eq!(decides[0].to.as_str(), location);
    }

    #[test]
    fn host_following_another_origin_with_auth_sends_the_credential() {
        let location = "https://www.example.com/.well-known/jmap";
        let follow = decide(HttpRedirectDecision::FollowWithAuth);
        let replies = vec![redirect(location), follow, ok(session_json())];
        let run = session_get(&make_url(), replies);

        assert_eq!(run.output.as_ref().unwrap().username, "alice");
        assert_eq!(
            paths(&run),
            [
                "api.example.com/.well-known/jmap",
                "www.example.com/.well-known/jmap"
            ]
        );

        let auth = Some(String::from("Bearer test"));
        assert_eq!(auths(&run), [auth.clone(), auth]);
    }

    /// A redirect from https to plain http is never followed, whatever the
    /// host would decide: the host is not asked, and no session read over
    /// http can slip past the insecure URL check.
    #[test]
    fn a_redirect_leaving_https_is_refused_unasked() {
        let location = "http://api.example.com/jmap/session";
        let run = session_get(&make_url(), vec![redirect(location)]);

        assert!(matches!(
            &run.output,
            Err(JmapSessionGetError::UnexpectedRedirect(url)) if url.scheme() == "http"
        ));
        assert_eq!(run.requests().len(), 1);
        assert!(run.decides().is_empty());
    }

    /// A redirect's body counts against the bound: the next hop asks what
    /// it left.
    #[test]
    fn a_redirect_body_counts_against_the_bound() {
        let moved = HttpOutput::Send(Ok(response(
            302,
            &[("Location", "/jmap/session")],
            b"moved",
        )));
        let run = session_get(&make_url(), vec![moved, ok(session_json())]);
        let sends = run.asked.iter().filter_map(|ask| match ask {
            HttpYield::Send(params) => Some(params.max_body_len),
            _ => None,
        });

        assert_eq!(run.output.as_ref().unwrap().username, "alice");
        let max = HTTP_DEFAULT_MAX_BODY_LEN;
        assert_eq!(sends.collect::<Vec<_>>(), [max, max - 5]);
    }

    #[test]
    fn host_following_another_origin_without_auth_drops_the_credential() {
        let location = "https://www.example.com/.well-known/jmap";
        let follow = decide(HttpRedirectDecision::FollowWithoutAuth);
        let replies = vec![redirect(location), follow, ok(session_json())];
        let run = session_get(&make_url(), replies);

        assert_eq!(run.output.as_ref().unwrap().username, "alice");
        assert_eq!(auths(&run), [Some(String::from("Bearer test")), None]);
    }

    #[test]
    fn host_stopping_a_same_origin_redirect_fails_it() {
        let stop = decide(HttpRedirectDecision::Stop);
        let run = session_get(&make_url(), vec![redirect("/jmap/session"), stop]);

        assert!(matches!(
            &run.output,
            Err(JmapSessionGetError::UnexpectedRedirect(url)) if url.path() == "/jmap/session"
        ));
        assert_eq!(run.requests().len(), 1);
    }

    /// The bound holds whatever the host decides: five redirects are
    /// followed, the sixth fails without asking.
    #[test]
    fn redirects_bounded_whatever_the_host_decides() {
        let location = "https://www.example.com/.well-known/jmap";
        let mut replies = Vec::new();

        for _ in 0..5 {
            replies.push(redirect(location));
            replies.push(decide(HttpRedirectDecision::FollowWithAuth));
        }

        replies.push(redirect(location));
        let run = session_get(&make_url(), replies);

        assert!(matches!(
            run.output,
            Err(JmapSessionGetError::UnexpectedRedirect(_))
        ));
        assert_eq!(run.requests().len(), 6);
        assert_eq!(run.decides().len(), 5);
    }

    /// io-http's layer replies what the coroutine proposed: a same-origin
    /// redirect is followed, another is not, as before the decision.
    #[test]
    fn layer_answers_the_decision_with_the_proposal() {
        let auth = SecretString::from("Bearer test");
        let body = session_json();
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        let success = [head.as_bytes(), body].concat();

        let same = b"HTTP/1.1 301 Moved\r\nLocation: /jmap/session\r\nContent-Length: 0\r\n\r\n";
        let url = make_url();
        let coroutine = jmap_session_get(IO, &auth, &url);
        let (output, written) = layered(coroutine, &[same, &success]);
        assert_eq!(output.unwrap().username, "alice");
        let written = String::from_utf8(written).unwrap();
        assert!(
            written.contains("GET /jmap/session HTTP/1.1\r\n"),
            "{written}"
        );

        let other = b"HTTP/1.1 302 Found\r\nLocation: https://www.example.com/.well-known/jmap\r\nContent-Length: 0\r\n\r\n";
        let url = make_url();
        let coroutine = jmap_session_get(IO, &auth, &url);
        let (output, written) = layered(coroutine, &[other]);
        assert!(matches!(
            output,
            Err(JmapSessionGetError::UnexpectedRedirect(url))
                if url.host_str() == Some("www.example.com")
        ));
        let written = String::from_utf8(written).unwrap();
        assert_eq!(written.matches("GET ").count(), 1, "{written}");
    }

    /// A session fetched over https naming an `http` URL for the API,
    /// the downloads, the uploads or the event source is refused: the
    /// credential would go to it in clear.
    #[test]
    fn an_https_session_naming_http_urls_is_refused() {
        let urls = [
            "https://api.example.com/jmap/\"",
            "https://api.example.com/jmap/download/",
            "https://api.example.com/jmap/upload/",
            "https://api.example.com/jmap/eventsource/",
        ];

        for url in urls {
            let session = String::from_utf8(session_json().to_vec()).unwrap();
            let insecure = url.replacen("https://", "http://", 1);
            let session = session.replacen(url, &insecure, 1);
            assert_ne!(session.as_bytes(), session_json());

            match run(ok(session.as_bytes())) {
                Err(JmapSessionGetError::InsecureUrl(found)) => {
                    assert!(found.starts_with("http://api.example.com/jmap/"));
                }
                other => panic!("expected InsecureUrl for {url}, got {other:?}"),
            }
        }
    }

    /// A session fetched over plain http, which the caller chose, keeps its
    /// http URLs.
    #[test]
    fn an_http_session_keeps_its_http_urls() {
        let session = String::from_utf8(session_json().to_vec()).unwrap();
        let session = session.replace("https://", "http://");
        let url = "http://api.example.com/".parse().unwrap();
        let run = session_get(&url, vec![ok(session.as_bytes())]);
        let session = run.output.unwrap();
        assert_eq!(session.api_url.scheme(), "http");
    }

    /// The refusal shows the URL without its query values.
    #[test]
    fn insecure_url_error_keeps_no_query() {
        let err = JmapSessionGetError::InsecureUrl("http://a.example/?token=s3cr3t".into());
        assert!(!err.to_string().contains("s3cr3t"), "{err}");
        assert!(!format!("{err:?}").contains("s3cr3t"), "{err:?}");
    }
}

mod send {
    use core::error::Error;

    use alloc::{string::ToString, vec};

    use io_free::io::Io;
    use io_http::{
        coroutine::{Http, HttpOutput, HttpSendError},
        rfc9112::send::Http11SendError,
    };
    use io_jmap::rfc8620::{
        error::JmapRequestError,
        request::{JmapBatch, JmapRequest, JmapResponse},
        send::*,
    };
    use secrecy::SecretString;
    use url::Url;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn make_auth() -> SecretString {
        SecretString::from("Bearer test")
    }

    fn make_url() -> Url {
        "https://api.example.com/jmap/".parse().unwrap()
    }

    fn make_request() -> JmapRequest {
        let mut batch = JmapBatch::new();
        batch.add("Mailbox/get", serde_json::json!({ "accountId": "a1" }));
        batch.into_request(vec!["urn:ietf:params:jmap:core".to_string()])
    }

    fn make_response_body() -> &'static [u8] {
        br#"{
            "methodResponses": [["Mailbox/get", {"list":[],"notFound":[],"state":"s1"}, "c0"]],
            "sessionState": "s1"
        }"#
    }

    fn run(reply: HttpOutput<'static>) -> Result<JmapResponse, JmapSendError> {
        let (auth, url, request) = (make_auth(), make_url(), make_request());
        script(jmap_send(IO, &auth, &url, &request), vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let response = run(ok(make_response_body())).unwrap();
        assert_eq!(response.method_responses.len(), 1);
        assert_eq!(response.session_state, "s1");
    }

    #[test]
    fn request_is_a_json_post_with_the_credential() {
        let (auth, url, request) = (make_auth(), make_url(), make_request());
        let run = script(
            jmap_send(IO, &auth, &url, &request),
            vec![ok(make_response_body())],
        );
        let wire = run.wire();

        assert!(wire.starts_with("POST /jmap/ HTTP/1.1\r\n"), "{wire}");
        assert!(
            wire.contains("\r\nAuthorization: Bearer test\r\n"),
            "{wire}"
        );
        assert!(wire.contains("\"Mailbox/get\""), "{wire}");
    }

    #[test]
    fn http_error_returns_status() {
        let err = run(send(401, b"")).unwrap_err();
        assert!(matches!(err, JmapSendError::HttpStatus(401)));
    }

    #[test]
    fn problem_details_return_request_error() {
        let body = br#"{
            "type": "urn:ietf:params:jmap:error:limit",
            "limit": "maxCallsInRequest",
            "status": 400,
            "detail": "Too many calls"
        }"#;
        let err = run(send(400, body)).unwrap_err();
        assert!(matches!(
            &err,
            JmapSendError::Request {
                status: 400,
                error: JmapRequestError::Limit { limit, .. },
            } if limit == "maxCallsInRequest"
        ));
        assert_eq!(err.to_string(), "JMAP send failed: HTTP 400");
        assert_eq!(
            err.source().unwrap().to_string(),
            "JMAP limit (maxCallsInRequest): Too many calls"
        );
    }

    #[test]
    fn problem_outside_the_jmap_namespace_returns_status() {
        let body = br#"{"type": "about:blank", "status": 401, "title": "Unauthorized"}"#;
        let err = run(send(401, body)).unwrap_err();
        assert!(matches!(err, JmapSendError::HttpStatus(401)));
    }

    #[test]
    fn redirect_returns_unexpected_redirect() {
        let location = "https://other.example.com/jmap/";
        let err = run(send_with(301, &[("Location", location)])).unwrap_err();
        assert!(matches!(
            err,
            JmapSendError::UnexpectedRedirect(url) if url.as_str() == location
        ));
    }

    #[test]
    fn redirect_error_keeps_no_userinfo_nor_query() {
        let location = "https://alice:hunter2@other.example.com/jmap/?token=s3cr3t";
        let err = run(send_with(301, &[("Location", location)])).unwrap_err();
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = alloc::format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(
            matches!(&err, JmapSendError::UnexpectedRedirect(url) if url.as_str() == location),
            "{err:?}"
        );
    }

    #[test]
    fn invalid_json_returns_parse_error() {
        let err = run(ok(b"{not json")).unwrap_err();
        assert!(matches!(err, JmapSendError::ParseResponse(_)));
    }

    #[test]
    fn host_failure_returns_send_error() {
        let err = run(fail(HttpSendError::Send(Http11SendError::Eof))).unwrap_err();
        assert!(matches!(
            err,
            JmapSendError::Send(HttpSendError::Send(Http11SendError::Eof))
        ));
    }

    #[test]
    fn request_host_keeps_the_port() {
        let url = "https://api.example.com:8443/jmap/".parse().unwrap();
        let (auth, request) = (make_auth(), make_request());
        let run = script(
            jmap_send(IO, &auth, &url, &request),
            vec![ok(make_response_body())],
        );
        let req = run.wire().to_ascii_lowercase();
        assert!(req.contains("\r\nhost: api.example.com:8443\r\n"), "{req}");
    }

    #[test]
    fn batch_assigns_sequential_ids() {
        let mut batch = JmapBatch::new();
        let a = batch.add("A", serde_json::json!({}));
        let b = batch.add("B", serde_json::json!({}));
        assert_eq!(a, "c0");
        assert_eq!(b, "c1");
    }
}

mod error {
    use alloc::string::ToString;

    use io_jmap::rfc8620::error::JmapMethodError;

    #[test]
    fn an_unmodelled_type_keeps_what_the_server_said() {
        let err: JmapMethodError = serde_json::from_value(serde_json::json!({
            "type": "fromAccountNotFound",
            "description": "Not a valid accountId",
        }))
        .unwrap();

        assert_eq!(
            err.to_string(),
            "JMAP fromAccountNotFound: Not a valid accountId"
        );
    }

    #[test]
    fn invalid_arguments_name_the_arguments() {
        let err: JmapMethodError = serde_json::from_value(serde_json::json!({
            "type": "invalidArguments",
            "arguments": ["filter/inMailbox"],
        }))
        .unwrap();

        assert_eq!(err.to_string(), "JMAP invalidArguments [filter/inMailbox]");
    }
}

mod filter {
    use alloc::{string::String, vec};

    use io_jmap::rfc8620::filter::*;
    use serde::{Deserialize, Serialize};
    use serde_json::json;

    #[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
    struct Cond {
        from: Option<String>,
    }

    #[test]
    fn condition_serializes_flat() {
        let f: JmapFilter<Cond> = JmapFilter::Condition(Cond {
            from: Some("alice".into()),
        });
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            json!({ "from": "alice" })
        );
    }

    #[test]
    fn and_serializes_with_operator_key() {
        let f: JmapFilter<Cond> = JmapFilter::and(vec![
            JmapFilter::Condition(Cond {
                from: Some("a".into()),
            }),
            JmapFilter::Condition(Cond {
                from: Some("b".into()),
            }),
        ]);
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            json!({
                "operator": "AND",
                "conditions": [
                    { "from": "a" },
                    { "from": "b" },
                ],
            }),
        );
    }

    #[test]
    fn not_wraps_a_single_subfilter() {
        let f: JmapFilter<Cond> = JmapFilter::not(vec![JmapFilter::Condition(Cond {
            from: Some("a".into()),
        })]);
        assert_eq!(
            serde_json::to_value(&f).unwrap(),
            json!({
                "operator": "NOT",
                "conditions": [{ "from": "a" }],
            }),
        );
    }

    #[test]
    fn deserialize_discriminates_on_operator_key() {
        let v = json!({ "from": "alice" });
        let f: JmapFilter<Cond> = serde_json::from_value(v).unwrap();
        assert!(matches!(f, JmapFilter::Condition(Cond { from: Some(_) })));

        let v = json!({
            "operator": "OR",
            "conditions": [{ "from": "a" }, { "from": "b" }],
        });
        let f: JmapFilter<Cond> = serde_json::from_value(v).unwrap();
        assert!(matches!(
            f,
            JmapFilter::Operator(JmapFilterOperator {
                operator: JmapFilterOperatorKind::Or,
                ..
            })
        ));
    }
}

mod get {
    use alloc::{string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::{Http, HttpOutput};
    use io_jmap::rfc8620::{get::*, send::JmapSendError};
    use secrecy::SecretString;
    use serde::Deserialize;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    #[derive(Debug, Deserialize, PartialEq)]
    struct Probe {
        id: String,
    }

    fn run(reply: HttpOutput<'static>) -> Result<JmapGetOutput<Probe>, JmapGetError> {
        let auth = SecretString::from("Bearer test");
        let url = "https://api.example.com/jmap/".parse().unwrap();
        let get = jmap_get(
            IO,
            "a1".to_string(),
            &auth,
            &url,
            "Mailbox/get",
            vec!["urn:ietf:params:jmap:mail".to_string()],
            JmapGetOptions::default(),
        );

        script(get, vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let body = br#"{
            "methodResponses": [["Mailbox/get", {"list":[{"id":"m1"}],"notFound":[],"state":"s1"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let out = run(ok(body)).unwrap();
        assert_eq!(out.list, vec![Probe { id: "m1".into() }]);
        assert_eq!(out.state, "s1");
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"accountNotFound"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let err = run(ok(body)).unwrap_err();
        assert!(matches!(err, JmapGetError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let body = br#"{"methodResponses": [], "sessionState": "s1"}"#;
        let err = run(ok(body)).unwrap_err();
        assert!(matches!(err, JmapGetError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["Mailbox/get", {"list":"nope"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let err = run(ok(body)).unwrap_err();
        assert!(matches!(err, JmapGetError::ParseResponse(_)));
    }

    #[test]
    fn http_error_surfaces_as_send_error() {
        let err = run(send(401, b"")).unwrap_err();
        assert!(matches!(
            err,
            JmapGetError::Send(JmapSendError::HttpStatus(401))
        ));
    }
}

mod set {
    use alloc::{collections::BTreeMap, string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::{Http, HttpOutput};
    use io_jmap::rfc8620::{error::JmapMethodError, set::*};
    use secrecy::SecretString;
    use serde::{Deserialize, Serialize};

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    struct Probe {
        id: String,
    }

    #[derive(Serialize)]
    struct Create {
        name: String,
    }

    fn run(reply: HttpOutput<'static>) -> Result<JmapSetOutput<Probe>, JmapSetError> {
        let auth = SecretString::from("Bearer test");
        let url = "https://api.example.com/jmap/".parse().unwrap();
        let mut create = BTreeMap::new();
        let name = "Inbox".into();
        create.insert("c1".to_string(), Create { name });

        let set = jmap_set::<_, Probe, _, Probe>(
            IO,
            "a1".to_string(),
            &auth,
            &url,
            "Mailbox/set",
            vec!["urn:ietf:params:jmap:mail".to_string()],
            JmapSetOptions {
                create: Some(create),
                ..Default::default()
            },
        );

        script(set, vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let body = br#"{
            "methodResponses": [["Mailbox/set", {"newState":"s2","created":{"c1":{"id":"m1"}}}, "c0"]],
            "sessionState": "s2"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.new_state, "s2");
        assert_eq!(out.created["c1"], Probe { id: "m1".into() });
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"stateMismatch"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapSetError::Method(JmapMethodError::StateMismatch { .. })
        ));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s1"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapSetError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["Mailbox/set", {"newState":42}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapSetError::ParseResponse(_)));
    }

    /// What Stalwart answers a call that changed nothing.
    #[test]
    fn a_refusal_naming_no_new_state_still_reads() {
        let body = br#"{
            "methodResponses": [["Mailbox/set", {"accountId":"a1","notCreated":{"c1":{"type":"invalidProperties"}}}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.new_state, "");
        assert!(out.not_created.contains_key("c1"));
    }

    #[test]
    fn not_created_passthrough_succeeds() {
        let body = br#"{
            "methodResponses": [["Mailbox/set", {"newState":"s2","notCreated":{"c1":{"type":"invalidArguments"}}}, "c0"]],
            "sessionState": "s2"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert!(out.not_created.contains_key("c1"));
    }

    #[test]
    fn every_set_type_reads_a_created_entry_holding_its_id_alone() {
        let entry = serde_json::json!({ "id": "x" });

        serde_json::from_value::<io_jmap::rfc8621::mailbox::JmapMailbox>(entry.clone()).unwrap();
        serde_json::from_value::<io_jmap::rfc8621::email::JmapEmail>(entry.clone()).unwrap();
        serde_json::from_value::<io_jmap::calendars::calendar::JmapCalendar>(entry.clone())
            .unwrap();
        serde_json::from_value::<io_jmap::calendars::calendar_event::JmapCalendarEvent>(
            entry.clone(),
        )
        .unwrap();
        serde_json::from_value::<io_jmap::rfc9610::address_book::JmapAddressBook>(entry.clone())
            .unwrap();
        serde_json::from_value::<io_jmap::rfc9610::contact_card::JmapContactCard>(entry).unwrap();
    }
}

mod changes {
    use alloc::{string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::{Http, HttpOutput};
    use io_jmap::rfc8620::changes::*;
    use secrecy::SecretString;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn run(reply: HttpOutput<'static>) -> Result<JmapChangesOutput, JmapChangesError> {
        let auth = SecretString::from("Bearer test");
        let url = "https://api.example.com/jmap/".parse().unwrap();
        let changes = jmap_changes(
            IO,
            "a1".to_string(),
            &auth,
            &url,
            "Email/changes",
            vec!["urn:ietf:params:jmap:mail".to_string()],
            "s1",
            JmapChangesOptions::default(),
        );

        script(changes, vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let body = br#"{
            "methodResponses": [["Email/changes", {"newState":"s2","hasMoreChanges":false,"created":["e1"],"updated":[],"destroyed":["e2"]}, "c0"]],
            "sessionState": "s2"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.new_state, "s2");
        assert_eq!(out.created, vec!["e1".to_string()]);
        assert_eq!(out.destroyed, vec!["e2".to_string()]);
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"cannotCalculateChanges"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapChangesError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapChangesError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["Email/changes", {"newState":42}, "c0"]],
            "sessionState": "s"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapChangesError::ParseResponse(_)));
    }

    #[test]
    fn has_more_changes_flag_propagates() {
        let body = br#"{
            "methodResponses": [["Email/changes", {"newState":"s2","hasMoreChanges":true,"created":[],"updated":[],"destroyed":[]}, "c0"]],
            "sessionState": "s2"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert!(out.has_more_changes);
    }
}

mod query {
    use alloc::{string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::{Http, HttpOutput};
    use io_jmap::rfc8620::query::*;
    use secrecy::SecretString;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn run(reply: HttpOutput<'static>) -> Result<JmapQueryOutput, JmapQueryError> {
        let auth = SecretString::from("Bearer test");
        let url = "https://api.example.com/jmap/".parse().unwrap();
        let query = jmap_query::<_, serde_json::Value, serde_json::Value>(
            IO,
            "a1".to_string(),
            &auth,
            &url,
            "Email/query",
            vec!["urn:ietf:params:jmap:mail".to_string()],
            JmapQueryOptions {
                limit: Some(10),
                ..Default::default()
            },
        );

        script(query, vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let body = br#"{
            "methodResponses": [["Email/query", {"queryState":"qs","position":0,"ids":["e1","e2"]}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.ids, vec!["e1".to_string(), "e2".to_string()]);
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"invalidArguments"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapQueryError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapQueryError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["Email/query", {"queryState":42}, "c0"]],
            "sessionState": "s"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapQueryError::ParseResponse(_)));
    }

    #[test]
    fn total_when_calculate_total_set() {
        let body = br#"{
            "methodResponses": [["Email/query", {"queryState":"qs","position":0,"ids":[],"total":42}, "c0"]],
            "sessionState": "s"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.total, Some(42));
    }
}

mod query_changes {
    use alloc::{string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::{Http, HttpOutput};
    use io_jmap::rfc8620::query_changes::*;
    use secrecy::SecretString;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn run(reply: HttpOutput<'static>) -> Result<JmapQueryChangesOutput, JmapQueryChangesError> {
        let auth = SecretString::from("Bearer test");
        let url = "https://api.example.com/jmap/".parse().unwrap();
        let query_changes = jmap_query_changes::<_, serde_json::Value, serde_json::Value>(
            IO,
            "a1".to_string(),
            &auth,
            &url,
            "Email/queryChanges",
            vec!["urn:ietf:params:jmap:mail".to_string()],
            "qs1",
            JmapQueryChangesOptions::default(),
        );

        script(query_changes, vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let body = br#"{
            "methodResponses": [["Email/queryChanges", {"newQueryState":"qs2","removed":["e2"],"added":[{"id":"e1","index":0}]}, "c0"]],
            "sessionState": "s2"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.new_query_state, "qs2");
        assert_eq!(out.removed, vec!["e2".to_string()]);
        assert_eq!(out.added.len(), 1);
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"cannotCalculateChanges"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapQueryChangesError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapQueryChangesError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["Email/queryChanges", {"newQueryState":42}, "c0"]],
            "sessionState": "s"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapQueryChangesError::ParseResponse(_)));
    }

    #[test]
    fn total_optional_when_calculate_total_set() {
        let body = br#"{
            "methodResponses": [["Email/queryChanges", {"newQueryState":"qs2","removed":[],"added":[],"total":7}, "c0"]],
            "sessionState": "s"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.total, Some(7));
    }
}

mod blob_upload {
    use alloc::{string::ToString, vec, vec::Vec};

    use io_free::io::Io;
    use io_http::coroutine::{Http, HttpOutput};
    use io_jmap::rfc8620::blob_upload::*;
    use secrecy::SecretString;
    use url::Url;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn make_url() -> Url {
        "https://api.example.com/jmap/upload/a1/".parse().unwrap()
    }

    fn upload(
        url: &Url,
        content_type: &str,
        replies: Vec<HttpOutput<'static>>,
    ) -> Run<Result<JmapBlobUploadOutput, JmapBlobUploadError>> {
        let auth = SecretString::from("Bearer test");
        let upload = jmap_blob_upload(IO, &auth, url, content_type, b"hi".to_vec());
        script(upload, replies)
    }

    fn run(reply: HttpOutput<'static>) -> Result<JmapBlobUploadOutput, JmapBlobUploadError> {
        upload(&make_url(), "text/plain", vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let body = br#"{"accountId":"a1","blobId":"b1","type":"text/plain","size":2}"#;
        let out = run(ok(body)).unwrap();
        assert_eq!(out.blob_id, "b1");
        assert_eq!(out.blob_type, "text/plain");
        assert_eq!(out.size, 2);
    }

    #[test]
    fn http_error_returns_status() {
        let err = run(send(413, b"")).unwrap_err();
        assert!(matches!(err, JmapBlobUploadError::HttpStatus(413)));
    }

    #[test]
    fn redirect_yields_redirect() {
        let location = "https://upload.example.com/jmap/upload/a1/";
        let err = run(send_with(307, &[("Location", location)])).unwrap_err();

        match err {
            JmapBlobUploadError::UnexpectedRedirect(url) => {
                assert_eq!(url.host_str(), Some("upload.example.com"));
            }
            err => panic!("expected UnexpectedRedirect, got {err:?}"),
        }
    }

    #[test]
    fn redirect_error_keeps_no_userinfo_nor_query() {
        let location = "https://alice:hunter2@upload.example.com/a1/?token=s3cr3t";
        let err = run(send_with(307, &[("Location", location)])).unwrap_err();
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = alloc::format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(
            matches!(&err, JmapBlobUploadError::UnexpectedRedirect(url) if url.as_str() == location),
            "{err:?}"
        );
    }

    #[test]
    fn invalid_json_returns_parse_error() {
        let err = run(ok(b"{nope")).unwrap_err();
        assert!(matches!(err, JmapBlobUploadError::ParseResponse(_)));
    }

    #[test]
    fn request_uses_post_method() {
        let body = br#"{"accountId":"a1","blobId":"b1","type":"text/plain","size":2}"#;
        let run = upload(&make_url(), "text/plain", vec![ok(body)]);
        assert!(run.wire().starts_with("POST "));
    }

    #[test]
    fn request_host_keeps_the_port() {
        let url = "https://api.example.com:8443/jmap/upload/a1/"
            .parse()
            .unwrap();
        let body = br#"{"accountId":"a1","blobId":"b1","type":"text/plain","size":2}"#;
        let run = upload(&url, "text/plain", vec![ok(body)]);
        let req = run.wire().to_ascii_lowercase();
        assert!(req.contains("\r\nhost: api.example.com:8443\r\n"), "{req}");
    }

    #[test]
    fn content_type_with_cr_lf_or_nul_returns_error() {
        for content_type in [
            "text/plain\r\nX-Injected: 1",
            "text/\rplain",
            "text/\nplain",
            "text/\0plain",
        ] {
            let run = upload(&make_url(), content_type, vec![]);
            assert!(
                matches!(run.output, Err(JmapBlobUploadError::InvalidContentType)),
                "{content_type:?}: {:?}",
                run.output
            );
            assert!(run.asked.is_empty());
        }
    }
}

mod blob_download {
    use alloc::{
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    use io_free::io::Io;
    use io_http::{
        coroutine::{Http, HttpOutput, HttpRedirectDecision, HttpSendError, HttpYield},
        rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN,
        rfc9112::send::Http11SendError,
    };
    use io_jmap::rfc8620::blob_download::*;
    use secrecy::SecretString;
    use url::Url;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn make_url() -> Url {
        "https://api.example.com/jmap/download/a1/b1/blob"
            .parse()
            .unwrap()
    }

    fn download(
        url: &Url,
        reply: HttpOutput<'static>,
    ) -> Run<Result<Vec<u8>, JmapBlobDownloadError>> {
        let auth = SecretString::from("Bearer test");
        let max_len = HTTP_DEFAULT_MAX_BODY_LEN;
        let download = jmap_blob_download(IO, &auth, url, max_len);
        script(download, vec![reply])
    }

    fn run(reply: HttpOutput<'static>) -> Result<Vec<u8>, JmapBlobDownloadError> {
        download(&make_url(), reply).output
    }

    #[test]
    fn success_returns_ok() {
        let data = run(ok(b"hello blob")).unwrap();
        assert_eq!(data, b"hello blob");
    }

    #[test]
    fn http_error_returns_status() {
        let err = run(send(404, b"")).unwrap_err();
        assert!(matches!(err, JmapBlobDownloadError::HttpStatus(404)));
    }

    fn redirect(location: &str) -> HttpOutput<'static> {
        send_with(302, &[("Location", location)])
    }

    fn downloads(replies: Vec<HttpOutput<'static>>) -> Run<Result<Vec<u8>, JmapBlobDownloadError>> {
        let auth = SecretString::from("Bearer test");
        let url = make_url();
        let download = jmap_blob_download(IO, &auth, &url, HTTP_DEFAULT_MAX_BODY_LEN);
        script(download, replies)
    }

    /// The authorization header values `run` sent, one per request.
    fn auths(run: &Run<Result<Vec<u8>, JmapBlobDownloadError>>) -> Vec<Option<String>> {
        let requests = run.requests();
        let auths = requests.iter().map(|request| {
            let auth = request
                .headers
                .iter()
                .find(|(name, _)| name == "Authorization");
            auth.map(|(_, value)| value.clone())
        });
        auths.collect()
    }

    /// The host says stop, as io-http's layer replies for another origin:
    /// the redirect fails, nothing sent to its target.
    #[test]
    fn redirect_yields_redirect() {
        let location = "https://cdn.example.com/blob";
        let run = downloads(vec![redirect(location)]);

        match &run.output {
            Err(JmapBlobDownloadError::UnexpectedRedirect(url)) => {
                assert_eq!(url.host_str(), Some("cdn.example.com"));
            }
            err => panic!("expected UnexpectedRedirect, got {err:?}"),
        }

        assert_eq!(run.requests().len(), 1);
        let decides = run.decides();
        assert_eq!(decides.len(), 1);
        assert!(!decides[0].same_origin);
        assert_eq!(decides[0].proposed, HttpRedirectDecision::Stop);
    }

    #[test]
    fn same_origin_redirect_is_followed_with_the_credential() {
        let run = downloads(vec![redirect("/jmap/blob/b1"), ok(b"hello blob")]);

        assert_eq!(run.output.as_deref().unwrap(), b"hello blob");
        assert_eq!(
            run.decides()[0].proposed,
            HttpRedirectDecision::FollowWithAuth
        );
        assert_eq!(run.requests()[1].url.path(), "/jmap/blob/b1");

        let auth = Some(String::from("Bearer test"));
        assert_eq!(auths(&run), [auth.clone(), auth]);
    }

    #[test]
    fn host_following_another_origin_without_auth_drops_the_credential() {
        let location = "https://cdn.example.com/blob";
        let follow = decide(HttpRedirectDecision::FollowWithoutAuth);
        let run = downloads(vec![redirect(location), follow, ok(b"hello blob")]);

        assert_eq!(run.output.as_deref().unwrap(), b"hello blob");
        assert_eq!(run.requests()[1].url.as_str(), location);
        assert_eq!(auths(&run), [Some(String::from("Bearer test")), None]);
    }

    /// Every hop keeps the blob's bound.
    #[test]
    fn a_followed_redirect_keeps_the_bound() {
        let auth = SecretString::from("Bearer test");
        let url = make_url();
        let download = jmap_blob_download(IO, &auth, &url, 4);
        let run = script(download, vec![redirect("/jmap/blob/b1"), ok(b"blob")]);
        let sends = run.asked.iter().filter_map(|ask| match ask {
            HttpYield::Send(params) => Some(params.max_body_len),
            _ => None,
        });

        assert_eq!(sends.collect::<Vec<_>>(), [4, 4]);
    }

    /// A redirect's body counts against the bound: the next hop asks what
    /// it left.
    #[test]
    fn a_redirect_body_counts_against_the_bound() {
        let auth = SecretString::from("Bearer test");
        let url = make_url();
        let download = jmap_blob_download(IO, &auth, &url, 10);
        let moved = HttpOutput::Send(Ok(response(
            302,
            &[("Location", "/jmap/blob/b1")],
            b"moved",
        )));
        let run = script(download, vec![moved, ok(b"blob")]);
        let sends = run.asked.iter().filter_map(|ask| match ask {
            HttpYield::Send(params) => Some(params.max_body_len),
            _ => None,
        });

        assert_eq!(run.output.as_deref().unwrap(), b"blob");
        assert_eq!(sends.collect::<Vec<_>>(), [10, 5]);
    }

    /// Through io-http's layer, redirects whose bodies fill the bound leave
    /// nothing for the next hop: the chain reads `max_len` bytes at most,
    /// not one `max_len` per hop.
    #[test]
    fn a_chain_of_redirects_reads_the_bound_at_most() {
        let auth = SecretString::from("Bearer test");
        let url = make_url();
        let download = jmap_blob_download(IO, &auth, &url, 8);
        let moved: &[u8] =
            b"HTTP/1.1 302 Found\r\nLocation: /jmap/blob/b1\r\nContent-Length: 6\r\n\r\nmoved!";
        let blob: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nblob";
        let (output, _) = layered(download, &[moved, blob]);

        assert!(
            matches!(
                output,
                Err(JmapBlobDownloadError::Send(HttpSendError::Send(
                    Http11SendError::BodyTooLarge(2)
                )))
            ),
            "{output:?}"
        );
    }

    /// A redirect from https to plain http is never followed, whatever the
    /// host would decide: the host is not even asked.
    #[test]
    fn a_redirect_leaving_https_is_refused_unasked() {
        let location = "http://api.example.com/jmap/blob/b1";
        let run = downloads(vec![redirect(location)]);

        assert!(matches!(
            &run.output,
            Err(JmapBlobDownloadError::UnexpectedRedirect(url)) if url.scheme() == "http"
        ));
        assert_eq!(run.requests().len(), 1);
        assert!(run.decides().is_empty());
    }

    /// io-http's layer replies what the coroutine proposed: a same-origin
    /// redirect is followed, another is not, nothing sent to its target.
    #[test]
    fn layer_answers_the_decision_with_the_proposal() {
        let auth = SecretString::from("Bearer test");
        let max_len = HTTP_DEFAULT_MAX_BODY_LEN;
        let blob: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nblob";

        let same: &[u8] =
            b"HTTP/1.1 302 Found\r\nLocation: /jmap/blob/b1\r\nContent-Length: 0\r\n\r\n";
        let url = make_url();
        let download = jmap_blob_download(IO, &auth, &url, max_len);
        let (output, written) = layered(download, &[same, blob]);
        assert_eq!(output.unwrap(), b"blob");
        let written = String::from_utf8(written).unwrap();
        assert!(
            written.contains("GET /jmap/blob/b1 HTTP/1.1\r\n"),
            "{written}"
        );

        let other: &[u8] = b"HTTP/1.1 302 Found\r\nLocation: https://cdn.example.com/blob\r\nContent-Length: 0\r\n\r\n";
        let url = make_url();
        let download = jmap_blob_download(IO, &auth, &url, max_len);
        let (output, written) = layered(download, &[other]);
        assert!(matches!(
            output,
            Err(JmapBlobDownloadError::UnexpectedRedirect(url))
                if url.host_str() == Some("cdn.example.com")
        ));
        let written = String::from_utf8(written).unwrap();
        assert_eq!(written.matches("GET ").count(), 1, "{written}");
    }

    /// The bound holds whatever the host decides: five redirects are
    /// followed, the sixth fails without asking.
    #[test]
    fn redirects_bounded_whatever_the_host_decides() {
        let location = "https://cdn.example.com/blob";
        let mut replies = Vec::new();

        for _ in 0..JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS {
            replies.push(redirect(location));
            replies.push(decide(HttpRedirectDecision::FollowWithoutAuth));
        }

        replies.push(redirect(location));
        let run = downloads(replies);

        assert!(matches!(
            run.output,
            Err(JmapBlobDownloadError::UnexpectedRedirect(_))
        ));
        assert_eq!(run.requests().len(), 6);
        assert_eq!(run.decides().len(), 5);
    }

    /// A credential a hop dropped stays dropped: a later hop back to the
    /// API origin, followed with auth, has none to carry.
    #[test]
    fn a_dropped_credential_stays_dropped() {
        let cdn = redirect("https://cdn.example.com/blob");
        let without = decide(HttpRedirectDecision::FollowWithoutAuth);
        let back = redirect("https://api.example.com/jmap/blob/b1");
        let with = decide(HttpRedirectDecision::FollowWithAuth);
        let run = downloads(vec![cdn, without, back, with, ok(b"blob")]);

        assert_eq!(run.output.as_deref().unwrap(), b"blob");
        assert_eq!(auths(&run), [Some(String::from("Bearer test")), None, None]);
    }

    /// Every redirect status is followed, not only 302.
    #[test]
    fn every_redirect_status_is_followed() {
        for status in [301, 302, 303, 307, 308] {
            let moved = send_with(status, &[("Location", "/jmap/blob/b1")]);
            let run = downloads(vec![moved, ok(b"blob")]);

            assert_eq!(run.output.as_deref().unwrap(), b"blob", "{status}");
            assert_eq!(run.requests()[1].url.path(), "/jmap/blob/b1", "{status}");
        }
    }

    /// A 3xx carrying no location is no redirect: it reads as its status.
    #[test]
    fn a_redirect_without_location_reads_as_its_status() {
        let run = downloads(vec![send(302, b"")]);

        assert!(matches!(
            run.output,
            Err(JmapBlobDownloadError::HttpStatus(302))
        ));
        assert!(run.decides().is_empty());
    }

    #[test]
    fn redirect_error_keeps_no_userinfo_nor_query() {
        let location = "https://alice:hunter2@cdn.example.com/blob?token=s3cr3t";
        let err = run(send_with(302, &[("Location", location)])).unwrap_err();
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = alloc::format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(
            matches!(&err, JmapBlobDownloadError::UnexpectedRedirect(url) if url.as_str() == location),
            "{err:?}"
        );
    }

    #[test]
    fn empty_body_succeeds() {
        let data = run(ok(b"")).unwrap();
        assert!(data.is_empty());
    }

    /// The bound goes up with the request, and io-http's layer enforces
    /// it on the body it reads.
    #[test]
    fn blob_over_max_len_fails() {
        let auth = SecretString::from("Bearer test");
        let url = make_url();
        let download = jmap_blob_download(IO, &auth, &url, 4);
        let reply = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhello blob";
        let (output, _) = layered(download, &[reply]);

        assert!(matches!(
            output,
            Err(JmapBlobDownloadError::Send(HttpSendError::Send(
                Http11SendError::BodyTooLarge(4)
            )))
        ));
    }

    #[test]
    fn request_uses_get_method() {
        let run = download(&make_url(), ok(b""));
        assert!(run.wire().starts_with("GET "));
    }

    #[test]
    fn request_host_keeps_the_port() {
        let url = "https://api.example.com:8443/jmap/download/a1/b1/blob"
            .parse()
            .unwrap();
        let run = download(&url, ok(b""));
        let req = run.wire().to_ascii_lowercase();
        assert!(req.contains("\r\nhost: api.example.com:8443\r\n"), "{req}");
    }
}

mod push_subscription_get {
    use alloc::vec;

    use io_free::io::Io;
    use io_http::coroutine::{Http, HttpOutput};
    use io_jmap::rfc8620::{push_subscription::get::*, send::JmapSendError, session::JmapSession};
    use secrecy::SecretString;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn make_session() -> JmapSession {
        serde_json::from_str(
            r#"{
                "username": "",
                "accounts": {},
                "primaryAccounts": {},
                "capabilities": {},
                "apiUrl": "https://api.example.com/jmap/",
                "downloadUrl": "",
                "uploadUrl": "",
                "eventSourceUrl": "",
                "state": ""
            }"#,
        )
        .unwrap()
    }

    async fn get() -> Result<JmapPushSubscriptionGetOutput, JmapPushSubscriptionGetError> {
        let session = make_session();
        let auth = SecretString::from("Bearer test");
        let opts = JmapPushSubscriptionGetOptions::default();
        jmap_push_subscription_get(IO, &session, &auth, opts).await
    }

    fn run(
        reply: HttpOutput<'static>,
    ) -> Result<JmapPushSubscriptionGetOutput, JmapPushSubscriptionGetError> {
        script(get(), vec![reply]).output
    }

    #[test]
    fn request_omits_account_id() {
        let request = request(get());
        assert!(!wire(&request).contains("accountId"));
    }
    #[test]
    fn success_returns_ok_without_state() {
        let body = br#"{
            "methodResponses": [["PushSubscription/get", {
                "list": [{
                    "id": "P1",
                    "deviceClientId": "a889-ffea-910",
                    "verificationCode": "b210ef734fe5f439c1ca386421359f7b",
                    "expires": "2018-07-31T00:13:21Z",
                    "types": ["Email"]
                }],
                "notFound": []
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.subscriptions.len(), 1);
        assert_eq!(out.subscriptions[0].id, "P1");
        assert_eq!(
            out.subscriptions[0].device_client_id.as_deref(),
            Some("a889-ffea-910")
        );
        assert!(out.not_found.is_empty());
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"forbidden"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapPushSubscriptionGetError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s1"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapPushSubscriptionGetError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["PushSubscription/get", {"list":"nope"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapPushSubscriptionGetError::ParseResponse(_)
        ));
    }

    #[test]
    fn http_error_surfaces_as_send_error() {
        let reply = send(401, b"");
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapPushSubscriptionGetError::Send(JmapSendError::HttpStatus(401))
        ));
    }
}

mod push_subscription_set {
    use alloc::{format, string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::{Http, HttpOutput};
    use io_jmap::rfc8620::{push_subscription::set::*, send::JmapSendError, session::JmapSession};
    use secrecy::SecretString;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn make_session() -> JmapSession {
        serde_json::from_str(
            r#"{
                "username": "",
                "accounts": {},
                "primaryAccounts": {},
                "capabilities": {},
                "apiUrl": "https://api.example.com/jmap/",
                "downloadUrl": "",
                "uploadUrl": "",
                "eventSourceUrl": "",
                "state": ""
            }"#,
        )
        .unwrap()
    }

    async fn set() -> Result<JmapPushSubscriptionSetOutput, JmapPushSubscriptionSetError> {
        let mut args = JmapPushSubscriptionSetArgs::default();
        args.create(
            "c1",
            JmapPushSubscriptionCreate {
                device_client_id: "a889-ffea-910".to_string(),
                url: "https://push.example.com/?device=X8980fc".to_string(),
                ..Default::default()
            },
        );

        let session = make_session();
        let auth = SecretString::from("Bearer test");
        jmap_push_subscription_set(IO, &session, &auth, args).await
    }

    fn run(
        reply: HttpOutput<'static>,
    ) -> Result<JmapPushSubscriptionSetOutput, JmapPushSubscriptionSetError> {
        script(set(), vec![reply]).output
    }

    #[test]
    fn debug_redacts_the_url_and_the_auth_secret() {
        let create = JmapPushSubscriptionCreate {
            device_client_id: "a889-ffea-910".to_string(),
            url: "https://push.example.com/?device=X8980fc".to_string(),
            keys: Some(JmapPushSubscriptionKeys {
                p256dh: "BPublicKey".to_string(),
                auth: "S3cr3tAuth".to_string().into(),
            }),
            ..Default::default()
        };

        let wire = serde_json::to_string(&create).unwrap();
        assert!(wire.contains("X8980fc"), "{wire}");
        assert!(wire.contains(r#""auth":"S3cr3tAuth""#), "{wire}");

        let mut args = JmapPushSubscriptionSetArgs::default();
        args.create("c1", create);

        let debug = format!("{args:?}");
        assert!(debug.contains("a889-ffea-910"), "{debug}");
        assert!(debug.contains("BPublicKey"), "{debug}");
        assert!(!debug.contains("X8980fc"), "{debug}");
        assert!(!debug.contains("S3cr3tAuth"), "{debug}");
    }

    #[test]
    fn request_omits_account_id_and_if_in_state() {
        let request = wire(&request(set()));
        assert!(!request.contains("accountId"));
        assert!(!request.contains("ifInState"));
    }

    #[test]
    fn success_returns_ok_without_state() {
        let body = br#"{
            "methodResponses": [["PushSubscription/set", {
                "created": {
                    "c1": {
                        "id": "P1",
                        "keys": null,
                        "expires": "2018-07-13T02:14:29Z"
                    }
                }
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.created["c1"].id, "P1");
        assert_eq!(
            out.created["c1"].expires.as_deref(),
            Some("2018-07-13T02:14:29Z")
        );
    }

    #[test]
    fn updated_echo_without_id_parses() {
        let body = br#"{
            "methodResponses": [["PushSubscription/set", {
                "updated": {
                    "P1": { "expires": "2018-07-15T02:22:50Z" }
                }
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        let echo = out.updated["P1"].as_ref().unwrap();
        assert!(echo.id.is_empty());
        assert_eq!(echo.expires.as_deref(), Some("2018-07-15T02:22:50Z"));
    }

    #[test]
    fn invalid_verification_code_surfaces_in_not_updated() {
        let body = br#"{
            "methodResponses": [["PushSubscription/set", {
                "notUpdated": {
                    "P1": {
                        "type": "invalidProperties",
                        "properties": ["verificationCode"]
                    }
                }
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.not_updated["P1"].r#type, "invalidProperties");
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"invalidArguments"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapPushSubscriptionSetError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s1"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapPushSubscriptionSetError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["PushSubscription/set", {"created":42}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapPushSubscriptionSetError::ParseResponse(_)
        ));
    }

    #[test]
    fn http_error_surfaces_as_send_error() {
        let reply = send(401, b"");
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapPushSubscriptionSetError::Send(JmapSendError::HttpStatus(401))
        ));
    }
}

mod event_source {
    use io_jmap::rfc8620::event_source::*;

    #[test]
    fn parses_minimal_state_change() {
        let json = r#"{"@type":"StateChange","changed":{"u1":{"Email":"s1"}}}"#;
        let change = JmapStateChange::parse(json).unwrap();
        assert_eq!(change.r#type, "StateChange");
        assert_eq!(change.changed.len(), 1);
        assert_eq!(change.changed["u1"]["Email"], "s1");
    }

    #[test]
    fn parses_multi_account_multi_type() {
        let json = r#"{
            "@type": "StateChange",
            "changed": {
                "acc-a": {"Email": "e1", "Mailbox": "m1"},
                "acc-b": {"Email": "e2"}
            }
        }"#;
        let change = JmapStateChange::parse(json).unwrap();
        assert_eq!(change.changed.len(), 2);
        assert_eq!(change.changed["acc-a"]["Mailbox"], "m1");
        assert_eq!(change.changed["acc-b"]["Email"], "e2");
    }

    #[test]
    fn empty_data_is_keep_alive() {
        let change = JmapStateChange::parse("").unwrap();
        assert!(change.changed.is_empty());

        let change = JmapStateChange::parse("   \n  ").unwrap();
        assert!(change.changed.is_empty());
    }

    #[test]
    fn wrong_type_field_rejected() {
        let json = r#"{"@type":"NotAStateChange","changed":{}}"#;
        match JmapStateChange::parse(json) {
            Err(JmapStateChangeParseError::UnexpectedType(t)) => assert_eq!(t, "NotAStateChange"),
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn invalid_json_rejected() {
        match JmapStateChange::parse("{not json") {
            Err(JmapStateChangeParseError::InvalidJson(_)) => {}
            other => panic!("unexpected: {other:?}"),
        }
    }

    #[test]
    fn missing_changed_field_defaults_to_empty() {
        let json = r#"{"@type":"StateChange"}"#;
        let change = JmapStateChange::parse(json).unwrap();
        assert!(change.changed.is_empty());
    }
}

mod event_source_subscribe {
    use alloc::{
        collections::BTreeMap,
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    use io_free::io::Io;
    use io_http::{
        coroutine::{Http, HttpOutput, HttpSendError, HttpYield},
        rfc9112::{chunk::Http11ChunksReadError, send::Http11SendError},
    };
    use io_jmap::rfc8620::{event_source::subscribe::*, event_source::*, session::JmapSession};
    use secrecy::SecretString;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    type Frames = Result<Vec<JmapEventSourceFrame>, JmapEventSourceError>;

    fn synthetic_session() -> JmapSession {
        JmapSession {
            username: String::new(),
            accounts: BTreeMap::new(),
            primary_accounts: BTreeMap::new(),
            capabilities: BTreeMap::new(),
            api_url: "https://example.org/api".parse().unwrap(),
            download_url: String::new(),
            upload_url: String::new(),
            event_source_url: String::new(),
            state: String::new(),
        }
    }

    fn sse_session() -> JmapSession {
        JmapSession {
            event_source_url: "https://example.org/sse".into(),
            ..synthetic_session()
        }
    }

    /// Opens a subscription with `opts`, then reads its StateChanges until
    /// the stream ends or fails, the pings left out.
    async fn frames(opts: JmapEventSourceOptions) -> Frames {
        let session = sse_session();
        let auth = SecretString::from("Bearer t");
        let close_after = JmapCloseAfter::No;
        let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
        let mut source = open.await?;
        let mut frames = Vec::new();

        while let Some(event) = jmap_event_source_next(IO, &mut source).await? {
            if let JmapEventSourceEvent::Change(frame) = event {
                frames.push(frame);
            }
        }

        Ok(frames)
    }

    /// Streams the body `pieces` after a chunked 200 head.
    fn streaming(
        max_frame_len: usize,
        pieces: &[&[u8]],
        end: Option<HttpOutput<'static>>,
    ) -> Run<Frames> {
        let opts = JmapEventSourceOptions {
            max_frame_len,
            ..Default::default()
        };

        let mut replies = vec![open(200, &[("Transfer-Encoding", "chunked")])];
        replies.extend(pieces.iter().map(|bytes| piece(Some(bytes))));
        replies.extend(end);
        script(frames(opts), replies)
    }

    fn closed(run: &Run<Frames>) -> bool {
        matches!(run.asked.last(), Some(HttpYield::StreamClose(_)))
    }

    #[test]
    fn subscribe_url_appends_query_params() {
        let session = JmapSession {
            event_source_url: "https://jmap.example.org/events".into(),
            ..synthetic_session()
        };
        let url = JmapEventSource::subscribe_url(
            &session,
            &["Email", "EmailDelivery"],
            30,
            JmapCloseAfter::No,
        );
        assert_eq!(
            url,
            "https://jmap.example.org/events?types=Email,EmailDelivery&closeafter=no&ping=30"
        );
    }

    /// The shape Fastmail and Stalwart send, which appending to would
    /// subscribe to the literal `{types}`.
    #[test]
    fn subscribe_url_expands_the_uri_template() {
        let session = JmapSession {
            event_source_url: "https://jmap.example.org/eventsource/?types={types}&closeafter={closeafter}&ping={ping}".into(),
            ..synthetic_session()
        };
        let url = JmapEventSource::subscribe_url(
            &session,
            &["Email", "ContactCard"],
            30,
            JmapCloseAfter::State,
        );
        assert_eq!(
            url,
            "https://jmap.example.org/eventsource/?types=Email,ContactCard&closeafter=state&ping=30"
        );
    }

    #[test]
    fn subscribe_url_preserves_existing_query() {
        let session = JmapSession {
            event_source_url: "https://jmap.example.org/events?token=abc".into(),
            ..synthetic_session()
        };
        let url = JmapEventSource::subscribe_url(&session, &[], 15, JmapCloseAfter::State);
        assert_eq!(
            url,
            "https://jmap.example.org/events?token=abc&types=*&closeafter=state&ping=15"
        );
    }

    #[test]
    fn request_host_keeps_the_port() {
        let session = JmapSession {
            event_source_url: "https://example.org:8443/sse".into(),
            ..synthetic_session()
        };
        let auth = SecretString::from("Bearer t".to_string());
        let opts = JmapEventSourceOptions::default();
        let close_after = JmapCloseAfter::No;
        let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
        let req = wire(&request(open)).to_ascii_lowercase();
        assert!(req.contains("\r\nhost: example.org:8443\r\n"), "{req}");
    }

    #[test]
    fn stream_open_asks_an_unbounded_body() {
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[], Some(piece(None)));

        match run.asked.first() {
            Some(HttpYield::StreamOpen(params)) => assert_eq!(params.max_body_len, usize::MAX),
            _ => panic!("expected a stream open first"),
        }
    }

    #[test]
    fn frame_of_another_event_is_ignored() {
        let run = streaming(
            JMAP_DEFAULT_MAX_FRAME_LEN,
            &[b"event: other\ndata: hello\n\n"],
            Some(piece(None)),
        );

        assert!(run.output.unwrap().is_empty());
        assert_eq!(run.asked.len(), 3);
    }

    /// A ping hands control back, no read asked past it, and the caller
    /// reads on.
    #[test]
    fn ping_hands_control_back() {
        let next_two = async {
            let session = sse_session();
            let auth = SecretString::from("Bearer t");
            let opts = JmapEventSourceOptions::default();
            let close_after = JmapCloseAfter::No;
            let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
            let mut source = open.await?;
            let first = jmap_event_source_next(IO, &mut source).await?;
            let second = jmap_event_source_next(IO, &mut source).await?;
            Ok::<_, JmapEventSourceError>((first, second))
        };

        let ping: &[u8] = b"event: ping\ndata: {\"interval\":30}\n\n";
        let replies = vec![open(200, &[]), piece(Some(ping)), piece(None)];
        let (first, second) = script(next_two, replies).output.unwrap();

        assert_eq!(first, Some(JmapEventSourceEvent::Ping));
        assert_eq!(second, None);
    }

    #[test]
    fn frame_yields_its_event_id() {
        let frame =
            b"id: evt-1\nevent: state\ndata: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[frame], Some(piece(None)));
        let frames = run.output.unwrap();

        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].id.as_deref(), Some("evt-1"));
    }

    #[test]
    fn last_event_id_is_sent_and_checked() {
        let session = sse_session();
        let auth = SecretString::from("Bearer t".to_string());
        let subscribe = |id: &str| {
            let opts = JmapEventSourceOptions {
                last_event_id: Some(id.into()),
                ..Default::default()
            };
            jmap_event_source_open(IO, &session, &auth, &[], 30, JmapCloseAfter::No, opts)
        };

        let req = wire(&request(subscribe("evt-1")));
        assert!(req.contains("\r\nLast-Event-ID: evt-1\r\n"), "{req}");

        for id in ["evt\r\nX-Injected: 1", "evt\n", "evt\0"] {
            let run = script(subscribe(id), vec![]);
            assert!(matches!(
                run.output,
                Err(JmapEventSourceError::InvalidLastEventId)
            ));
        }
    }

    #[test]
    fn invalid_url_error_keeps_no_userinfo_nor_query() {
        let url = "https://alice:hunter2@exa mple.org/sse?token=s3cr3t";
        let session = JmapSession {
            event_source_url: url.into(),
            ..synthetic_session()
        };
        let auth = SecretString::from("Bearer t");
        let opts = JmapEventSourceOptions::default();
        let close_after = JmapCloseAfter::No;
        let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
        let err = script(open, vec![]).output.unwrap_err();
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = alloc::format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(
            matches!(&err, JmapEventSourceError::InvalidUrl(full) if full.contains("hunter2")),
            "{err:?}"
        );
    }

    /// The credential goes up unchecked: the host serialising the request
    /// refuses it, io-http's layer with `InvalidRequest`.
    #[test]
    fn authorization_with_cr_lf_returns_invalid_request() {
        let session = sse_session();
        let auth = SecretString::from("Bearer t\r\nX-Injected: 1".to_string());
        let opts = JmapEventSourceOptions::default();
        let close_after = JmapCloseAfter::No;
        let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
        let (output, written) = layered(open, &[]);

        match output {
            Err(JmapEventSourceError::Send(HttpSendError::Send(
                Http11SendError::InvalidRequest(err),
            ))) => assert_eq!(
                err,
                io_http::rfc9110::request::HttpRequestError::InvalidHeaderValue(
                    "Authorization".into()
                )
            ),
            other => panic!("expected InvalidRequest, got {other:?}"),
        }

        assert!(written.is_empty());
    }

    /// The head and the start of the chunked body come in one read: the
    /// leftover bytes go through io-http's chunk decoder, never straight to
    /// the SSE parser. The body splits `data:` across two chunks, so the
    /// broken path produces invalid JSON.
    #[test]
    fn streaming_head_leftover_is_chunk_decoded() {
        let part1 = "event: state\ndata: {\"@type\":\"StateChange\",\"changed\":{\"u1\":";
        let part2 = "{\"Email\":\"s1\"}}}\n\n";
        let chunked = format!(
            "{:x}\r\n{part1}\r\n{:x}\r\n{part2}\r\n0\r\n\r\n",
            part1.len(),
            part2.len(),
        );
        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/event-stream\r\n\r\n";
        let wire = format!("{head}{chunked}");

        let (frames, _) = layered(
            frames(JmapEventSourceOptions::default()),
            &[wire.as_bytes()],
        );
        let frames = frames.unwrap();

        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].change.r#type, "StateChange");
        assert_eq!(frames[0].change.changed["u1"]["Email"], "s1");
    }

    #[test]
    fn line_that_never_ends_returns_frame_too_large() {
        let body = [b'a'; 16 * 1024];
        let pieces = [&body[..], &body, &body, &body, b"a"];
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &pieces, Some(close()));

        assert!(matches!(
            run.output,
            Err(JmapEventSourceError::FrameTooLarge(
                JMAP_DEFAULT_MAX_FRAME_LEN
            ))
        ));
        assert!(closed(&run));
    }

    #[test]
    fn data_lines_without_blank_line_return_frame_too_large() {
        let line: &[u8] = b"data: 0123456789\r\n";
        let pieces = [
            line,
            line,
            line,
            line,
            b"data: 01234567890123456789\n",
            b"data:\n",
        ];
        let run = streaming(64, &pieces, Some(close()));

        assert!(matches!(
            run.output,
            Err(JmapEventSourceError::FrameTooLarge(64))
        ));
        assert!(closed(&run));
    }

    #[test]
    fn frames_and_comments_within_limit_keep_streaming() {
        let comment: &[u8] = b": 0123456789 0123456789 0123456789\n";
        let frame: &[u8] = b": ping\ndata: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let pieces = [
            comment, comment, comment, comment, frame, frame, frame, frame,
        ];
        let run = streaming(64, &pieces, Some(piece(None)));

        assert_eq!(run.output.unwrap().len(), 4);
    }

    #[test]
    fn chunk_of_small_frames_over_max_frame_len_streams_every_frame() {
        let frame = b"data: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let body = frame.repeat(2000);
        assert!(body.len() > JMAP_DEFAULT_MAX_FRAME_LEN);

        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[&body], Some(piece(None)));

        assert_eq!(run.output.unwrap().len(), 2000);
        assert_eq!(run.asked.len(), 3);
    }

    /// A chunk is a transport unit io-http decodes: one larger than a
    /// mebibyte, in pieces, no longer fails the stream.
    #[test]
    fn chunk_over_a_mebibyte_streams_in_pieces() {
        let frame = b"data: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let body = frame.repeat(1024 * 1024 / frame.len() + 1);
        let chunked = format!("{:x}\r\n", body.len());
        let head = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunked}");
        let mut wire = head.into_bytes();
        wire.extend_from_slice(&body);
        wire.extend_from_slice(b"\r\n0\r\n\r\n");

        let reads: Vec<&[u8]> = wire.chunks(64 * 1024).collect();
        let (frames, _) = layered(frames(JmapEventSourceOptions::default()), &reads);

        assert_eq!(frames.unwrap().len(), body.len() / frame.len());
    }

    #[test]
    fn non_success_status_closes_the_stream() {
        let replies = vec![open(401, &[]), close()];
        let run = script(frames(JmapEventSourceOptions::default()), replies);

        assert!(matches!(
            run.output,
            Err(JmapEventSourceError::HttpStatus(401))
        ));
        assert!(closed(&run));
    }

    #[test]
    fn end_of_stream_mid_body_ends_the_frames() {
        let frame: &[u8] = b"data: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let eof = HttpOutput::StreamRead(Err(HttpSendError::Send(Http11SendError::ReadChunks(
            Http11ChunksReadError::Eof,
        ))));
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[frame], Some(eof));

        assert_eq!(run.output.unwrap().len(), 1);
    }

    #[test]
    fn interrupted_read_fails_and_asks_nothing_more() {
        let interrupted =
            HttpOutput::StreamRead(Err(HttpSendError::Net(io_free::net::NetError::Interrupted)));
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[], Some(interrupted));

        assert!(matches!(
            run.output,
            Err(JmapEventSourceError::Send(HttpSendError::Net(
                io_free::net::NetError::Interrupted
            )))
        ));
        assert!(!closed(&run));
    }

    #[test]
    fn closing_an_ended_stream_asks_nothing() {
        let close_ended = async {
            let session = sse_session();
            let auth = SecretString::from("Bearer t");
            let opts = JmapEventSourceOptions::default();
            let close_after = JmapCloseAfter::State;
            let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
            let mut source = open.await?;
            while jmap_event_source_next(IO, &mut source).await?.is_some() {}
            assert!(source.is_done());
            jmap_event_source_close(IO, source).await
        };

        let replies = vec![open(200, &[]), piece(None)];
        script(close_ended, replies).output.unwrap();
    }
}
