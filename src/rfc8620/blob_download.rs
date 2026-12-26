//! # Blob download
//!
//! JMAP blob download coroutine (RFC 8620 §6.2): [`jmap_blob_download`] GETs
//! the caller-resolved download URL and returns the response body.
//!
//! A redirect asks io-http's [`HttpRedirectDecide`] through
//! [`http_redirect_follow`], proposing to follow with the credential when it
//! keeps the scheme, host and port, and to stop otherwise: a server may hand
//! its blobs out from another host. A host delegating to io-http's layer
//! gets that proposal, so a redirect to another origin fails with
//! [`JmapBlobDownloadError::UnexpectedRedirect`]. A host answering the
//! request itself decides, a cross-origin follow carrying the credential
//! only on [`HttpRedirectDecision::FollowWithAuth`]. A redirect from https
//! to another scheme is never followed, and the coroutine follows
//! [`JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS`] redirects at most.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::client::{JmapClientState, JmapRun};
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! # use io_net_std::view::NetView;
//! # use io_free::app;
//! # app! {
//! #     net: io_net_std;
//! #     env: io_env_std;
//! # }
//! # struct Config(std::sync::Arc<NetView>);
//! # impl AsRef<std::sync::Arc<NetView>> for Config {
//! #     fn as_ref(&self) -> &std::sync::Arc<NetView> {
//! #         &self.0
//! #     }
//! # }
//! # let config = Config(std::sync::Arc::new(NetView::default()));
//! let mut app = App::new(&config);
//! let mut state = JmapClientState::new(auth);
//! let download_url = app
//!     .jmap_session_get(&mut state, &url)
//!     .unwrap()
//!     .resolve_download_url("a1", "b1", "message.eml", "message/rfc822")
//!     .unwrap();
//!
//! let data = app.jmap_blob_download(&mut state, &download_url).unwrap();
//!
//! println!("downloaded {} bytes", data.len());
//! ```

use core::{error::Error, fmt};

use alloc::vec::Vec;

use io_free::{io::Io, vocab::Yields};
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

use io_http::rfc3986::redact::HttpUrlLog;

/// How many redirects [`jmap_blob_download`] follows.
pub const JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS: usize = 5;

/// Failure causes during the JMAP blob-download flow.
pub enum JmapBlobDownloadError {
    /// The server answered with a non-2xx status.
    HttpStatus(u16),
    /// The server redirected and the host decided to stop (by default on
    /// another origin), the redirect left https, or it came past
    /// [`JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS`]: this URL is the redirect not
    /// followed.
    UnexpectedRedirect(Url),
    /// The HTTP exchange failed, or the blob exceeded its bound
    /// (`BodyTooLarge`).
    Send(HttpSendError),
}

impl fmt::Display for JmapBlobDownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => write!(f, "JMAP blob-download failed: HTTP {status}"),
            Self::UnexpectedRedirect(url) => write!(
                f,
                "JMAP blob-download failed: unexpected redirect to {}",
                HttpUrlLog(url.as_str())
            ),
            Self::Send(..) => f.write_str("JMAP blob-download failed"),
        }
    }
}

impl Error for JmapBlobDownloadError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Send(err) => Some(err),
            _ => None,
        }
    }
}

impl From<HttpSendError> for JmapBlobDownloadError {
    fn from(err: HttpSendError) -> Self {
        Self::Send(err)
    }
}

impl fmt::Debug for JmapBlobDownloadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => f.debug_tuple("HttpStatus").field(status).finish(),
            Self::UnexpectedRedirect(url) => f
                .debug_tuple("UnexpectedRedirect")
                .field(&HttpUrlLog(url.as_str()))
                .finish(),
            Self::Send(err) => f.debug_tuple("Send").field(err).finish(),
        }
    }
}

/// Downloads the blob at `download_url`, the fully resolved download URL
/// (no template placeholders), failing once it exceeds `max_len` bytes
/// ([`HTTP_DEFAULT_MAX_BODY_LEN`] for io-http's default).
///
/// `max_len` bounds every body read on the way, the redirects' included:
/// each hop asks what the bodies before it left, so a chain of redirects
/// reads `max_len` bytes at most, never one `max_len` per hop.
///
/// A redirect asks [`HttpRedirectDecide`], proposing
/// [`HttpRedirectDecision::FollowWithAuth`] on the same origin and
/// [`HttpRedirectDecision::Stop`] on another, and is followed as the host
/// decides, [`JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS`] times at most. A redirect
/// from https to another scheme fails without asking: the credential, or
/// the blob, would go in clear.
///
/// [`HTTP_DEFAULT_MAX_BODY_LEN`]: io_http::rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN
pub async fn jmap_blob_download<V>(
    io: Io<V>,
    http_auth: &SecretString,
    download_url: &Url,
    max_len: usize,
) -> Result<Vec<u8>, JmapBlobDownloadError>
where
    V: Yields<HttpSend> + Yields<HttpRedirectDecide>,
{
    let request =
        HttpRequest::get(download_url.clone()).header("Authorization", http_auth.expose_secret());

    let mut send = HttpSendParams {
        max_body_len: max_len,
        ..HttpSendParams::new(request)
    };

    let mut redirects = 0;

    loop {
        debug!("download blob");
        trace!("download url: {}", HttpUrlLog(send.request.url.as_str()));

        let response = http_send(io, send.clone()).await?;

        if let Some(redirect) = HttpRedirect::from_response(&send.request.url, &response) {
            let downgrade =
                send.request.url.scheme() == "https" && redirect.url.scheme() != "https";

            if redirects < JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS && !downgrade {
                let next = http_redirect_follow(io, &send, &response, jmap_blob_redirect).await;

                if let Some(mut next) = next {
                    redirects += 1;
                    next.max_body_len = send.max_body_len.saturating_sub(response.body.len());
                    send = next;
                    continue;
                }
            }

            return Err(JmapBlobDownloadError::UnexpectedRedirect(redirect.url));
        }

        if !response.status.is_success() {
            return Err(JmapBlobDownloadError::HttpStatus(*response.status));
        }

        return Ok(response.body);
    }
}

/// What [`jmap_blob_download`] proposes for `redirect`: to follow with the
/// credential on the same origin, to stop on another.
fn jmap_blob_redirect(redirect: &HttpRedirect) -> HttpRedirectDecision {
    if redirect.same_origin {
        HttpRedirectDecision::FollowWithAuth
    } else {
        HttpRedirectDecision::Stop
    }
}

#[cfg(test)]
mod tests {
    use alloc::{format, string::ToString};

    use crate::rfc8620::blob_download::*;

    #[test]
    fn redirect_error_keeps_no_userinfo_nor_query() {
        let location = "https://alice:hunter2@cdn.example.com/blob?token=s3cr3t";
        let err = JmapBlobDownloadError::UnexpectedRedirect(location.parse().unwrap());
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
    }
}
