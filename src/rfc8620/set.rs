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
    use alloc::{string::ToString, vec};

    use io_http::coroutine::{Http, HttpOutput};

    use crate::{rfc8620::set::*, script::*};

    const IO: Io<Http> = Io::new();

    #[derive(Debug, Deserialize, Serialize, PartialEq)]
    struct Probe {
        id: String,
    }

    #[derive(Serialize)]
    struct Create {
        name: String,
    }

    fn run(reply: HttpOutput<'static>) -> Result<JmapSetOutput<Probe>, JmapSetError> {
        let auth = SecretString::from("Bearer test");
        let url = "https://api.example.com/jmap/".parse().unwrap();
        let mut create = BTreeMap::new();
        let name = "Inbox".into();
        create.insert("c1".to_string(), Create { name });

        let set = jmap_set::<_, Probe, _, Probe>(
            IO,
            "a1".to_string(),
            &auth,
            &url,
            "Mailbox/set",
            vec!["urn:ietf:params:jmap:mail".to_string()],
            JmapSetOptions {
                create: Some(create),
                ..Default::default()
            },
        );

        script(set, vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let body = br#"{
            "methodResponses": [["Mailbox/set", {"newState":"s2","created":{"c1":{"id":"m1"}}}, "c0"]],
            "sessionState": "s2"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.new_state, "s2");
        assert_eq!(out.created["c1"], Probe { id: "m1".into() });
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"stateMismatch"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapSetError::Method(JmapMethodError::StateMismatch { .. })
        ));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s1"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapSetError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["Mailbox/set", {"newState":42}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapSetError::ParseResponse(_)));
    }

    /// What Stalwart answers a call that changed nothing.
    #[test]
    fn a_refusal_naming_no_new_state_still_reads() {
        let body = br#"{
            "methodResponses": [["Mailbox/set", {"accountId":"a1","notCreated":{"c1":{"type":"invalidProperties"}}}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.new_state, "");
        assert!(out.not_created.contains_key("c1"));
    }

    #[test]
    fn not_created_passthrough_succeeds() {
        let body = br#"{
            "methodResponses": [["Mailbox/set", {"newState":"s2","notCreated":{"c1":{"type":"invalidArguments"}}}, "c0"]],
            "sessionState": "s2"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert!(out.not_created.contains_key("c1"));
    }

    #[test]
    fn every_set_type_reads_a_created_entry_holding_its_id_alone() {
        let entry = serde_json::json!({ "id": "x" });

        serde_json::from_value::<crate::rfc8621::mailbox::JmapMailbox>(entry.clone()).unwrap();
        serde_json::from_value::<crate::rfc8621::email::JmapEmail>(entry.clone()).unwrap();
        serde_json::from_value::<crate::calendars::calendar::JmapCalendar>(entry.clone()).unwrap();
        serde_json::from_value::<crate::calendars::calendar_event::JmapCalendarEvent>(
            entry.clone(),
        )
        .unwrap();
        serde_json::from_value::<crate::rfc9610::address_book::JmapAddressBook>(entry.clone())
            .unwrap();
        serde_json::from_value::<crate::rfc9610::contact_card::JmapContactCard>(entry).unwrap();
    }
}
