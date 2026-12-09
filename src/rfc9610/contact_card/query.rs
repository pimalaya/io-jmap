//! # ContactCard/query
//!
//! Batched JMAP `ContactCard/query` + `ContactCard/get` coroutine (RFC 9610
//! §3.1 and §3.3): single HTTP request, server-side `#ids` back-reference
//! resolves the get against the query results.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc9610::contact_card::query::JmapContactCardQueryOptions,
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
//! let opts = JmapContactCardQueryOptions::default();
//! let out = app
//!     .jmap_contact_card_query(&mut state, opts)
//!     .unwrap();
//!
//! println!("{} cards", out.cards.len());
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize, Serializer};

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
    rfc9610::{JMAP_CONTACTS_CAPABILITY, contact_card::JmapContactCard},
};

/// Failure causes during a batched JMAP `ContactCard/query` +
/// `ContactCard/get` flow.
#[derive(Debug)]
pub enum JmapContactCardQueryError {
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

impl fmt::Display for JmapContactCardQueryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP ContactCard/query failed"),
            Self::MissingQueryResponse => f.write_str("JMAP ContactCard/query failed: missing ContactCard/query response in method_responses"),
            Self::MissingGetResponse => f.write_str("JMAP ContactCard/query failed: missing ContactCard/get response in method_responses"),
            Self::Send(..) => f.write_str("JMAP ContactCard/query failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP ContactCard/query failed: serialize args"),
            Self::ParseQueryResponse(..) => f.write_str("JMAP ContactCard/query failed: parse ContactCard/query response"),
            Self::ParseGetResponse(..) => f.write_str("JMAP ContactCard/query failed: parse ContactCard/get response"),
            Self::QueryMethod(..) => f.write_str("JMAP ContactCard/query failed: ContactCard/query"),
            Self::GetMethod(..) => f.write_str("JMAP ContactCard/query failed: ContactCard/get"),
        }
    }
}

impl Error for JmapContactCardQueryError {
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

impl From<JmapSessionAccountError> for JmapContactCardQueryError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapContactCardQueryError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

/// Filter for `ContactCard/query` (RFC 9610 §3.3.1); all specified
/// conditions must apply.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapContactCardFilter {
    /// AddressBook id the card must be in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_address_book: Option<String>,
    /// Exact JSContact `uid` of the card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uid: Option<String>,
    /// Uid the card's `members` property must contain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_member: Option<String>,
    /// Exact JSContact `kind` of the card, e.g. `group`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The card's `created` date-time must be before this UTC date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_before: Option<String>,
    /// The card's `created` date-time must be the same or after this UTC
    /// date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_after: Option<String>,
    /// The card's `updated` date-time must be before this UTC date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_before: Option<String>,
    /// The card's `updated` date-time must be the same or after this UTC
    /// date.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_after: Option<String>,
    /// Free-text match against any text in the card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Match against any NameComponent or the full name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Match against NameComponents of kind `given`.
    #[serde(rename = "name/given", skip_serializing_if = "Option::is_none")]
    pub name_given: Option<String>,
    /// Match against NameComponents of kind `surname`.
    #[serde(rename = "name/surname", skip_serializing_if = "Option::is_none")]
    pub name_surname: Option<String>,
    /// Match against NameComponents of kind `surname2`.
    #[serde(rename = "name/surname2", skip_serializing_if = "Option::is_none")]
    pub name_surname2: Option<String>,
    /// Match against any Nickname name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nickname: Option<String>,
    /// Match against any Organization name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    /// Match against any EmailAddress address or label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    /// Match against any Phone number or label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phone: Option<String>,
    /// Match against any OnlineService service, uri, user or label.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online_service: Option<String>,
    /// Match against any AddressComponent or the full address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// Match against any Note note.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Sort property for `ContactCard/query` (RFC 9610 §3.3.2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JmapContactCardSortProperty {
    /// The `created` date on the ContactCard.
    Created,
    /// The `updated` date on the ContactCard.
    Updated,
    /// The first NameComponent of kind `given`.
    NameGiven,
    /// The first NameComponent of kind `surname`.
    NameSurname,
    /// The first NameComponent of kind `surname2`.
    NameSurname2,
}

impl fmt::Display for JmapContactCardSortProperty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Created => "created",
            Self::Updated => "updated",
            Self::NameGiven => "name/given",
            Self::NameSurname => "name/surname",
            Self::NameSurname2 => "name/surname2",
        })
    }
}

