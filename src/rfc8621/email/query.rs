//! # Email/query
//!
//! Batched JMAP `Email/query` + `Email/get` coroutine (RFC 8621 §4): a single
//! HTTP request that runs `Email/query` to find matching ids and `Email/get`
//! (via a Result Reference) to fetch their properties.
//!
//! Equivalent to IMAP's `SELECT` + `SEARCH` + `FETCH` but in one round trip;
//! the result reference (`#ids`) keeps the two method calls linked server-side.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::email::query::JmapEmailQueryOptions,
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
//! let opts = JmapEmailQueryOptions {
//!     position: Some(0),
//!     limit: Some(20),
//!     ..Default::default()
//! };
//! let out = app.jmap_email_query(&mut state, opts).unwrap();
//!
//! println!("{} emails", out.emails.len());
//! ```

use core::{error::Error, fmt, ops::Not};

use alloc::{string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        error::JmapMethodError,
        filter::JmapFilter,
        get::{JmapGetItem, JmapUnparsed, split_unparsed},
        query::order_by_ids,
        request::JmapBatch,
        request::JmapResultReference,
        send::*,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email::{JmapEmail, JmapEmailProperty},
    },
};

/// Failure causes during a batched JMAP `Email/query` + `Email/get` flow.
#[derive(Debug)]
pub enum JmapEmailQueryError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The response carried no query response.
    MissingQueryResponse,
    /// The response carried no get response.
    MissingGetResponse,
    /// The inner send coroutine failed.
    Send(JmapSendError),
    /// The query response could not be parsed.
    ParseQueryResponse(serde_json::Error),
    /// The get response could not be parsed.
    ParseGetResponse(serde_json::Error),
    /// The server returned a method-level error for the query call.
    QueryMethod(JmapMethodError),
    /// The server returned a method-level error for the get call.
    GetMethod(JmapMethodError),
}

impl fmt::Display for JmapEmailQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Email/query failed"),
            Self::MissingQueryResponse => f.write_str(
                "JMAP Email/query failed: missing Email/query response in method_responses",
            ),
            Self::MissingGetResponse => f.write_str(
                "JMAP Email/query failed: missing Email/get response in method_responses",
            ),
            Self::Send(..) => f.write_str("JMAP Email/query failed"),
            Self::ParseQueryResponse(..) => {
                f.write_str("JMAP Email/query failed: parse Email/query response")
            }
            Self::ParseGetResponse(..) => {
                f.write_str("JMAP Email/query failed: parse Email/get response")
            }
            Self::QueryMethod(..) => f.write_str("JMAP Email/query failed: Email/query"),
            Self::GetMethod(..) => f.write_str("JMAP Email/query failed: Email/get"),
        }
    }
}

impl Error for JmapEmailQueryError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Send(err) => Some(err),
            Self::ParseQueryResponse(err) => Some(err),
            Self::ParseGetResponse(err) => Some(err),
            Self::QueryMethod(err) => Some(err),
            Self::GetMethod(err) => Some(err),
            _ => None,
        }
    }
}

impl From<JmapSessionAccountError> for JmapEmailQueryError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapEmailQueryError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

/// Sort property for `Email/query` (RFC 8621 §4.4).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum JmapEmailSortProperty {
    /// Sort by receive time.
    ReceivedAt,
    /// Sort by the `Date` header.
    SentAt,
    /// Sort by message size.
    Size,
    /// Sort by the first `From` address.
    From,
    /// Sort by the first `To` address.
    To,
    /// Sort by the base subject.
    Subject,
    /// Sort by attachment presence.
    HasAttachment,
    /// Sort by keyword presence on the email (requires `keyword` field).
    Keyword,
    /// Sort by whether all emails in the thread have a keyword
    /// (requires `keyword` field).
    AllInThreadHaveKeyword,
    /// Sort by whether some emails in the thread have a keyword
    /// (requires `keyword` field).
    SomeInThreadHaveKeyword,
}

