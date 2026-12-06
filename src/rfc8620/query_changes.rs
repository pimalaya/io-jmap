//! Generic JMAP `Foo/queryChanges` coroutine (RFC 8620 §5.6):
//! [`jmap_query_changes`] sends a `since_query_state` cursor and decodes
//! the removed and added id deltas.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_free::io::Io;
//! use io_http::coroutine::Http;
//! use io_jmap::rfc8620::query_changes::{
//!     JmapQueryChangesOptions, jmap_query_changes,
//! };
//! use secrecy::SecretString;
//! use serde_json::Value;
//! use url::Url;
//!
//! let auth = SecretString::from("Bearer xyz");
//! let api_url: Url = "https://api.example.com/jmap/".parse().unwrap();
//! let coroutine = jmap_query_changes::<_, Value, Value>(
//!     Io::<Http>::new(),
//!     "a1".into(),
//!     &auth,
//!     &api_url,
//!     "Email/queryChanges",
//!     vec!["urn:ietf:params:jmap:mail".into()],
//!     "qs1",
//!     JmapQueryChangesOptions::default(),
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
    send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
};

/// A single added item in a `Foo/queryChanges` response (RFC 8620 §5.6).
#[derive(Clone, Debug, Deserialize)]
pub struct JmapAddedItem {
    /// The id of the added object.
    pub id: String,
    /// The zero-based position of the object in the query results.
    pub index: u64,
}

/// Failure causes during a JMAP `Foo/queryChanges` flow.
#[derive(Debug)]
pub enum JmapQueryChangesError {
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

impl fmt::Display for JmapQueryChangesError {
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

impl Error for JmapQueryChangesError {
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

impl From<JmapSendError> for JmapQueryChangesError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapQueryChangesError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

/// Options for [`jmap_query_changes`].
#[derive(Clone, Debug)]
pub struct JmapQueryChangesOptions<F: Serialize, S: Serialize> {
    /// The filter conditions the objects must match.
    pub filter: Option<F>,
    /// The sort comparators applied to the results.
    pub sort: Option<Vec<S>>,
    /// Server-side cap on the number of changes returned.
    pub max_changes: Option<u64>,
    /// Only report changes up to this id in the sorted results.
    pub up_to_id: Option<String>,
    /// Ask the server to compute `total`. Off by default.
    pub calculate_total: bool,
}

impl<F: Serialize, S: Serialize> Default for JmapQueryChangesOptions<F, S> {
    fn default() -> Self {
        Self {
            filter: None,
            sort: None,
            max_changes: None,
            up_to_id: None,
            calculate_total: false,
        }
    }
}

jmap_call_error!(JmapQueryChangesError);

/// Successful output of [`jmap_query_changes`].
#[derive(Clone, Debug)]
pub struct JmapQueryChangesOutput {
    /// The new query state after the call.
    pub new_query_state: String,
    /// The total number of matching objects, when the server computed it.
    pub total: Option<u64>,
    /// Ids removed from the query results since the requested state.
    pub removed: Vec<String>,
    /// Items added to the query results since the requested state, with
    /// their positions.
    pub added: Vec<JmapAddedItem>,
}

/// Sends a single-call `Foo/queryChanges` and decodes its response (RFC
/// 8620 §5.6).
#[allow(clippy::too_many_arguments)]
pub async fn jmap_query_changes<V: Yields<HttpSend>, F: Serialize, S: Serialize>(
    io: Io<V>,
    account_id: String,
    http_auth: &SecretString,
    api_url: &Url,
    method: impl Into<String>,
    capabilities: Vec<String>,
    since_query_state: impl Into<String>,
    opts: JmapQueryChangesOptions<F, S>,
) -> Result<JmapQueryChangesOutput, JmapQueryChangesError> {
    let since_query_state = since_query_state.into();
    let args = QueryChangesArgs {
        account_id: &account_id,
        filter: opts.filter,
        sort: opts.sort,
        since_query_state: &since_query_state,
        max_changes: opts.max_changes,
        up_to_id: opts.up_to_id,
        calculate_total: opts.calculate_total,
    };

    let request = jmap_request_one(method, capabilities, &args)
        .map_err(JmapQueryChangesError::SerializeArgs)?;
    let args: Box<RawValue> = jmap_send_one(io, http_auth, api_url, &request).await?;
    let response: QueryChangesResponse =
        serde_json::from_str(args.get()).map_err(JmapQueryChangesError::ParseResponse)?;

    Ok(JmapQueryChangesOutput {
        new_query_state: response.new_query_state,
        total: response.total,
        removed: response.removed,
        added: response.added,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QueryChangesArgs<'a, F: Serialize, S: Serialize> {
    account_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    filter: Option<F>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort: Option<Vec<S>>,
    since_query_state: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_changes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    up_to_id: Option<String>,
    calculate_total: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryChangesResponse {
    new_query_state: String,
    #[serde(default)]
    total: Option<u64>,
    removed: Vec<String>,
    added: Vec<JmapAddedItem>,
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec};

    use io_http::coroutine::{Http, HttpOutput};

    use crate::{rfc8620::query_changes::*, script::*};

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
