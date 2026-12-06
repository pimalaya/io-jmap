//! JMAP `ContactCard/copy` coroutine (RFC 9610 §3.6): copies cards between
//! accounts per the standard `/copy` method (RFC 8620 §5.4).
//!
//! # Example
//!
//! ```rust,no_run
//! use std::collections::BTreeMap;
//!
//! use io_jmap::{
//!     client::{JmapClient, JmapClientStd},
//!     rfc9610::contact_card::copy::JmapContactCardCopyArgs,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//!
//! let copy = JmapContactCardCopyArgs {
//!     id: "k1".into(),
//!     address_book_ids: BTreeMap::from([("b1".into(), true)]),
//! };
//! let cards = BTreeMap::from([("c1".into(), copy)]);
//! let out = client.contact_card_copy("a0", cards).unwrap();
//!
//! println!("{} cards copied", out.created.len());
//! ```

use core::{error::Error, fmt};

use alloc::{boxed::Box, collections::BTreeMap, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        error::{JmapMethodError, write_described, write_properties},
        send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
        session::{JmapSession, JmapSessionAccountError},
        set::SetResponse,
    },
    rfc9610::{JMAP_CONTACTS_CAPABILITY, contact_card::JmapContactCard},
};

/// Arguments for copying a single card between accounts via
/// `ContactCard/copy` (RFC 9610 §3.6).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapContactCardCopyArgs {
    /// Source ContactCard id.
    pub id: String,
    /// `{ address-book-id -> true }` in the destination account.
    pub address_book_ids: BTreeMap<String, bool>,
}

/// Per-object error returned in `ContactCard/copy` responses (RFC 8620
/// §5.4).
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JmapContactCardCopyItemError {
    /// The server forbids duplicates and the card already exists in the
    /// destination account (RFC 8620 §5.4).
    AlreadyExists {
        /// The id of the existing card.
        #[serde(rename = "existingId")]
        existing_id: String,
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): target id not found.
    NotFound {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): one or more properties were
    /// invalid.
    InvalidProperties {
        /// Optional human-readable detail.
        description: Option<String>,
        /// The invalid property names.
        #[serde(default)]
        properties: Vec<String>,
    },
    /// A set error type this library does not model, kept as the server
    /// named it.
    #[serde(untagged)]
    Other {
        /// The error type, empty when the server named none.
        #[serde(rename = "type")]
        type_name: String,
        /// Optional human-readable detail.
        description: Option<String>,
    },
}

impl fmt::Display for JmapContactCardCopyItemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyExists {
                existing_id,
                description,
            } => {
                write!(f, "JMAP alreadyExists (existing id {existing_id})")?;
                if let Some(description) = description {
                    write!(f, ": {description}")?;
                }
                Ok(())
            }
            Self::NotFound { description } => write_described(f, "notFound", description),
            Self::InvalidProperties {
                description,
                properties,
            } => write_properties(f, description, properties),
            Self::Other {
                type_name,
                description,
            } => write_described(f, type_name, description),
        }
    }
}

/// Failure causes during a JMAP `ContactCard/copy` flow.
#[derive(Debug)]
pub enum JmapContactCardCopyError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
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

impl fmt::Display for JmapContactCardCopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP ContactCard/copy failed"),
            Self::MissingResponse => {
                f.write_str("JMAP ContactCard/copy failed: missing response in method_responses")
            }
            Self::Send(..) => f.write_str("JMAP ContactCard/copy failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP ContactCard/copy failed: serialize args"),
            Self::ParseResponse(..) => f.write_str("JMAP ContactCard/copy failed: parse response"),
            Self::Method(..) => f.write_str("JMAP ContactCard/copy failed"),
        }
    }
}

impl Error for JmapContactCardCopyError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Send(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::ParseResponse(err) => Some(err),
            Self::Method(err) => Some(err),
            _ => None,
        }
    }
}

impl From<JmapSessionAccountError> for JmapContactCardCopyError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapContactCardCopyError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapContactCardCopyError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

jmap_call_error!(JmapContactCardCopyError);