impl Serialize for JmapContactCardSortProperty {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// Sort comparator for `ContactCard/query` (RFC 8620 §5.5).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapContactCardSortComparator {
    /// The property to sort by.
    pub property: JmapContactCardSortProperty,
    /// Ascending if `None` or `Some(true)`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_ascending: Option<bool>,
}

/// Options for [`jmap_contact_card_query`].
#[derive(Clone, Debug, Default)]
pub struct JmapContactCardQueryOptions {
    /// Filter criteria; `None` matches all cards.
    pub filter: Option<JmapContactCardFilter>,
    /// Sort order; `None` uses the server default.
    pub sort: Option<Vec<JmapContactCardSortComparator>>,
    /// Zero-based offset into the result list.
    pub position: Option<u64>,
    /// Max number of cards to return.
    pub limit: Option<u64>,
    /// Card properties to fetch (JSContact property names plus `id` and
    /// `addressBookIds`); `None` returns all.
    pub properties: Option<Vec<String>>,
}

/// Successful output of [`jmap_contact_card_query`].
#[derive(Clone, Debug)]
pub struct JmapContactCardQueryOutput {
    /// The fetched contact cards.
    pub cards: Vec<JmapContactCard>,
    /// The queried ids the chained get did not find.
    pub not_found: Vec<String>,
    /// The total number of matching objects, when the server computed it.
    pub total: Option<u64>,
    /// Zero-based index of the first returned id.
    pub position: u64,
    /// The state the query results were computed at.
    pub query_state: String,
}

/// Queries contact cards and fetches the ones found in the same request
/// (`ContactCard/query` then `ContactCard/get` on its `#ids`).
pub async fn jmap_contact_card_query<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapContactCardQueryOptions,
) -> Result<JmapContactCardQueryOutput, JmapContactCardQueryError> {
    let account_id = String::from(session.account_for(JMAP_CONTACTS_CAPABILITY)?);

    let query_args = ContactCardQueryArgs {
        account_id: &account_id,
        filter: opts.filter.as_ref(),
        sort: opts.sort.as_deref(),
        position: opts.position,
        limit: opts.limit,
        calculate_total: true,
    };

    let mut batch = JmapBatch::new();
    let query_id = batch.add(
        "ContactCard/query",
        serde_json::to_value(&query_args).map_err(JmapContactCardQueryError::SerializeArgs)?,
    );

    let get_args = ContactCardGetByRefArgs {
        account_id: &account_id,
        ids_ref: JmapResultReference {
            result_of: &query_id,
            name: "ContactCard/query",
            path: "/ids",
        },
        properties: opts.properties.as_deref(),
    };

    batch.add(
        "ContactCard/get",
        serde_json::to_value(&get_args).map_err(JmapContactCardQueryError::SerializeArgs)?,
    );

    let request = batch.into_request(vec![
        JMAP_CORE_CAPABILITY.into(),
        JMAP_CONTACTS_CAPABILITY.into(),
    ]);

    let response = jmap_send(io, http_auth, &session.api_url, &request).await?;
    let mut responses = response.method_responses.into_iter();

    let query = responses
        .next()
        .ok_or(JmapContactCardQueryError::MissingQueryResponse)?;
    let query_args = jmap_method_args(query).map_err(JmapContactCardQueryError::QueryMethod)?;
    let query_response: ContactCardQueryResponse = serde_json::from_str(query_args.get())
        .map_err(JmapContactCardQueryError::ParseQueryResponse)?;

    let get = responses
        .next()
        .ok_or(JmapContactCardQueryError::MissingGetResponse)?;
    let get_args = jmap_method_args(get).map_err(JmapContactCardQueryError::GetMethod)?;
    let get_response: ContactCardGetResponse = serde_json::from_str(get_args.get())
        .map_err(JmapContactCardQueryError::ParseGetResponse)?;

    let ids = &query_response.ids;
    let cards = order_by_ids(get_response.list, ids, |item| item.id.as_deref());

    Ok(JmapContactCardQueryOutput {
        cards,
        not_found: get_response.not_found,
        total: query_response.total,
        position: query_response.position,
        query_state: query_response.query_state,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ContactCardQueryArgs<'a> {
    account_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    filter: Option<&'a JmapContactCardFilter>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sort: Option<&'a [JmapContactCardSortComparator]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<u64>,
    calculate_total: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ContactCardGetByRefArgs<'a> {
    account_id: &'a str,
    #[serde(rename = "#ids")]
    ids_ref: JmapResultReference<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<&'a [String]>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ContactCardQueryResponse {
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
struct ContactCardGetResponse {
    list: Vec<JmapContactCard>,
    #[serde(default)]
    not_found: Vec<String>,
}
