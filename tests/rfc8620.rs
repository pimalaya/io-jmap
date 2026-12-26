//! # RFC 8620 tests
//!
//! The core of JMAP through the public API: the coroutines on a scripted host
//! answering with canned HTTP responses, no network, one module per coroutine
//! or type.

extern crate alloc;

mod scripted;

mod session_get {
    use alloc::{format, string::String, vec, vec::Vec};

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
    use alloc::{vec, vec::Vec};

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
    use alloc::{string::String, vec, vec::Vec};

    use io_free::io::Io;
    use io_http::{
        coroutine::{Http, HttpOutput, HttpRedirectDecision, HttpYield},
        rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN,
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
    fn empty_body_succeeds() {
        let data = run(ok(b"")).unwrap();
        assert!(data.is_empty());
    }

    #[test]
    fn request_uses_get_method() {
        let run = download(&make_url(), ok(b""));
        assert!(run.wire().starts_with("GET "));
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
    use alloc::{string::ToString, vec};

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

mod event_source_subscribe {
    use alloc::{
        collections::BTreeMap,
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
            HttpOutput::StreamRead(Err(HttpSendError::Net(io_net::NetError::Interrupted)));
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[], Some(interrupted));

        assert!(matches!(
            run.output,
            Err(JmapEventSourceError::Send(HttpSendError::Net(
                io_net::NetError::Interrupted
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
