//! # Method call exchange
//!
//! The exchange every JMAP method coroutine runs: [`jmap_send`] serialises a
//! [`JmapRequest`] as JSON, POSTs it to the API URL with one `HttpSend`,
//! and deserialises the [`JmapResponse`] body.
//!
//! A 3xx response fails with [`JmapSendError::UnexpectedRedirect`]: an API
//! call follows no redirect.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8620::request::JmapBatch,
//! };
//! use secrecy::SecretString;
//! use serde_json::json;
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
//! app.jmap_session_get(&mut state, &url).unwrap();
//!
//! let mut batch = JmapBatch::new();
//! batch.add("Email/get", json!({ "accountId": "a1", "ids": null }));
//! let request = batch.into_request(vec!["urn:ietf:params:jmap:core".into()]);
//! let response = app.jmap_raw(&mut state, request).unwrap();
//!
//! println!("{:?}", response.method_responses);
//! ```

use core::{error::Error, fmt};

use alloc::{boxed::Box, string::String, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::{
    coroutine::{HttpSend, HttpSendError, HttpSendParams, http_send},
    rfc3986::redact::HttpUrlLog,
    rfc9110::{request::HttpRequest, response::HttpResponse, send::HttpRedirect},
};
use log::{debug, trace};
use secrecy::{ExposeSecret, SecretString};
use serde::Serialize;
use serde_json::value::RawValue;
use url::Url;

use crate::rfc8620::{
    error::{JmapMethodError, JmapRequestError},
    request::{JmapBatch, JmapRequest, JmapResponse},
};

/// Failure causes during the JMAP send flow.
pub enum JmapSendError {
    /// The server answered with a non-2xx status.
    HttpStatus(u16),
    /// The server refused the request whole (RFC 8620 §3.6.1).
    Request {
        /// The HTTP status of the response.
        status: u16,
        /// The problem the response body names.
        error: JmapRequestError,
    },
    /// The server answered with a redirect, to this URL.
    UnexpectedRedirect(Url),
    /// The HTTP exchange failed.
    Send(HttpSendError),
    /// The request could not be serialized.
    SerializeRequest(serde_json::Error),
    /// The method response could not be parsed.
    ParseResponse(serde_json::Error),
}

impl fmt::Display for JmapSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => write!(f, "JMAP send failed: HTTP {status}"),
            Self::Request { status, .. } => write!(f, "JMAP send failed: HTTP {status}"),
            Self::UnexpectedRedirect(url) => write!(
                f,
                "JMAP send failed: unexpected redirect to {}",
                HttpUrlLog(url.as_str())
            ),
            Self::Send(..) => f.write_str("JMAP send failed"),
            Self::SerializeRequest(..) => f.write_str("JMAP send failed: serialize request"),
            Self::ParseResponse(..) => f.write_str("JMAP send failed: parse response"),
        }
    }
}

impl Error for JmapSendError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Request { error, .. } => Some(error),
            Self::Send(err) => Some(err),
            Self::SerializeRequest(err) => Some(err),
            Self::ParseResponse(err) => Some(err),
            _ => None,
        }
    }
}

impl From<HttpSendError> for JmapSendError {
    fn from(err: HttpSendError) -> Self {
        Self::Send(err)
    }
}

impl fmt::Debug for JmapSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => f.debug_tuple("HttpStatus").field(status).finish(),
            Self::Request { status, error } => f
                .debug_struct("Request")
                .field("status", status)
                .field("error", error)
                .finish(),
            Self::UnexpectedRedirect(url) => f
                .debug_tuple("UnexpectedRedirect")
                .field(&HttpUrlLog(url.as_str()))
                .finish(),
            Self::Send(err) => f.debug_tuple("Send").field(err).finish(),
            Self::SerializeRequest(err) => f.debug_tuple("SerializeRequest").field(err).finish(),
            Self::ParseResponse(err) => f.debug_tuple("ParseResponse").field(err).finish(),
        }
    }
}

/// Why one method call failed: the exchange, a response missing, or the
/// error the server answered the call with.
///
/// Every error of a coroutine making one call converts from it (see
/// [`jmap_call_error`]).
#[derive(Debug)]
pub(crate) enum JmapCallError {
    /// The response carried no method response.
    MissingResponse,
    /// The exchange failed.
    Send(JmapSendError),
    /// The server answered the call with a method error.
    Method(JmapMethodError),
}

