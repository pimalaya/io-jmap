//! Generic JMAP `Foo/changes` coroutine (RFC 8620 §5.2): [`jmap_changes`]
//! sends a `since_state` cursor and decodes the changed-id lists.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_free::io::Io;
//! use io_http::coroutine::Http;
//! use io_jmap::rfc8620::changes::{JmapChangesOptions, jmap_changes};
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let auth = SecretString::from("Bearer xyz");
//! let api_url: Url = "https://api.example.com/jmap/".parse().unwrap();
//! let coroutine = jmap_changes(
//!     Io::<Http>::new(),
//!     "a1".into(),
//!     &auth,
//!     &api_url,
//!     "Email/changes",
//!     vec!["urn:ietf:params:jmap:mail".into()],
//!     "s1",
//!     JmapChangesOptions::default(),
//! );
//! # let _ = coroutine;
//! ```

use core::{error::Error, fmt};

use alloc::{boxed::Box, string::String, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use url::Url;

use crate::rfc8620::{
    error::JmapMethodError,
    request::JmapRequest,
    send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
};

/// Failure causes during a JMAP `Foo/changes` flow.
#[derive(Debug)]
pub enum JmapChangesError {
    /// The response carried no method response.
    MissingResponse,
    /// The inner send coroutine failed.
    Send(JmapSendError),
    /// The method arguments could not be serialized.
    SerializeArgs(serde_json::Error),
    /// The method response could not be parsed.
    ParseResponse(serde_json::Error),
    /// The server returned a method-level error.
    Method(JmapMethodError),
}

impl fmt::Display for JmapChangesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingResponse => f.write_str("missing response in method_responses"),
            Self::Send(..) => f.write_str("send request"),
            Self::SerializeArgs(..) => f.write_str("serialize args"),
            Self::ParseResponse(..) => f.write_str("parse response"),
            Self::Method(..) => f.write_str("method call refused"),
        }
    }
}

impl Error for JmapChangesError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Send(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::ParseResponse(err) => Some(err),
            Self::Method(err) => Some(err),
            _ => None,
        }
    }
}

impl From<JmapSendError> for JmapChangesError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapChangesError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

jmap_call_error!(JmapChangesError);

/// Options for [`jmap_changes`].
#[derive(Clone, Debug, Default)]
pub struct JmapChangesOptions {
    /// Server-side cap on the number of changes returned. `None` lets the
    /// server pick.
    pub max_changes: Option<u64>,
}

/// Successful output of [`jmap_changes`] and of the per-type wrappers
/// ([`jmap_mailbox_changes`], [`jmap_email_changes`],
/// [`jmap_thread_changes`] and the others).
///
/// [`jmap_mailbox_changes`]: crate::rfc8621::mailbox::changes::jmap_mailbox_changes
/// [`jmap_email_changes`]: crate::rfc8621::email::changes::jmap_email_changes
/// [`jmap_thread_changes`]: crate::rfc8621::thread::changes::jmap_thread_changes
#[derive(Clone, Debug)]
pub struct JmapChangesOutput {
    /// The new server state after the call.
    pub new_state: String,
    /// Whether more changes are available via a follow-up call.
    pub has_more_changes: bool,
    /// Ids of objects created since the requested state.
    pub created: Vec<String>,
    /// Ids of objects updated since the requested state.
    pub updated: Vec<String>,
    /// Ids of objects destroyed since the requested state.
    pub destroyed: Vec<String>,
}

/// Sends a single-call `Foo/changes` and decodes its response (RFC 8620
/// §5.2).
#[allow(clippy::too_many_arguments)]
pub async fn jmap_changes<V: Yields<HttpSend>>(
    io: Io<V>,
    account_id: String,
    http_auth: &SecretString,
    api_url: &Url,
    method: impl Into<String>,
    capabilities: Vec<String>,
    since_state: impl Into<String>,
    opts: JmapChangesOptions,
) -> Result<JmapChangesOutput, JmapChangesError> {
    let since_state = since_state.into();
    let args = ChangesArgs {
        account_id: &account_id,
        since_state: &since_state,
        max_changes: opts.max_changes,
    };

    let request =
        jmap_request_one(method, capabilities, &args).map_err(JmapChangesError::SerializeArgs)?;
    jmap_changes_send(io, http_auth, api_url, &request).await
}

/// Sends a pre-built `request` and decodes its first method response as a
/// `Foo/changes` one.
pub async fn jmap_changes_send<V: Yields<HttpSend>>(
    io: Io<V>,
    http_auth: &SecretString,
    api_url: &Url,
    request: &JmapRequest,
) -> Result<JmapChangesOutput, JmapChangesError> {
    let args: Box<RawValue> = jmap_send_one(io, http_auth, api_url, request).await?;
    let response: ChangesResponse =
        serde_json::from_str(args.get()).map_err(JmapChangesError::ParseResponse)?;

    Ok(JmapChangesOutput {
        new_state: response.new_state,
        has_more_changes: response.has_more_changes,
        created: response.created,
        updated: response.updated,
        destroyed: response.destroyed,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChangesArgs<'a> {
    account_id: &'a str,
    since_state: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_changes: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangesResponse {
    new_state: String,
    has_more_changes: bool,
    created: Vec<String>,
    updated: Vec<String>,
    destroyed: Vec<String>,
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec};

    use io_http::coroutine::{Http, HttpOutput};

    use crate::{rfc8620::changes::*, script::*};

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
