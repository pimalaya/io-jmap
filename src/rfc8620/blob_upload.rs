//! # Blob upload
//!
//! JMAP blob upload coroutine (RFC 8620 §6.1): [`jmap_blob_upload`] POSTs
//! raw bytes to the session's upload URL and parses the blob id the server
//! answers.
//!
//! A redirect fails with [`JmapBlobUploadError::UnexpectedRedirect`]: an
//! upload follows none.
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
//! let session = app.jmap_session_get(&mut state, &url).unwrap();
//! let upload_url = session.resolve_upload_url("a1").unwrap();
//! let eml = b"Subject: hi\r\n\r\nhello".to_vec();
//!
//! let out = app
//!     .jmap_blob_upload(&mut state, &upload_url, "message/rfc822", eml)
//!     .unwrap();
//!
//! println!("uploaded blob {}", out.blob_id);
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::{
    coroutine::{HttpSend, HttpSendError, HttpSendParams, http_send},
    rfc9110::{request::HttpRequest, send::HttpRedirect},
};
use log::{debug, trace};
use secrecy::{ExposeSecret, SecretString};
use serde::Deserialize;
use url::Url;

use io_http::rfc3986::redact::HttpUrlLog;

/// Failure causes during the JMAP blob-upload flow.
pub enum JmapBlobUploadError {
    /// The content type holds a CR, LF or NUL (RFC 9110 §5.5).
    InvalidContentType,
    /// The server answered with a non-2xx status.
    HttpStatus(u16),
    /// The server answered with a redirect, to this URL.
    UnexpectedRedirect(Url),
    /// The HTTP exchange failed.
    Send(HttpSendError),
    /// The method response could not be parsed.
    ParseResponse(serde_json::Error),
}

impl fmt::Display for JmapBlobUploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidContentType => {
                f.write_str("JMAP blob-upload failed: invalid content type")
            }
            Self::HttpStatus(status) => write!(f, "JMAP blob-upload failed: HTTP {status}"),
            Self::UnexpectedRedirect(url) => write!(
                f,
                "JMAP blob-upload failed: unexpected redirect to {}",
                HttpUrlLog(url.as_str())
            ),
            Self::Send(..) => f.write_str("JMAP blob-upload failed"),
            Self::ParseResponse(..) => f.write_str("JMAP blob-upload failed: parse response"),
        }
    }
}

impl Error for JmapBlobUploadError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Send(err) => Some(err),
            Self::ParseResponse(err) => Some(err),
            _ => None,
        }
    }
}

impl From<HttpSendError> for JmapBlobUploadError {
    fn from(err: HttpSendError) -> Self {
        Self::Send(err)
    }
}

impl fmt::Debug for JmapBlobUploadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidContentType => f.write_str("InvalidContentType"),
            Self::HttpStatus(status) => f.debug_tuple("HttpStatus").field(status).finish(),
            Self::UnexpectedRedirect(url) => f
                .debug_tuple("UnexpectedRedirect")
                .field(&HttpUrlLog(url.as_str()))
                .finish(),
            Self::Send(err) => f.debug_tuple("Send").field(err).finish(),
            Self::ParseResponse(err) => f.debug_tuple("ParseResponse").field(err).finish(),
        }
    }
}

/// Successful output of [`jmap_blob_upload`].
#[derive(Clone, Debug)]
pub struct JmapBlobUploadOutput {
    /// The server-assigned blob id.
    pub blob_id: String,
    /// The media type of the blob, as detected by the server.
    pub blob_type: String,
    /// The size of the blob, in bytes.
    pub size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct BlobUploadResponse {
    blob_id: String,
    r#type: String,
    size: u64,
}

/// Uploads `data` to `upload_url`, the fully resolved upload URL (no
/// template placeholders), as a blob of type `content_type` (e.g.
/// `"message/rfc822"`).
///
/// A `content_type` holding a CR, LF or NUL is refused before any request.
pub async fn jmap_blob_upload<V: Yields<HttpSend>>(
    io: Io<V>,
    http_auth: &SecretString,
    upload_url: &Url,
    content_type: &str,
    data: Vec<u8>,
) -> Result<JmapBlobUploadOutput, JmapBlobUploadError> {
    if content_type.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
        return Err(JmapBlobUploadError::InvalidContentType);
    }

    let mut http_request = HttpRequest::get(upload_url.clone())
        .header("Content-Type", content_type)
        .header("Authorization", http_auth.expose_secret())
        .body(data);
    http_request.method = "POST".into();

    debug!("upload blob");
    trace!("upload url: {}", HttpUrlLog(upload_url.as_str()));

    let response = http_send(io, HttpSendParams::new(http_request)).await?;

    if let Some(redirect) = HttpRedirect::from_response(upload_url, &response) {
        return Err(JmapBlobUploadError::UnexpectedRedirect(redirect.url));
    }

    if !response.status.is_success() {
        return Err(JmapBlobUploadError::HttpStatus(*response.status));
    }

    let response: BlobUploadResponse =
        serde_json::from_slice(&response.body).map_err(JmapBlobUploadError::ParseResponse)?;

    Ok(JmapBlobUploadOutput {
        blob_id: response.blob_id,
        blob_type: response.r#type,
        size: response.size,
    })
}

#[cfg(test)]
mod tests {
    use alloc::{format, string::ToString};

    use crate::rfc8620::blob_upload::*;

    #[test]
    fn redirect_error_keeps_no_userinfo_nor_query() {
        let location = "https://alice:hunter2@upload.example.com/a1/?token=s3cr3t";
        let err = JmapBlobUploadError::UnexpectedRedirect(location.parse().unwrap());
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
    }
}
