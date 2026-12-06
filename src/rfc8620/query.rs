//! Generic JMAP `Foo/query` coroutine (RFC 8620 §5.5): [`jmap_query`] sends
//! one filter and sort and decodes the id list.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_free::io::Io;
//! use io_http::coroutine::Http;
//! use io_jmap::rfc8620::query::{JmapQueryOptions, jmap_query};
//! use secrecy::SecretString;
//! use serde_json::Value;
//! use url::Url;
//!
//! let auth = SecretString::from("Bearer xyz");
//! let api_url: Url = "https://api.example.com/jmap/".parse().unwrap();
//! let coroutine = jmap_query::<_, Value, Value>(
//!     Io::<Http>::new(),
//!     "a1".into(),
//!     &auth,
//!     &api_url,
//!     "Email/query",
//!     vec!["urn:ietf:params:jmap:mail".into()],
//!     JmapQueryOptions { limit: Some(10), ..Default::default() },
//! );
//! # let _ = coroutine;
//! ```

use core::{error::Error, fmt};

use alloc::{boxed::Box, collections::BTreeMap, string::String, vec::Vec};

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

/// Failure causes during a JMAP `Foo/query` flow.
#[derive(Debug)]
pub enum JmapQueryError {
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

impl fmt::Display for JmapQueryError {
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

impl Error for JmapQueryError {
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

impl From<JmapSendError> for JmapQueryError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapQueryError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

jmap_call_error!(JmapQueryError);

/// Options for [`jmap_query`].
#[derive(Clone, Debug)]
pub struct JmapQueryOptions<F: Serialize, S: Serialize> {
    /// The filter conditions the objects must match.
    pub filter: Option<F>,
    /// The sort comparators applied to the results.
    pub sort: Option<Vec<S>>,
    /// Zero-based index of the first result to return.
    pub position: Option<u64>,
    /// Id of the object to anchor the result window on.
    pub anchor: Option<String>,
    /// Offset of the result window relative to the anchor.
    pub anchor_offset: Option<i64>,
    /// Maximum number of results to return.
    pub limit: Option<u64>,
    /// Ask the server to compute `total`. Off by default.
    pub calculate_total: bool,
}

impl<F: Serialize, S: Serialize> Default for JmapQueryOptions<F, S> {
    fn default() -> Self {
        Self {
            filter: None,
            sort: None,
            position: None,
            anchor: None,
            anchor_offset: None,
            limit: None,
            calculate_total: false,
        }
    }
}

/// Successful output of [`jmap_query`].
#[derive(Clone, Debug)]
pub struct JmapQueryOutput {
    /// The state the query results were computed at.
    pub query_state: String,
    /// Whether the server can compute query changes from this state.
    pub can_calculate_changes: bool,
    /// Zero-based index of the first returned id.
    pub position: u64,
    /// The matching object ids in sorted order.
    pub ids: Vec<String>,
    /// The total number of matching objects, when the server computed it.
    pub total: Option<u64>,
    /// Maximum number of results to return.
    pub limit: Option<u64>,
}

/// Sends a single-call `Foo/query` and decodes its response (RFC 8620
/// §5.5).
pub async fn jmap_query<V: Yields<HttpSend>, F: Serialize, S: Serialize>(
    io: Io<V>,
    account_id: String,
    http_auth: &SecretString,
    api_url: &Url,
    method: impl Into<String>,
    capabilities: Vec<String>,
    opts: JmapQueryOptions<F, S>,
) -> Result<JmapQueryOutput, JmapQueryError> {
    let args = QueryArgs {
        account_id: &account_id,
        filter: opts.filter,
        sort: opts.sort,
        position: opts.position,
        anchor: opts.anchor,
        anchor_offset: opts.anchor_offset,
        limit: opts.limit,
        calculate_total: opts.calculate_total,
    };

    let request =
        jmap_request_one(method, capabilities, &args).map_err(JmapQueryError::SerializeArgs)?;
    jmap_query_send(io, http_auth, api_url, &request).await
}

/// Sends a pre-built `request` and decodes its first method response as a
/// `Foo/query` one.
pub async fn jmap_query_send<V: Yields<HttpSend>>(
    io: Io<V>,
    http_auth: &SecretString,
    api_url: &Url,
    request: &JmapRequest,
) -> Result<JmapQueryOutput, JmapQueryError> {
    let args: Box<RawValue> = jmap_send_one(io, http_auth, api_url, request).await?;
    let response: QueryResponse =
        serde_json::from_str(args.get()).map_err(JmapQueryError::ParseResponse)?;

    Ok(JmapQueryOutput {
        query_state: response.query_state,
        can_calculate_changes: response.can_calculate_changes,
        position: response.position,
        ids: response.ids,
        total: response.total,
        limit: response.limit,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QueryArgs<'a, F: Serialize, S: Serialize> {
    account_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    filter: Option<F>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort: Option<Vec<S>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor_offset: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u64>,
    calculate_total: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueryResponse {
    query_state: String,
    #[serde(default)]
    can_calculate_changes: bool,
    #[serde(default)]
    position: u64,
    ids: Vec<String>,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    limit: Option<u64>,
}

/// Sorts the `list` of a `Foo/get` in the order of the `Foo/query` ids it
/// was fetched by, RFC 8620 §5.1 leaving the order of `list` to the
/// server. An object whose id the query did not name goes last.
pub(crate) fn order_by_ids<T>(
    mut list: Vec<T>,
    ids: &[String],
    id: impl Fn(&T) -> Option<&str>,
) -> Vec<T> {
    let positions: BTreeMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(position, id)| (id.as_str(), position))
        .collect();

    list.sort_by_key(|item| {
        id(item)
            .and_then(|id| positions.get(id).copied())
            .unwrap_or(usize::MAX)
    });

    list
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec};

    use io_http::coroutine::{Http, HttpOutput};

    use crate::{rfc8620::query::*, script::*};

    const IO: Io<Http> = Io::new();

    fn run(reply: HttpOutput<'static>) -> Result<JmapQueryOutput, JmapQueryError> {
        let auth = SecretString::from("Bearer test");
        let url = "https://api.example.com/jmap/".parse().unwrap();
        let query = jmap_query::<_, serde_json::Value, serde_json::Value>(
            IO,
            "a1".to_string(),
            &auth,
            &url,
            "Email/query",
            vec!["urn:ietf:params:jmap:mail".to_string()],
            JmapQueryOptions {
                limit: Some(10),
                ..Default::default()
            },
        );

        script(query, vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let body = br#"{
            "methodResponses": [["Email/query", {"queryState":"qs","position":0,"ids":["e1","e2"]}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.ids, vec!["e1".to_string(), "e2".to_string()]);
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"invalidArguments"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapQueryError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapQueryError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["Email/query", {"queryState":42}, "c0"]],
            "sessionState": "s"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapQueryError::ParseResponse(_)));
    }

    #[test]
    fn total_when_calculate_total_set() {
        let body = br#"{
            "methodResponses": [["Email/query", {"queryState":"qs","position":0,"ids":[],"total":42}, "c0"]],
            "sessionState": "s"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.total, Some(42));
    }
}
