//! # Foo/set
//!
//! Generic JMAP `Foo/set` coroutine (RFC 8620 §5.3): [`jmap_set`] sends one
//! create, update and destroy call and decodes its typed response.
//!
//! # Example
//!
//! ```rust,no_run
//! use std::collections::BTreeMap;
//! use io_free::io::Io;
//! use io_http::coroutine::Http;
//! use io_jmap::rfc8620::set::{JmapSetOptions, jmap_set};
//! use secrecy::SecretString;
//! use serde::{Deserialize, Serialize};
//! use url::Url;
//!
//! #[derive(Serialize)]
//! struct MailboxCreate { name: String }
//! #[derive(Deserialize, Serialize)]
//! struct Mailbox { id: String }
//!
//! let auth = SecretString::from("Bearer xyz");
//! let api_url: Url = "https://api.example.com/jmap/".parse().unwrap();
//! let mut create = BTreeMap::new();
//! create.insert("c1".to_string(), MailboxCreate { name: "Inbox".into() });
//!
//! let coroutine = jmap_set::<_, Mailbox, _, Mailbox>(
//!     Io::<Http>::new(),
//!     "a1".into(),
//!     &auth,
//!     &api_url,
//!     "Mailbox/set",
//!     vec!["urn:ietf:params:jmap:mail".into()],
//!     JmapSetOptions { create: Some(create), ..Default::default() },
//! );
//! # let _ = coroutine;
//! ```

use core::{error::Error, fmt};

use alloc::{boxed::Box, collections::BTreeMap, string::String, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use url::Url;

use crate::rfc8620::{
    error::JmapMethodError,
    request::JmapRequest,
    send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
};

/// Failure causes during a JMAP `Foo/set` flow.
#[derive(Debug)]
pub enum JmapSetError {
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

impl fmt::Display for JmapSetError {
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

impl Error for JmapSetError {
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

impl From<JmapSendError> for JmapSetError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapSetError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

/// Options for [`jmap_set`].
#[derive(Clone, Debug)]
pub struct JmapSetOptions<C: Serialize, U: Serialize> {
    /// Optimistic concurrency token: matched against the server's current
    /// state; mismatch aborts the call with `stateMismatch`.
    pub if_in_state: Option<String>,
    /// Objects to create (client ID → partial object).
    pub create: Option<BTreeMap<String, C>>,
    /// Objects to update (id → patch).
    pub update: Option<BTreeMap<String, U>>,
    /// Object IDs to destroy.
    pub destroy: Option<Vec<String>>,
}

impl<C: Serialize, U: Serialize> Default for JmapSetOptions<C, U> {
    fn default() -> Self {
        Self {
            if_in_state: None,
            create: None,
            update: None,
            destroy: None,
        }
    }
}

jmap_call_error!(JmapSetError);

/// Successful output of [`jmap_set`].
#[derive(Clone, Debug)]
pub struct JmapSetOutput<T> {
    /// The new server state after the call; empty when the server named
    /// none, which Stalwart does when nothing changed.
    pub new_state: String,
    /// The created objects, keyed by client id.
    pub created: BTreeMap<String, T>,
    /// The updated objects, keyed by id; the value carries the changed
    /// properties when the server echoes them back.
    pub updated: BTreeMap<String, Option<T>>,
    /// Ids of the destroyed objects.
    pub destroyed: Vec<String>,
    /// The failed creates, keyed by client id.
    pub not_created: BTreeMap<String, serde_json::Value>,
    /// The failed updates, keyed by id.
    pub not_updated: BTreeMap<String, serde_json::Value>,
    /// The failed destroys, keyed by id.
    pub not_destroyed: BTreeMap<String, serde_json::Value>,
}

/// Sends a single-call `Foo/set` and decodes its response (RFC 8620 §5.3).
pub async fn jmap_set<V, T, C, U>(
    io: Io<V>,
    account_id: String,
    http_auth: &SecretString,
    api_url: &Url,
    method: impl Into<String>,
    capabilities: Vec<String>,
    opts: JmapSetOptions<C, U>,
) -> Result<JmapSetOutput<T>, JmapSetError>
where
    V: Yields<HttpSend>,
    T: DeserializeOwned,
    C: Serialize,
    U: Serialize,
{
    let args = SetArgs {
        account_id,
        if_in_state: opts.if_in_state,
        create: opts.create,
        update: opts.update,
        destroy: opts.destroy,
    };

    let request =
        jmap_request_one(method, capabilities, &args).map_err(JmapSetError::SerializeArgs)?;
    jmap_set_send(io, http_auth, api_url, &request).await
}

/// Sends a pre-built `request` and decodes its first method response as a
/// `Foo/set` one.
pub async fn jmap_set_send<V: Yields<HttpSend>, T: DeserializeOwned>(
    io: Io<V>,
    http_auth: &SecretString,
    api_url: &Url,
    request: &JmapRequest,
) -> Result<JmapSetOutput<T>, JmapSetError> {
    let args: Box<RawValue> = jmap_send_one(io, http_auth, api_url, request).await?;
    let response: SetResponse<T> =
        serde_json::from_str(args.get()).map_err(JmapSetError::ParseResponse)?;

    Ok(JmapSetOutput {
        new_state: response.new_state.unwrap_or_default(),
        created: response.created.unwrap_or_default(),
        updated: response.updated.unwrap_or_default(),
        destroyed: response.destroyed.unwrap_or_default(),
        not_created: response.not_created.unwrap_or_default(),
        not_updated: response.not_updated.unwrap_or_default(),
        not_destroyed: response.not_destroyed.unwrap_or_default(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SetArgs<C: Serialize, U: Serialize> {
    account_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    if_in_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    create: Option<BTreeMap<String, C>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    update: Option<BTreeMap<String, U>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    destroy: Option<Vec<String>>,
}

/// The response to a `Foo/set` (RFC 8620 §5.3), or to a method answering
/// like one, its per-object errors read as `E`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SetResponse<T, E = serde_json::Value> {
    /// RFC 8620 §5.3 requires it, but a call that changed nothing
    /// may leave it out or answer `null`.
    pub(crate) new_state: Option<String>,
    pub(crate) created: Option<BTreeMap<String, T>>,
    pub(crate) updated: Option<BTreeMap<String, Option<T>>>,
    pub(crate) destroyed: Option<Vec<String>>,
    pub(crate) not_created: Option<BTreeMap<String, E>>,
    pub(crate) not_updated: Option<BTreeMap<String, E>>,
    pub(crate) not_destroyed: Option<BTreeMap<String, E>>,
}

/// One key as a JSON pointer segment (RFC 6901 §4).
pub(crate) fn pointer(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

#[cfg(test)]
mod tests {
    use serde_json::{from_value, json};

    use crate::{
        calendars::{calendar::JmapCalendar, calendar_event::JmapCalendarEvent},
        rfc8621::{email::JmapEmail, mailbox::JmapMailbox},
        rfc9610::{address_book::JmapAddressBook, contact_card::JmapContactCard},
    };

    #[test]
    fn every_set_type_reads_a_created_entry_holding_its_id_alone() {
        let entry = json!({ "id": "x" });

        from_value::<JmapMailbox>(entry.clone()).unwrap();
        from_value::<JmapEmail>(entry.clone()).unwrap();
        from_value::<JmapCalendar>(entry.clone()).unwrap();
        from_value::<JmapCalendarEvent>(entry.clone()).unwrap();
        from_value::<JmapAddressBook>(entry.clone()).unwrap();
        from_value::<JmapContactCard>(entry).unwrap();
    }
}