/// Successful output of [`jmap_contact_card_copy`].
#[derive(Clone, Debug)]
pub struct JmapContactCardCopyOutput {
    /// The new server state after the call.
    pub new_state: String,
    /// The created cards, keyed by client id.
    pub created: BTreeMap<String, JmapContactCard>,
    /// The failed copies, keyed by client id.
    pub not_created: BTreeMap<String, JmapContactCardCopyItemError>,
}

/// Copies the `cards` of the account `from_account_id` into the contacts
/// account of the session (`ContactCard/copy`).
pub async fn jmap_contact_card_copy<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    from_account_id: impl Into<String>,
    cards: BTreeMap<String, JmapContactCardCopyArgs>,
) -> Result<JmapContactCardCopyOutput, JmapContactCardCopyError> {
    let account_id = String::from(session.account_for(JMAP_CONTACTS_CAPABILITY)?);

    let args = ContactCardCopyArgs {
        from_account_id: from_account_id.into(),
        account_id,
        create: cards,
    };

    let using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_CONTACTS_CAPABILITY.into()];
    let request = jmap_request_one("ContactCard/copy", using, &args)
        .map_err(JmapContactCardCopyError::SerializeArgs)?;
    let args: Box<RawValue> = jmap_send_one(io, http_auth, &session.api_url, &request).await?;
    let response: SetResponse<JmapContactCard, JmapContactCardCopyItemError> =
        serde_json::from_str(args.get()).map_err(JmapContactCardCopyError::ParseResponse)?;

    Ok(JmapContactCardCopyOutput {
        new_state: response.new_state.unwrap_or_default(),
        created: response.created.unwrap_or_default(),
        not_created: response.not_created.unwrap_or_default(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ContactCardCopyArgs {
    from_account_id: String,
    account_id: String,
    create: BTreeMap<String, JmapContactCardCopyArgs>,
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec};

    use io_http::coroutine::Http;

    use crate::{rfc9610::contact_card::copy::*, script::*};

    const IO: Io<Http> = Io::new();

    #[test]
    fn refusal_without_new_state_returns_ok() {
        let session: JmapSession = serde_json::from_value(serde_json::json!({
            "username": "",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:contacts": "a1" },
            "capabilities": {},
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "",
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": "",
        }))
        .unwrap();
        let copy = JmapContactCardCopyArgs {
            id: "k1".to_string(),
            address_book_ids: BTreeMap::from([("b1".to_string(), true)]),
        };
        let cards = BTreeMap::from([("c1".to_string(), copy)]);
        let auth = SecretString::from("Bearer t");
        let coroutine = jmap_contact_card_copy(IO, &session, &auth, "a0", cards);

        let body = br#"{
            "methodResponses": [["ContactCard/copy", {
                "fromAccountId": "a0", "accountId": "a1",
                "notCreated": {"c1": {"type": "notFound"}}
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let out = script(coroutine, vec![ok(body)]).output.unwrap();

        assert_eq!(out.new_state, "");
        assert!(matches!(
            out.not_created["c1"],
            JmapContactCardCopyItemError::NotFound { .. }
        ));
    }

    #[test]
    fn already_exists_keeps_the_id_the_server_names() {
        let refused: JmapContactCardCopyItemError = serde_json::from_value(serde_json::json!({
            "type": "alreadyExists",
            "existingId": "K1",
            "description": "d",
        }))
        .unwrap();

        assert!(matches!(
            &refused,
            JmapContactCardCopyItemError::AlreadyExists { existing_id, .. } if existing_id == "K1"
        ));
        assert_eq!(
            refused.to_string(),
            "JMAP alreadyExists (existing id K1): d"
        );
    }

    #[test]
    fn an_unmodelled_error_keeps_its_type_and_description() {
        let refused: JmapContactCardCopyItemError =
            serde_json::from_value(serde_json::json!({ "type": "forbidden", "description": "d" }))
                .unwrap();

        assert!(matches!(
            &refused,
            JmapContactCardCopyItemError::Other { type_name, .. } if type_name == "forbidden"
        ));
        assert_eq!(refused.to_string(), "JMAP forbidden: d");
    }
}
