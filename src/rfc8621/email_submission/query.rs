//! # EmailSubmission/query
//!
//! Batched JMAP `EmailSubmission/query` + `EmailSubmission/get` coroutine (RFC
//! 8621 §7.3 + §7.2): one HTTP request, server-side `#ids` back-reference.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::email_submission::query::JmapEmailSubmissionQueryOptions,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! # use io_free_hosts::net::view::NetView;
//! # io_free::app! {
//! #     net: io_free_hosts::net::std;
//! #     env: io_free_hosts::env::std;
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
//! let opts = JmapEmailSubmissionQueryOptions::default();
//! let out = app
//!     .jmap_email_submission_query(&mut state, opts)
//!     .unwrap();
//!
//! println!("{} submissions", out.submissions.len());
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        error::JmapMethodError,
        query::order_by_ids,
        request::JmapBatch,
        request::JmapResultReference,
        send::*,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email_submission::{JMAP_SUBMISSION_CAPABILITY, JmapEmailSubmission, JmapUndoStatus},
    },
};

/// Failure causes during a batched JMAP `EmailSubmission/query` + `/get` flow.
#[derive(Debug)]
pub enum JmapEmailSubmissionQueryError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The response carried no query response.
    MissingQueryResponse,
    /// The response carried no get response.
    MissingGetResponse,
    /// The inner send coroutine failed.
    Send(JmapSendError),
    /// The method arguments could not be serialized.
    SerializeArgs(serde_json::Error),
    /// The query response could not be parsed.
    ParseQueryResponse(serde_json::Error),
    /// The get response could not be parsed.
    ParseGetResponse(serde_json::Error),
    /// The server returned a method-level error for the query call.
    QueryMethod(JmapMethodError),
    /// The server returned a method-level error for the get call.
    GetMethod(JmapMethodError),
}

impl fmt::Display for JmapEmailSubmissionQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP EmailSubmission/query failed"),
            Self::MissingQueryResponse => f.write_str("JMAP EmailSubmission/query failed: missing EmailSubmission/query response in method_responses"),
            Self::MissingGetResponse => f.write_str("JMAP EmailSubmission/query failed: missing EmailSubmission/get response in method_responses"),
            Self::Send(..) => f.write_str("JMAP EmailSubmission/query failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP EmailSubmission/query failed: serialize args"),
            Self::ParseQueryResponse(..) => f.write_str("JMAP EmailSubmission/query failed: parse EmailSubmission/query response"),
            Self::ParseGetResponse(..) => f.write_str("JMAP EmailSubmission/query failed: parse EmailSubmission/get response"),
            Self::QueryMethod(..) => f.write_str("JMAP EmailSubmission/query failed: EmailSubmission/query"),
            Self::GetMethod(..) => f.write_str("JMAP EmailSubmission/query failed: EmailSubmission/get"),
        }
    }
}

impl Error for JmapEmailSubmissionQueryError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Send(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::ParseQueryResponse(err) => Some(err),
            Self::ParseGetResponse(err) => Some(err),
            Self::QueryMethod(err) => Some(err),
            Self::GetMethod(err) => Some(err),
            _ => None,
        }
    }
}

impl From<JmapSessionAccountError> for JmapEmailSubmissionQueryError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapEmailSubmissionQueryError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

/// Filter condition for `EmailSubmission/query` (RFC 8621 §7.4).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapEmailSubmissionFilter {
    /// Only submissions sent from these identities.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub identity_ids: Option<Vec<String>>,
    /// Only submissions of these emails.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email_ids: Option<Vec<String>>,
    /// Only submissions of emails in these threads.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_ids: Option<Vec<String>>,
    /// Only submissions with this undo status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_status: Option<JmapUndoStatus>,
    /// RFC 3339 upper bound on the sendAt date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// RFC 3339 lower bound on the sendAt date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

/// Sort property for `EmailSubmission/query`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum JmapEmailSubmissionSortProperty {
    /// Sort by email id.
    EmailId,
    /// Sort by thread id.
    ThreadId,
    /// Sort by the sendAt date.
    SentAt,
}

/// Sort comparator for `EmailSubmission/query`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapEmailSubmissionComparator {
    /// The property to sort by.
    pub property: JmapEmailSubmissionSortProperty,
    /// Ascending if `None` or `Some(true)`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_ascending: Option<bool>,
}

