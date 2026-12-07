//! JMAP session discovery coroutine (RFC 8620 §2): [`jmap_session_get`] GETs
//! either `/.well-known/jmap` (for a base URL) or the supplied URL directly,
//! returning the parsed [`JmapSession`].
//!
//! A redirect belongs to the discovery: each one asks io-http's
//! [`HttpRedirectDecide`] through [`http_redirect_follow`], proposing to
//! follow with the credential when it keeps the scheme, host and port, and
//! to stop otherwise. A host delegating to io-http's layer gets that
//! proposal: a same-origin redirect is followed, any other fails with
//! [`JmapSessionGetError::UnexpectedRedirect`], the credential never sent
//! to another origin. A host answering the request itself decides, a
//! cross-origin follow carrying the credential only on
//! [`HttpRedirectDecision::FollowWithAuth`]. A redirect from https to
//! another scheme is never followed, and whatever the host decides, the
//! coroutine follows [`JMAP_SESSION_MAX_REDIRECTS`] redirects at most.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::client::{JmapClient, JmapClientStd};
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::new(auth, opts);
//! let session = client.session_get(&url).unwrap();
//!
//! println!("{session:?}");
//! ```

use core::{error::Error, fmt};

use alloc::string::String;

use io_free::{io::Io, vocab::Yields};
use io_http::rfc3986::redact::HttpUrlLog;
use io_http::{
    coroutine::{
        HttpRedirectDecide, HttpRedirectDecision, HttpSend, HttpSendError, HttpSendParams,
        http_redirect_follow, http_send,
    },
    rfc9110::{request::HttpRequest, send::HttpRedirect},
};
use log::{debug, trace};
use secrecy::{ExposeSecret, SecretString};
use url::Url;

use crate::rfc8620::session::JmapSession;

/// How many redirects [`jmap_session_get`] follows.
pub const JMAP_SESSION_MAX_REDIRECTS: usize = 5;

/// Failure causes during the JMAP session-get flow.
pub enum JmapSessionGetError {
    /// The server answered with a non-2xx status.
    HttpStatus(u16),
    /// The server redirected and the host decided to stop (by default on
    /// another origin), the redirect left https, or it came past
    /// [`JMAP_SESSION_MAX_REDIRECTS`]: this URL is the redirect not
    /// followed.
    UnexpectedRedirect(Url),
    /// The HTTP exchange failed.
    Send(HttpSendError),
    /// The session object could not be parsed.
    ParseSession(serde_json::Error),
    /// The session, fetched over https, names this URL of another scheme
    /// to send the credential to (its API, download, upload or event
    /// source URL).
    InsecureUrl(String),
}

impl fmt::Display for JmapSessionGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => write!(f, "JMAP session-get failed: HTTP {status}"),
            Self::UnexpectedRedirect(url) => write!(
                f,
                "JMAP session-get failed: unexpected redirect to {}",
                HttpUrlLog(url.as_str())
            ),
            Self::Send(..) => f.write_str("JMAP session-get failed"),
            Self::ParseSession(..) => f.write_str("JMAP session-get failed: parse session"),
            Self::InsecureUrl(url) => write!(
                f,
                "JMAP session-get failed: session URL {} is not https",
                HttpUrlLog(url)
            ),
        }
    }
}

impl Error for JmapSessionGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Send(err) => Some(err),
            Self::ParseSession(err) => Some(err),
            _ => None,
        }
    }
}

impl From<HttpSendError> for JmapSessionGetError {
    fn from(err: HttpSendError) -> Self {
        Self::Send(err)
    }
}

impl fmt::Debug for JmapSessionGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => f.debug_tuple("HttpStatus").field(status).finish(),
            Self::UnexpectedRedirect(url) => f
                .debug_tuple("UnexpectedRedirect")
                .field(&HttpUrlLog(url.as_str()))
                .finish(),
            Self::Send(err) => f.debug_tuple("Send").field(err).finish(),
            Self::ParseSession(err) => f.debug_tuple("ParseSession").field(err).finish(),
            Self::InsecureUrl(url) => f
                .debug_tuple("InsecureUrl")
                .field(&HttpUrlLog(url))
                .finish(),
        }
    }
}

