//! # AddressBook/set
//!
//! JMAP `AddressBook/set` coroutine (RFC 9610 §2.3): [`jmap_address_book_set`]
//! sends [`JmapAddressBookSetArgs`] (create/update/destroy plus the
//! `onDestroyRemoveContents` and `onSuccessSetIsDefault` extra arguments)
//! through the generic [`jmap_set_send`] and decodes per-object
//! [`JmapAddressBookSetItemError`] payloads.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc9610::address_book::set::JmapAddressBookSetArgs,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! # use io_net_std::view::NetView;
//! # use io_free::app;
//! # app! {
//! #     net: io_net_std;
//! #     env: io_env_std;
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
//! let out = app
//!     .jmap_address_book_set(&mut state, JmapAddressBookSetArgs::default())
//!     .unwrap();
//!
//! println!("new state {}", out.new_state);
//! ```

use core::{error::Error, fmt};

use alloc::{collections::BTreeMap, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        error::{jmap_set_item_error, write_described, write_properties},
        send::jmap_request_one,
        session::{JmapSession, JmapSessionAccountError},
        set::*,
    },
    rfc9610::{
        JMAP_CONTACTS_CAPABILITY,
        address_book::{JmapAddressBook, JmapAddressBookRights},
    },
};

/// Failure causes during a JMAP `AddressBook/set` flow.
#[derive(Debug)]
pub enum JmapAddressBookSetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The method arguments could not be serialized.
    SerializeArgs(serde_json::Error),
    /// The inner generic set coroutine failed.
    Set(JmapSetError),
}

impl fmt::Display for JmapAddressBookSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP AddressBook/set failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP AddressBook/set failed: serialize args"),
            Self::Set(..) => f.write_str("JMAP AddressBook/set failed"),
        }
    }
}

impl Error for JmapAddressBookSetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::Set(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapAddressBookSetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSetError> for JmapAddressBookSetError {
    fn from(err: JmapSetError) -> Self {
        Self::Set(err)
    }
}

/// Per-object error returned in `AddressBook/set` responses (RFC 9610 §2.3).
///
/// Covers the standard RFC 8620 §5.3 set errors plus the AddressBook-specific
/// error defined in RFC 9610 §2.3.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JmapAddressBookSetItemError {
    /// The AddressBook still has ContactCards and `onDestroyRemoveContents`
    /// was false (RFC 9610 §2.3).
    AddressBookHasContents {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): the change is not allowed, e.g.
    /// a `shareWith` or `isSubscribed` change rejected by the server.
    Forbidden {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): target id not found.
    NotFound {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): patch could not be applied.
    InvalidPatch {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): would destroy an object already
    /// queued for destruction in the same request.
    WillDestroy {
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

impl fmt::Display for JmapAddressBookSetItemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AddressBookHasContents { description } => {
                write_described(f, "addressBookHasContents", description)
            }
            Self::Forbidden { description } => write_described(f, "forbidden", description),
            Self::NotFound { description } => write_described(f, "notFound", description),
            Self::InvalidPatch { description } => write_described(f, "invalidPatch", description),
            Self::WillDestroy { description } => write_described(f, "willDestroy", description),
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

jmap_set_item_error!(JmapAddressBookSetItemError {
    AddressBookHasContents => "addressBookHasContents",
    Forbidden => "forbidden",
    NotFound => "notFound",
    InvalidPatch => "invalidPatch",
    WillDestroy => "willDestroy",
    InvalidProperties => "invalidProperties",
});

/// Client-settable subset of [`JmapAddressBook`] for `AddressBook/set`
/// create requests (RFC 9610 §2). Server-assigned fields are excluded.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapAddressBookCreate {
    /// The user-visible address book name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional long-form description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Position hint for display ordering (lower first).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<u32>,
    /// Whether the user is subscribed to the address book.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_subscribed: Option<bool>,
    /// Principal id to rights map (RFC 9670).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_with: Option<BTreeMap<String, JmapAddressBookRights>>,
}

/// Patch object for `AddressBook/set` update requests (RFC 8620 §5.3).
///
/// A `None` field is left unchanged; on a nullable property `Some(None)`
/// clears it (`null`).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapAddressBookUpdate {
    /// The user-visible address book name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional long-form description; `Some(None)` clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<Option<String>>,
    /// Position hint for display ordering (lower first).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<u32>,
    /// Whether the user is subscribed to the address book.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_subscribed: Option<bool>,
    /// Principal id to rights map (RFC 9670); `Some(None)` unshares it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub share_with: Option<Option<BTreeMap<String, JmapAddressBookRights>>>,
}

