//! # Mailbox/query
//!
//! Batched JMAP `Mailbox/query` + `Mailbox/get` coroutine (RFC 8621 §2.4–2.5):
//! single HTTP request, server-side `#ids` back-reference resolves the get
//! against the query results.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::mailbox::query::JmapMailboxQueryOptions,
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
//! let opts = JmapMailboxQueryOptions::default();
//! let out = app.jmap_mailbox_query(&mut state, opts).unwrap();
//!
//! println!("{} mailboxes", out.mailboxes.len());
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
        get::{JmapGetItem, JmapUnparsed, split_unparsed},
        query::order_by_ids,
        request::JmapBatch,
        request::JmapResultReference,
        send::*,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        mailbox::{JmapMailbox, JmapMailboxProperty, JmapMailboxRole},
    },
};

/// Failure causes during a batched JMAP `Mailbox/query` + `Mailbox/get` flow.
#[derive(Debug)]
pub enum JmapMailboxQueryError {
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

impl fmt::Display for JmapMailboxQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Mailbox/query failed"),
            Self::MissingQueryResponse => f.write_str(
                "JMAP Mailbox/query failed: missing Mailbox/query response in method_responses",
            ),
            Self::MissingGetResponse => f.write_str(
                "JMAP Mailbox/query failed: missing Mailbox/get response in method_responses",
            ),
            Self::Send(..) => f.write_str("JMAP Mailbox/query failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP Mailbox/query failed: serialize args"),
            Self::ParseQueryResponse(..) => {
                f.write_str("JMAP Mailbox/query failed: parse Mailbox/query response")
            }
            Self::ParseGetResponse(..) => {
                f.write_str("JMAP Mailbox/query failed: parse Mailbox/get response")
            }
            Self::QueryMethod(..) => f.write_str("JMAP Mailbox/query failed: Mailbox/query"),
            Self::GetMethod(..) => f.write_str("JMAP Mailbox/query failed: Mailbox/get"),
        }
    }
}

impl Error for JmapMailboxQueryError {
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

impl From<JmapSessionAccountError> for JmapMailboxQueryError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapMailboxQueryError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

/// Sort property for `Mailbox/query` (RFC 8621 §2.4).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum JmapMailboxSortProperty {
    /// Sort by mailbox name.
    Name,
    /// Sort by the sortOrder position hint.
    SortOrder,
    /// Sort by parent mailbox id.
    ParentId,
}

/// Sort comparator for `Mailbox/query` (RFC 8620 §5.5).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapMailboxSortComparator {
    /// The property to sort by.
    pub property: JmapMailboxSortProperty,
    /// Ascending if `None` or `Some(true)`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_ascending: Option<bool>,
}

/// Filter condition for `Mailbox/query` (RFC 8621 §2.4).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapMailboxFilter {
    /// Filter by parent mailbox ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// Filter by role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<JmapMailboxRole>,
    /// Filter by name (substring match).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Whether to include subscribed mailboxes only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_subscribed: Option<bool>,
    /// Whether to include mailboxes with a role only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_any_role: Option<bool>,
}

/// Options for [`jmap_mailbox_query`].
#[derive(Clone, Debug, Default)]
pub struct JmapMailboxQueryOptions {
    /// Filter criteria; `None` matches all mailboxes.
    pub filter: Option<JmapMailboxFilter>,
    /// Sort order; `None` uses the server default.
    pub sort: Option<Vec<JmapMailboxSortComparator>>,
    /// Zero-based offset into the result list.
    pub position: Option<u64>,
    /// Max number of mailboxes to return.
    pub limit: Option<u64>,
    /// Mailbox properties to fetch; `None` returns all.
    pub properties: Option<Vec<JmapMailboxProperty>>,
}

/// Successful output of [`jmap_mailbox_query`].
#[derive(Clone, Debug)]
pub struct JmapMailboxQueryOutput {
    /// The fetched mailboxes.
    pub mailboxes: Vec<JmapMailbox>,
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

/// Queries mailboxes and fetches the ones found in the same request
/// (`Mailbox/query` then `Mailbox/get` on its `#ids`).
pub async fn jmap_mailbox_query<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapMailboxQueryOptions,
) -> Result<JmapMailboxQueryOutput, JmapMailboxQueryError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let query_args = MailboxQueryArgs {
        account_id: &account_id,
        filter: opts.filter.as_ref(),
        sort: opts.sort.as_deref(),
        position: opts.position,
        limit: opts.limit,
        calculate_total: true,
    };

    let mut batch = JmapBatch::new();
    let query_id = batch.add(
        "Mailbox/query",
        serde_json::to_value(&query_args).map_err(JmapMailboxQueryError::SerializeArgs)?,
    );

    let get_args = MailboxGetByRefArgs {
        account_id: &account_id,
        ids_ref: JmapResultReference {
            result_of: &query_id,
            name: "Mailbox/query",
            path: "/ids",
        },
        properties: opts.properties.as_deref(),
    };

    batch.add(
        "Mailbox/get",
        serde_json::to_value(&get_args).map_err(JmapMailboxQueryError::SerializeArgs)?,
    );

    let request = batch.into_request(vec![
        JMAP_CORE_CAPABILITY.into(),
        JMAP_MAIL_CAPABILITY.into(),
    ]);

    let response = jmap_send(io, http_auth, &session.api_url, &request).await?;
    let mut responses = response.method_responses.into_iter();

    let query = responses
        .next()
        .ok_or(JmapMailboxQueryError::MissingQueryResponse)?;
    let query_args = jmap_method_args(query).map_err(JmapMailboxQueryError::QueryMethod)?;
    let query_response: MailboxQueryResponse = serde_json::from_str(query_args.get())
        .map_err(JmapMailboxQueryError::ParseQueryResponse)?;

    let get = responses
        .next()
        .ok_or(JmapMailboxQueryError::MissingGetResponse)?;
    let get_args = jmap_method_args(get).map_err(JmapMailboxQueryError::GetMethod)?;
    let get_response: MailboxGetResponse =
        serde_json::from_str(get_args.get()).map_err(JmapMailboxQueryError::ParseGetResponse)?;

    let (list, unparsed) = split_unparsed(get_response.list);
    let mailboxes = order_by_ids(list, &query_response.ids, |item| item.id.as_deref());

    Ok(JmapMailboxQueryOutput {
        mailboxes,
        unparsed,
        not_found: get_response.not_found,
        total: query_response.total,
        position: query_response.position,
        query_state: query_response.query_state,
    })
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MailboxQueryArgs<'a> {
    account_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    filter: Option<&'a JmapMailboxFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort: Option<&'a [JmapMailboxSortComparator]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u64>,
    calculate_total: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MailboxGetByRefArgs<'a> {
    account_id: &'a str,
    #[serde(rename = "#ids")]
    ids_ref: JmapResultReference<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<&'a [JmapMailboxProperty]>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MailboxQueryResponse {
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
struct MailboxGetResponse {
    list: Vec<JmapGetItem<JmapMailbox>>,
    #[serde(default)]
    not_found: Vec<String>,
}