/// Filter condition for `Email/query` (RFC 8621 §4.4).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapEmailFilter {
    /// Only messages in this mailbox ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_mailbox: Option<String>,
    /// Exclude messages in any of these mailbox IDs.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_mailbox_other_than: Option<Vec<String>>,
    /// RFC 3339 upper bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    /// RFC 3339 lower bound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
    /// Only messages of at least this size, in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_size: Option<u64>,
    /// Only messages strictly below this size, in bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_size: Option<u64>,
    /// Only threads where every email carries this keyword.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub all_in_thread_have_keyword: Option<String>,
    /// Only threads where at least one email carries this keyword.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub some_in_thread_have_keyword: Option<String>,
    /// Only threads where no email carries this keyword.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub none_in_thread_have_keyword: Option<String>,
    /// Only messages carrying this keyword.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_keyword: Option<String>,
    /// Only messages not carrying this keyword.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub not_keyword: Option<String>,
    /// Only messages with (or without) attachments.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_attachment: Option<bool>,
    /// Full-text search query.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Text search over the `From` header.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// Text search over the `To` header.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Text search over the `Cc` header.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cc: Option<String>,
    /// Text search over the `Bcc` header.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bcc: Option<String>,
    /// Text search over the `Subject` header.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Text search over the message body.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

/// Comparator for `Email/query` sorting (RFC 8621 §4.4).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapEmailComparator {
    /// The property to sort by.
    pub property: JmapEmailSortProperty,
    /// Ascending if `None` or `Some(true)`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_ascending: Option<bool>,
    /// String comparison collation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collation: Option<String>,
    /// Required when `property` is `Keyword`, `AllInThreadHaveKeyword`, or
    /// `SomeInThreadHaveKeyword`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyword: Option<String>,
}

impl JmapEmailComparator {
    /// Sort by `receivedAt` descending (newest first).
    pub fn received_at_desc() -> Self {
        Self {
            property: JmapEmailSortProperty::ReceivedAt,
            is_ascending: Some(false),
            collation: None,
            keyword: None,
        }
    }

    /// Sort by `sentAt` descending (newest `Date` header first).
    pub fn sent_at_desc() -> Self {
        Self {
            property: JmapEmailSortProperty::SentAt,
            is_ascending: Some(false),
            collation: None,
            keyword: None,
        }
    }
}

/// Options for [`jmap_email_query`].
#[derive(Clone, Debug)]
pub struct JmapEmailQueryOptions {
    /// Filter criteria; `None` matches all emails.
    pub filter: Option<JmapFilter<JmapEmailFilter>>,
    /// Sort order; `None` uses the server default.
    pub sort: Option<Vec<JmapEmailComparator>>,
    /// Zero-based offset into the result list.
    pub position: Option<u64>,
    /// Id of the email to anchor the result window on, replacing
    /// `position` (RFC 8620 §5.5).
    pub anchor: Option<String>,
    /// Offset of the result window relative to the anchor; ignored
    /// without one.
    pub anchor_offset: Option<i64>,
    /// Max number of emails to return.
    pub limit: Option<u64>,
    /// Ask the server to compute `total`. On by default, unlike
    /// [`JmapQueryOptions`](crate::rfc8620::query::JmapQueryOptions), for
    /// it used to be always sent.
    pub calculate_total: bool,
    /// Return only the first matching email of each thread (RFC 8621
    /// §4.4). Off by default.
    pub collapse_threads: bool,
    /// Email properties to fetch; `None` returns all.
    pub properties: Option<Vec<JmapEmailProperty>>,
}

impl Default for JmapEmailQueryOptions {
    fn default() -> Self {
        Self {
            filter: None,
            sort: None,
            position: None,
            anchor: None,
            anchor_offset: None,
            limit: None,
            calculate_total: true,
            collapse_threads: false,
            properties: None,
        }
    }
}

