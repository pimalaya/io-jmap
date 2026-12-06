//! JMAP blob download coroutine (RFC 8620 §6.2): [`jmap_blob_download`] GETs
//! the caller-resolved download URL and returns the response body.
//!
//! A redirect fails with [`JmapBlobDownloadError::UnexpectedRedirect`]: a
//! download follows none.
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
    coroutine::{HttpSend, HttpSendError, HttpSendParams, http_send},
    rfc9110::{request::HttpRequest, send::HttpRedirect},
};
use log::{debug, trace};
use secrecy::{ExposeSecret, SecretString};
use url::Url;

use io_http::rfc3986::redact::HttpUrlLog;

/// Failure causes during the JMAP blob-download flow.
pub enum JmapBlobDownloadError {
    /// The server answered with a non-2xx status.
    HttpStatus(u16),
    /// The server answered with a redirect, to this URL.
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
/// [`HTTP_DEFAULT_MAX_BODY_LEN`]: io_http::rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN
pub async fn jmap_blob_download<V: Yields<HttpSend>>(
    io: Io<V>,
    http_auth: &SecretString,
    download_url: &Url,
    max_len: usize,
) -> Result<Vec<u8>, JmapBlobDownloadError> {
    let request =
        HttpRequest::get(download_url.clone()).header("Authorization", http_auth.expose_secret());

    debug!("download blob");
    trace!("download url: {}", HttpUrlLog(download_url.as_str()));

    let params = HttpSendParams {
        max_body_len: max_len,
        ..HttpSendParams::new(request)
    };

    let response = http_send(io, params).await?;

    if let Some(redirect) = HttpRedirect::from_response(download_url, &response) {
        return Err(JmapBlobDownloadError::UnexpectedRedirect(redirect.url));
    }

    if !response.status.is_success() {
        return Err(JmapBlobDownloadError::HttpStatus(*response.status));
    }

    Ok(response.body)
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec};

    use io_http::{
        coroutine::{Http, HttpOutput},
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

    #[test]
    fn redirect_yields_redirect() {
        let location = "https://cdn.example.com/blob";
        let err = run(send_with(302, &[("Location", location)])).unwrap_err();

        match err {
            JmapBlobDownloadError::UnexpectedRedirect(url) => {
                assert_eq!(url.host_str(), Some("cdn.example.com"));
            }
            err => panic!("expected UnexpectedRedirect, got {err:?}"),
        }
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
