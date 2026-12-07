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
//! use io_jmap::client::{JmapClient, JmapClientStd};
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let download_url = client
//!     .session()
//!     .unwrap()
//!     .resolve_download_url("a1", "b1", "message.eml", "message/rfc822")
//!     .unwrap();
//!
//! let data = client.blob_download(&download_url).unwrap();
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
    use alloc::{
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    use io_http::{
        coroutine::{Http, HttpOutput, HttpYield},
        rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN,
        rfc9112::send::Http11SendError,
    };

    use crate::{rfc8620::blob_download::*, script::*};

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