/// Successful output of [`jmap_email_query`].
#[derive(Clone, Debug)]
pub struct JmapEmailQueryOutput {
    /// The fetched emails.
    pub emails: Vec<JmapEmail>,
    /// The returned objects that did not deserialize.
    pub unparsed: Vec<JmapUnparsed>,
    /// The queried ids the chained get did not find.
    pub not_found: Vec<String>,
    /// The total number of matching objects, when the server computed it.
    pub total: Option<u64>,
    /// Zero-based index of the first returned id.
    pub position: u64,
    /// The state the query results were computed at.
    pub query_state: String,
}

/// Queries emails and fetches the ones found in the same request
/// (`Email/query` then `Email/get` on its `#ids`).
pub async fn jmap_email_query<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapEmailQueryOptions,
) -> Result<JmapEmailQueryOutput, JmapEmailQueryError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let query_args = EmailQueryArgs {
        account_id: &account_id,
        filter: opts.filter.as_ref(),
        sort: opts.sort.as_deref(),
        position: opts.position,
        anchor: opts.anchor.as_deref(),
        anchor_offset: opts.anchor_offset,
        limit: opts.limit,
        calculate_total: opts.calculate_total,
        collapse_threads: opts.collapse_threads,
    };

    let mut batch = JmapBatch::new();
    let query_id = batch.add(
        "Email/query",
        serde_json::to_value(&query_args).map_err(JmapEmailQueryError::ParseQueryResponse)?,
    );

    let get_args = EmailGetByRefArgs {
        account_id: &account_id,
        ids_ref: JmapResultReference {
            result_of: &query_id,
            name: "Email/query",
            path: "/ids",
        },
        properties: opts.properties.as_deref(),
    };

    batch.add(
        "Email/get",
        serde_json::to_value(&get_args).map_err(JmapEmailQueryError::ParseQueryResponse)?,
    );

    let request = batch.into_request(vec![
        JMAP_CORE_CAPABILITY.into(),
        JMAP_MAIL_CAPABILITY.into(),
    ]);

    let response = jmap_send(io, http_auth, &session.api_url, &request).await?;
    let mut responses = response.method_responses.into_iter();

    let query = responses
        .next()
        .ok_or(JmapEmailQueryError::MissingQueryResponse)?;
    let query_args = jmap_method_args(query).map_err(JmapEmailQueryError::QueryMethod)?;
    let query_response: EmailQueryResponse =
        serde_json::from_str(query_args.get()).map_err(JmapEmailQueryError::ParseQueryResponse)?;

    let get = responses
        .next()
        .ok_or(JmapEmailQueryError::MissingGetResponse)?;
    let get_args = jmap_method_args(get).map_err(JmapEmailQueryError::GetMethod)?;
    let get_response: EmailGetResponse =
        serde_json::from_str(get_args.get()).map_err(JmapEmailQueryError::ParseGetResponse)?;

    let (list, unparsed) = split_unparsed(get_response.list);
    let emails = order_by_ids(list, &query_response.ids, |item| item.id.as_deref());

    Ok(JmapEmailQueryOutput {
        emails,
        unparsed,
        not_found: get_response.not_found,
        total: query_response.total,
        position: query_response.position,
        query_state: query_response.query_state,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmailQueryArgs<'a> {
    account_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    filter: Option<&'a JmapFilter<JmapEmailFilter>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort: Option<&'a [JmapEmailComparator]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    anchor_offset: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u64>,
    calculate_total: bool,
    #[serde(skip_serializing_if = "Not::not")]
    collapse_threads: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmailGetByRefArgs<'a> {
    account_id: &'a str,
    #[serde(rename = "#ids")]
    ids_ref: JmapResultReference<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<&'a [JmapEmailProperty]>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmailQueryResponse {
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
struct EmailGetResponse {
    list: Vec<JmapGetItem<JmapEmail>>,
    #[serde(default)]
    not_found: Vec<String>,
}