/// Options for [`jmap_email_submission_query`].
#[derive(Clone, Debug, Default)]
pub struct JmapEmailSubmissionQueryOptions {
    /// The filter conditions the submissions must match.
    pub filter: Option<JmapEmailSubmissionFilter>,
    /// The sort comparators applied to the results.
    pub sort: Option<Vec<JmapEmailSubmissionComparator>>,
    /// Zero-based index of the first result to return.
    pub position: Option<u64>,
    /// Maximum number of results to return.
    pub limit: Option<u64>,
}

/// Successful output of [`jmap_email_submission_query`].
#[derive(Clone, Debug)]
pub struct JmapEmailSubmissionQueryOutput {
    /// The fetched email submissions.
    pub submissions: Vec<JmapEmailSubmission>,
    /// The queried ids the chained get did not find.
    pub not_found: Vec<String>,
    /// The total number of matching objects, when the server computed it.
    pub total: Option<u64>,
    /// Zero-based index of the first returned id.
    pub position: u64,
    /// The state the query results were computed at.
    pub query_state: String,
}

/// Queries email submissions and fetches the ones found in the same request
/// (`EmailSubmission/query` then `EmailSubmission/get` on its `#ids`).
pub async fn jmap_email_submission_query<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapEmailSubmissionQueryOptions,
) -> Result<JmapEmailSubmissionQueryOutput, JmapEmailSubmissionQueryError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let query_args = SubmissionQueryArgs {
        account_id: &account_id,
        filter: opts.filter.as_ref(),
        sort: opts.sort.as_deref(),
        position: opts.position,
        limit: opts.limit,
        calculate_total: true,
    };

    let mut batch = JmapBatch::new();
    let query_id = batch.add(
        "EmailSubmission/query",
        serde_json::to_value(&query_args).map_err(JmapEmailSubmissionQueryError::SerializeArgs)?,
    );

    let get_args = SubmissionGetByRefArgs {
        account_id: &account_id,
        ids_ref: JmapResultReference {
            result_of: &query_id,
            name: "EmailSubmission/query",
            path: "/ids",
        },
    };

    batch.add(
        "EmailSubmission/get",
        serde_json::to_value(&get_args).map_err(JmapEmailSubmissionQueryError::SerializeArgs)?,
    );

    let request = batch.into_request(vec![
        JMAP_CORE_CAPABILITY.into(),
        JMAP_MAIL_CAPABILITY.into(),
        JMAP_SUBMISSION_CAPABILITY.into(),
    ]);

    let response = jmap_send(io, http_auth, &session.api_url, &request).await?;
    let mut responses = response.method_responses.into_iter();

    let query = responses
        .next()
        .ok_or(JmapEmailSubmissionQueryError::MissingQueryResponse)?;
    let query_args = jmap_method_args(query).map_err(JmapEmailSubmissionQueryError::QueryMethod)?;
    let query_response: SubmissionQueryResponse = serde_json::from_str(query_args.get())
        .map_err(JmapEmailSubmissionQueryError::ParseQueryResponse)?;

    let get = responses
        .next()
        .ok_or(JmapEmailSubmissionQueryError::MissingGetResponse)?;
    let get_args = jmap_method_args(get).map_err(JmapEmailSubmissionQueryError::GetMethod)?;
    let get_response: SubmissionGetResponse = serde_json::from_str(get_args.get())
        .map_err(JmapEmailSubmissionQueryError::ParseGetResponse)?;

    Ok(JmapEmailSubmissionQueryOutput {
        submissions: order_by_ids(get_response.list, &query_response.ids, |item| {
            item.id.as_deref()
        }),
        total: query_response.total,
        position: query_response.position,
        query_state: query_response.query_state,
        not_found: get_response.not_found,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubmissionQueryArgs<'a> {
    account_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    filter: Option<&'a JmapEmailSubmissionFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort: Option<&'a [JmapEmailSubmissionComparator]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u64>,
    calculate_total: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SubmissionGetByRefArgs<'a> {
    account_id: &'a str,
    #[serde(rename = "#ids")]
    ids_ref: JmapResultReference<'a>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmissionQueryResponse {
    #[serde(default)]
    ids: Vec<String>,
    query_state: String,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    position: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SubmissionGetResponse {
    list: Vec<JmapEmailSubmission>,
    #[serde(default)]
    not_found: Vec<String>,
}