/// Arguments for an `AddressBook/set` request.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapAddressBookSetArgs {
    /// Objects to create (client ID → partial AddressBook object).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create: Option<BTreeMap<String, JmapAddressBookCreate>>,
    /// Objects to update (AddressBook ID → patch object).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<BTreeMap<String, JmapAddressBookUpdate>>,
    /// IDs of objects to destroy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destroy: Option<Vec<String>>,
    /// Whether to remove contained ContactCards when destroying an
    /// AddressBook; a card left in no AddressBook is destroyed
    /// (RFC 9610 §2.3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_destroy_remove_contents: Option<bool>,
    /// AddressBook ID (or `#`-prefixed creation ID) to make the default
    /// when all changes succeed (RFC 9610 §2.3).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_success_set_is_default: Option<String>,
}

/// Successful output of [`jmap_address_book_set`].
#[derive(Clone, Debug)]
pub struct JmapAddressBookSetOutput {
    /// The new server state after the call.
    pub new_state: String,
    /// The created address books, keyed by client id.
    pub created: BTreeMap<String, JmapAddressBook>,
    /// The updated address books, keyed by id.
    pub updated: BTreeMap<String, Option<JmapAddressBook>>,
    /// Ids of the destroyed objects.
    pub destroyed: Vec<String>,
    /// The failed creates, keyed by client id.
    pub not_created: BTreeMap<String, JmapAddressBookSetItemError>,
    /// The failed updates, keyed by id.
    pub not_updated: BTreeMap<String, JmapAddressBookSetItemError>,
    /// The failed destroys, keyed by id.
    pub not_destroyed: BTreeMap<String, JmapAddressBookSetItemError>,
}

/// Creates, updates and destroys address books (`AddressBook/set`).
pub async fn jmap_address_book_set<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    args: JmapAddressBookSetArgs,
) -> Result<JmapAddressBookSetOutput, JmapAddressBookSetError> {
    let account_id = String::from(session.account_for(JMAP_CONTACTS_CAPABILITY)?);
    let using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_CONTACTS_CAPABILITY.into()];
    let args = AddressBookSetRequest { account_id, args };
    let request = jmap_request_one("AddressBook/set", using, &args)
        .map_err(JmapAddressBookSetError::SerializeArgs)?;

    let JmapSetOutput {
        new_state,
        created,
        updated,
        destroyed,
        not_created,
        not_updated,
        not_destroyed,
    } = jmap_set_send(io, http_auth, &session.api_url, &request).await?;

    let parse = |map: BTreeMap<String, serde_json::Value>| {
        map.into_iter()
            .map(|(k, v)| {
                let e = serde_json::from_value(v).unwrap_or(JmapAddressBookSetItemError::Other {
                    type_name: String::new(),
                    description: None,
                });
                (k, e)
            })
            .collect()
    };

    Ok(JmapAddressBookSetOutput {
        new_state,
        created,
        updated,
        destroyed,
        not_created: parse(not_created),
        not_updated: parse(not_updated),
        not_destroyed: parse(not_destroyed),
    })
}

#[derive(Serialize)]
struct AddressBookSetRequest {
    #[serde(rename = "accountId")]
    account_id: String,
    #[serde(flatten)]
    args: JmapAddressBookSetArgs,
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use crate::rfc9610::address_book::set::{JmapAddressBookSetItemError, JmapAddressBookUpdate};
    use serde_json::{from_value, json};

    #[test]
    fn update_clears_a_nullable_property() {
        let patch = JmapAddressBookUpdate {
            description: Some(None),
            share_with: Some(None),
            ..Default::default()
        };

        assert_eq!(
            serde_json::to_value(patch).unwrap(),
            json!({ "description": null, "shareWith": null })
        );
    }

    #[test]
    fn a_refusal_reads_as_its_type_and_description() {
        let refused: JmapAddressBookSetItemError = from_value(json!({
            "type": "addressBookHasContents",
            "description": "d",
        }))
        .unwrap();

        assert!(matches!(
            refused,
            JmapAddressBookSetItemError::AddressBookHasContents { .. }
        ));
        assert_eq!(refused.to_string(), "JMAP addressBookHasContents: d");
    }

    #[test]
    fn an_unmodelled_error_keeps_its_type_and_description() {
        let refused: JmapAddressBookSetItemError =
            from_value(json!({ "type": "overQuota", "description": "d" })).unwrap();

        assert!(matches!(
            &refused,
            JmapAddressBookSetItemError::Other { type_name, .. } if type_name == "overQuota"
        ));
        assert_eq!(refused.to_string(), "JMAP overQuota: d");
    }
}
