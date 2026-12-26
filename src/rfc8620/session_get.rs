//! # Session discovery
//!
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
//! use std::sync::Arc;
//!
//! use io_free::app;
//! use io_jmap::client::{JmapClientState, JmapRun};
//! use io_net_std::view::NetView;
//! use secrecy::SecretString;
//! use url::Url;
//!
//! app! {
//!     net: io_net_std;
//!     env: io_env_std;
//! }
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! /// The application's configuration, sharing its net view.
//! struct Config(Arc<NetView>);
//!
//! impl AsRef<Arc<NetView>> for Config {
//!     fn as_ref(&self) -> &Arc<NetView> {
//!         &self.0
//!     }
//! }
//!
//! let config = Config(Arc::new(NetView::default()));
//! let mut app = App::new(&config);
//! let mut state = JmapClientState::new(auth);
//! let session = app.jmap_session_get(&mut state, &url).unwrap();
//!
//! println!("{session:?}");
//! ```

use core::{error::Error, fmt};

use alloc::string::String;

use io_free::{io::Io, vocab::Yields};
use io_http::{
    coroutine::{
        HttpRedirectDecide, HttpRedirectDecision, HttpSend, HttpSendError, HttpSendParams,
        http_redirect_follow, http_send,
    },
    rfc3986::redact::HttpUrlLog,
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
    use alloc::{format, string::ToString};

    use io_http::{coroutine::HttpRedirectDecision, rfc9110::send::HttpRedirect};

    use crate::rfc8620::session_get::*;

    /// The redirect not followed keeps the userinfo of the URL it came
    /// from, which the message leaves out, with the query.
    #[test]
    fn redirect_error_keeps_no_userinfo() {
        let url = "https://alice:hunter2@api.example.com/jmap/session?token=s3cr3t";
        let err = JmapSessionGetError::UnexpectedRedirect(url.parse().unwrap());
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
    }

    #[test]
    fn redirects_ask_the_host_proposing_by_origin() {
        let to = "https://api.example.com/jmap/session".parse().unwrap();
        let same = HttpRedirect {
            url: to,
            same_origin: true,
        };
        let proposed = jmap_session_redirect(&same);
        assert_eq!(proposed, HttpRedirectDecision::FollowWithAuth);

        let to = "https://www.example.com/.well-known/jmap".parse().unwrap();
        let other = HttpRedirect {
            url: to,
            same_origin: false,
        };
        assert_eq!(jmap_session_redirect(&other), HttpRedirectDecision::Stop);
    }

    /// The refusal shows the URL without its query values.
    #[test]
    fn insecure_url_error_keeps_no_query() {
        let err = JmapSessionGetError::InsecureUrl("http://a.example/?token=s3cr3t".into());
        assert!(!err.to_string().contains("s3cr3t"), "{err}");
        assert!(!format!("{err:?}").contains("s3cr3t"), "{err:?}");
    }
}