/// Sends `request` to `api_url` with the `Authorization` value `http_auth`,
/// and parses the JMAP response.
pub async fn jmap_send<V: Yields<HttpSend>>(
    io: Io<V>,
    http_auth: &SecretString,
    api_url: &Url,
    request: &JmapRequest,
) -> Result<JmapResponse, JmapSendError> {
    let body = serde_json::to_vec(request).map_err(JmapSendError::SerializeRequest)?;

    let mut http_request = HttpRequest::get(api_url.clone())
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .header("Authorization", http_auth.expose_secret())
        .body(body);

    http_request.method = "POST".into();

    debug!("send JMAP request");
    trace!("api url: {}", HttpUrlLog(api_url.as_str()));

    let response = http_send(io, HttpSendParams::new(http_request)).await?;

    if let Some(redirect) = HttpRedirect::from_response(api_url, &response) {
        return Err(JmapSendError::UnexpectedRedirect(redirect.url));
    }

    if !response.status.is_success() {
        return Err(jmap_status_error(&response));
    }

    serde_json::from_slice(&response.body).map_err(JmapSendError::ParseResponse)
}

/// Converts [`JmapCallError`] into errors carrying the variants
/// `MissingResponse`, `Send` and `Method`.
macro_rules! jmap_call_error {
    ($($error:ty),* $(,)?) => {
        $(
            impl From<$crate::rfc8620::send::JmapCallError> for $error {
                fn from(err: $crate::rfc8620::send::JmapCallError) -> Self {
                    match err {
                        $crate::rfc8620::send::JmapCallError::MissingResponse => {
                            Self::MissingResponse
                        }
                        $crate::rfc8620::send::JmapCallError::Send(err) => Self::Send(err),
                        $crate::rfc8620::send::JmapCallError::Method(err) => Self::Method(err),
                    }
                }
            }
        )*
    };
}

pub(crate) use jmap_call_error;

/// A request holding the one call `method`, its arguments `args`.
pub(crate) fn jmap_request_one<A: Serialize>(
    method: impl Into<String>,
    capabilities: Vec<String>,
    args: &A,
) -> Result<JmapRequest, serde_json::Error> {
    let args = serde_json::to_value(args)?;
    let mut batch = JmapBatch::new();
    batch.add(method, args);
    Ok(batch.into_request(capabilities))
}

/// Sends `request` and gives the arguments of its first method response.
pub(crate) async fn jmap_send_one<V: Yields<HttpSend>>(
    io: Io<V>,
    http_auth: &SecretString,
    api_url: &Url,
    request: &JmapRequest,
) -> Result<Box<RawValue>, JmapCallError> {
    let response = jmap_send(io, http_auth, api_url, request).await;
    let response = response.map_err(JmapCallError::Send)?;
    let mut responses = response.method_responses.into_iter();
    let first = responses.next().ok_or(JmapCallError::MissingResponse)?;
    jmap_method_args(first).map_err(JmapCallError::Method)
}

/// The error a non-2xx answer to a JMAP request reads as: the problem its
/// body names (RFC 7807), or its status.
pub(crate) fn jmap_status_error(response: &HttpResponse) -> JmapSendError {
    let status = *response.status;

    match JmapRequestError::from_body(&response.body) {
        Some(error) => JmapSendError::Request { status, error },
        None => JmapSendError::HttpStatus(status),
    }
}

/// The arguments of one method response, or the error the server answered
/// the call with.
pub(crate) fn jmap_method_args(
    (name, args, _): (String, Box<RawValue>, String),
) -> Result<Box<RawValue>, JmapMethodError> {
    if name == "error" {
        let err = serde_json::from_str(args.get()).unwrap_or_else(JmapMethodError::unreadable);
        return Err(err);
    }

    Ok(args)
}

#[cfg(test)]
mod tests {
    use alloc::{format, string::ToString};

    use crate::rfc8620::send::*;

    #[test]
    fn redirect_error_keeps_no_userinfo_nor_query() {
        let location = "https://alice:hunter2@other.example.com/jmap/?token=s3cr3t";
        let err = JmapSendError::UnexpectedRedirect(location.parse().unwrap());
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
    }
}