/// Fetches the JMAP session (RFC 8620 §2).
///
/// `url` is either a base URL for discovery (`https://mail.example.com`,
/// triggering `GET /.well-known/jmap`) or a direct session endpoint
/// (`https://api.example.com/jmap/session/`, used as-is).
///
/// A redirect asks [`HttpRedirectDecide`], proposing
/// [`HttpRedirectDecision::FollowWithAuth`] on the same origin and
/// [`HttpRedirectDecision::Stop`] on another, and is followed as the host
/// decides, [`JMAP_SESSION_MAX_REDIRECTS`] times at most. A redirect from
/// https to another scheme fails without asking: the credential would go
/// in clear, and the session's own URLs would escape the check below.
/// io-http's default body bound covers every body read on the way, the
/// redirects' included, each hop asking what the bodies before it left.
///
/// A session fetched over https whose API, download, upload or event
/// source URL is not https fails with [`JmapSessionGetError::InsecureUrl`]:
/// the credential would go to it in clear.
pub async fn jmap_session_get<V>(
    io: Io<V>,
    http_auth: &SecretString,
    url: &Url,
) -> Result<JmapSession, JmapSessionGetError>
where
    V: Yields<HttpSend> + Yields<HttpRedirectDecide>,
{
    let session_url = match url.path() {
        "" | "/" => {
            let mut url = url.clone();
            url.set_path("/.well-known/jmap");
            url
        }
        _ => url.clone(),
    };

    let request = HttpRequest::get(session_url)
        .header("Accept", "application/json")
        .header("Authorization", http_auth.expose_secret());

    let mut send = HttpSendParams::new(request);
    let mut redirects = 0;

    loop {
        debug!("fetch JMAP session");
        trace!("session url: {}", HttpUrlLog(send.request.url.as_str()));

        let response = http_send(io, send.clone()).await?;

        if let Some(redirect) = HttpRedirect::from_response(&send.request.url, &response) {
            let downgrade =
                send.request.url.scheme() == "https" && redirect.url.scheme() != "https";

            if redirects < JMAP_SESSION_MAX_REDIRECTS && !downgrade {
                let next = http_redirect_follow(io, &send, &response, jmap_session_redirect).await;

                if let Some(mut next) = next {
                    redirects += 1;
                    next.max_body_len = send.max_body_len.saturating_sub(response.body.len());
                    send = next;
                    continue;
                }
            }

            return Err(JmapSessionGetError::UnexpectedRedirect(redirect.url));
        }

        if !response.status.is_success() {
            return Err(JmapSessionGetError::HttpStatus(*response.status));
        }

        let session: JmapSession =
            serde_json::from_slice(&response.body).map_err(JmapSessionGetError::ParseSession)?;

        if send.request.url.scheme() == "https"
            && let Some(url) = jmap_session_insecure_url(&session)
        {
            return Err(JmapSessionGetError::InsecureUrl(url.into()));
        }

        return Ok(session);
    }
}

/// The first URL of `session` a request carries the credential to whose
/// scheme is not https, if any. A URL naming no scheme (an empty template)
/// is never requested, so it is left alone.
fn jmap_session_insecure_url(session: &JmapSession) -> Option<&str> {
    let urls = [
        session.api_url.as_str(),
        session.download_url.as_str(),
        session.upload_url.as_str(),
        session.event_source_url.as_str(),
    ];

    urls.into_iter().find(|url| {
        let Some((scheme, _)) = url.split_once(':') else {
            return false;
        };

        let mut chars = scheme.chars();
        let first = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
        let rest = chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));

        first && rest && !scheme.eq_ignore_ascii_case("https")
    })
}

/// What [`jmap_session_get`] proposes for `redirect`: to follow it with the
/// credential when it keeps the origin, to stop otherwise.
fn jmap_session_redirect(redirect: &HttpRedirect) -> HttpRedirectDecision {
    if redirect.same_origin {
        HttpRedirectDecision::FollowWithAuth
    } else {
        HttpRedirectDecision::Stop
    }
}

#[cfg(test)]
mod tests {
    use alloc::{
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    use io_http::{
        coroutine::{Http, HttpOutput, HttpYield},
        rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN,
    };

    use crate::{rfc8620::session_get::*, script::*};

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
