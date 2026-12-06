//! JMAP session discovery coroutine (RFC 8620 §2): [`jmap_session_get`] GETs
//! either `/.well-known/jmap` (for a base URL) or the supplied URL directly,
//! returning the parsed [`JmapSession`].
//!
//! A redirect keeping the scheme, host and port is followed, with the same
//! credential, [`JMAP_SESSION_MAX_REDIRECTS`] times at most; any other
//! fails with [`JmapSessionGetError::UnexpectedRedirect`], the credential
//! never sent to another origin.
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

use core::fmt;

use io_free::{io::Io, vocab::Yields};
use io_http::{
    coroutine::{HttpSend, HttpSendError, HttpSendParams, http_send},
    rfc9110::{request::HttpRequest, send::HttpRedirect},
};
use log::{debug, trace};
use secrecy::{ExposeSecret, SecretString};
use thiserror::Error;
use url::Url;

use crate::rfc8620::{JmapUrlLog, session::JmapSession};

/// How many redirects [`jmap_session_get`] follows.
pub const JMAP_SESSION_MAX_REDIRECTS: usize = 5;

/// Failure causes during the JMAP session-get flow.
#[derive(Error)]
pub enum JmapSessionGetError {
    /// The server answered with a non-2xx status.
    #[error("JMAP session-get failed: HTTP {0}")]
    HttpStatus(u16),
    /// The server redirected to another origin, or past
    /// [`JMAP_SESSION_MAX_REDIRECTS`]: this URL is the redirect not
    /// followed.
    #[error("JMAP session-get failed: unexpected redirect to {}", JmapUrlLog(.0.as_str()))]
    UnexpectedRedirect(Url),
    /// The HTTP exchange failed.
    #[error("JMAP session-get failed: {0}")]
    Send(#[from] HttpSendError),
    /// The session object could not be parsed.
    #[error("JMAP session-get failed: parse session: {0}")]
    ParseSession(#[source] serde_json::Error),
}

impl fmt::Debug for JmapSessionGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => f.debug_tuple("HttpStatus").field(status).finish(),
            Self::UnexpectedRedirect(url) => f
                .debug_tuple("UnexpectedRedirect")
                .field(&JmapUrlLog(url.as_str()))
                .finish(),
            Self::Send(err) => f.debug_tuple("Send").field(err).finish(),
            Self::ParseSession(err) => f.debug_tuple("ParseSession").field(err).finish(),
        }
    }
}

/// Fetches the JMAP session (RFC 8620 §2).
///
/// `url` is either a base URL for discovery (`https://mail.example.com`,
/// triggering `GET /.well-known/jmap`) or a direct session endpoint
/// (`https://api.example.com/jmap/session/`, used as-is).
pub async fn jmap_session_get<V: Yields<HttpSend>>(
    io: Io<V>,
    http_auth: &SecretString,
    url: &Url,
) -> Result<JmapSession, JmapSessionGetError> {
    let mut session_url = match url.path() {
        "" | "/" => {
            let mut url = url.clone();
            url.set_path("/.well-known/jmap");
            url
        }
        _ => url.clone(),
    };

    let mut redirects = 0;

    loop {
        debug!("fetch JMAP session");
        trace!("session url: {}", JmapUrlLog(session_url.as_str()));

        let request = HttpRequest::get(session_url.clone())
            .header("Accept", "application/json")
            .header("Authorization", http_auth.expose_secret());

        let response = http_send(io, HttpSendParams::new(request)).await?;

        if let Some(redirect) = HttpRedirect::from_response(&session_url, &response) {
            if !redirect.same_origin || redirects == JMAP_SESSION_MAX_REDIRECTS {
                return Err(JmapSessionGetError::UnexpectedRedirect(redirect.url));
            }

            redirects += 1;
            session_url = redirect.url;
            continue;
        }

        if !response.status.is_success() {
            return Err(JmapSessionGetError::HttpStatus(*response.status));
        }

        return serde_json::from_slice(&response.body).map_err(JmapSessionGetError::ParseSession);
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

    use io_http::coroutine::{Http, HttpOutput};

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
}
