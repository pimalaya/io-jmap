//! # Mailbox/set
//!
//! JMAP `Mailbox/set` coroutine (RFC 8621 §2.6): [`jmap_mailbox_set`] sends
//! [`JmapMailboxSetArgs`] (create/update/destroy) through the generic
//! [`jmap_set_send`] and decodes per-object [`JmapMailboxSetItemError`]
//! payloads.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::mailbox::set::JmapMailboxSetArgs,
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
//! let args = JmapMailboxSetArgs::default();
//! let out = app.jmap_mailbox_set(&mut state, args).unwrap();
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
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        mailbox::{JmapMailbox, JmapMailboxRole},
    },
};

/// Failure causes during a JMAP `Mailbox/set` flow.
#[derive(Debug)]
pub enum JmapMailboxSetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The method arguments could not be serialized.
    SerializeArgs(serde_json::Error),
    /// The inner generic set coroutine failed.
    Set(JmapSetError),
}

impl fmt::Display for JmapMailboxSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Mailbox/set failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP Mailbox/set failed: serialize args"),
            Self::Set(..) => f.write_str("JMAP Mailbox/set failed"),
        }
    }
}

impl Error for JmapMailboxSetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::Set(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapMailboxSetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSetError> for JmapMailboxSetError {
    fn from(err: JmapSetError) -> Self {
        Self::Set(err)
    }
}

/// Per-object error returned in `Mailbox/set` responses (RFC 8621 §2.6).
///
/// Covers the standard RFC 8620 §5.3 set errors plus the mailbox-specific
/// errors defined in RFC 8621 §2.6.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JmapMailboxSetItemError {
    /// The mailbox cannot be destroyed because it has child mailboxes.
    MailboxHasChild {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// The mailbox cannot be destroyed because it contains email.
    MailboxHasEmail {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// The referenced object does not exist.
    NotFound {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// The update patch is invalid.
    InvalidPatch {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// The object will be destroyed by this request, so it cannot be updated.
    WillDestroy {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// One or more object properties are invalid.
    InvalidProperties {
        /// Optional human-readable detail.
        description: Option<String>,
        /// The invalid property names.
        #[serde(default)]
        properties: Vec<String>,
    },
    /// The type is a singleton, objects cannot be created or destroyed.
    Singleton {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): the action is not permitted.
    Forbidden {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): the action would exceed a quota.
    OverQuota {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): the object would exceed a size
    /// limit.
    TooLarge {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): too many objects of this type
    /// were created lately.
    RateLimit {
        /// Optional human-readable detail.
        description: Option<String>,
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

jmap_set_item_error!(JmapMailboxSetItemError {
    MailboxHasChild => "mailboxHasChild",
    MailboxHasEmail => "mailboxHasEmail",
    NotFound => "notFound",
    InvalidPatch => "invalidPatch",
    WillDestroy => "willDestroy",
    InvalidProperties => "invalidProperties",
    Singleton => "singleton",
    Forbidden => "forbidden",
    OverQuota => "overQuota",
    TooLarge => "tooLarge",
    RateLimit => "rateLimit",
});

impl fmt::Display for JmapMailboxSetItemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MailboxHasChild { description } => {
                write_described(f, "mailboxHasChild", description)
            }
            Self::MailboxHasEmail { description } => {
                write_described(f, "mailboxHasEmail", description)
            }
            Self::NotFound { description } => write_described(f, "notFound", description),
            Self::InvalidPatch { description } => write_described(f, "invalidPatch", description),
            Self::WillDestroy { description } => write_described(f, "willDestroy", description),
            Self::InvalidProperties {
                description,
                properties,
            } => write_properties(f, description, properties),
            Self::Singleton { description } => write_described(f, "singleton", description),
            Self::Forbidden { description } => write_described(f, "forbidden", description),
            Self::OverQuota { description } => write_described(f, "overQuota", description),
            Self::TooLarge { description } => write_described(f, "tooLarge", description),
            Self::RateLimit { description } => write_described(f, "rateLimit", description),
            Self::Other {
                type_name,
                description,
            } => write_described(f, type_name, description),
        }
    }
}

/// Client-settable subset of [`JmapMailbox`] for `Mailbox/set` create requests
/// (RFC 8621 §2.1). Server-assigned fields are excluded.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapMailboxCreate {
    /// The user-visible mailbox name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The parent mailbox id; `None` for a top-level mailbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    /// The special-use role of the mailbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<JmapMailboxRole>,
    /// Position hint for display ordering (lower first).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<u32>,
    /// Whether the user is subscribed to the mailbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_subscribed: Option<bool>,
}

/// Patch object for `Mailbox/set` update requests (RFC 8620 §5.3).
///
/// A `None` field is left unchanged; on a nullable property `Some(None)`
/// clears it (`null`).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapMailboxUpdate {
    /// The user-visible mailbox name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The parent mailbox id; `Some(None)` moves it to the top level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<Option<String>>,
    /// The special-use role of the mailbox; `Some(None)` clears it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<Option<JmapMailboxRole>>,
    /// Position hint for display ordering (lower first).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_order: Option<u32>,
    /// Whether the user is subscribed to the mailbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_subscribed: Option<bool>,
}

/// Arguments for a `Mailbox/set` request.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapMailboxSetArgs {
    /// Objects to create (client ID → partial mailbox object).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create: Option<BTreeMap<String, JmapMailboxCreate>>,
    /// Objects to update (mailbox ID → patch object).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<BTreeMap<String, JmapMailboxUpdate>>,
    /// IDs of objects to destroy.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destroy: Option<Vec<String>>,
    /// Whether to destroy contained emails when destroying a mailbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_destroy_remove_emails: Option<bool>,
}

/// Successful output of [`jmap_mailbox_set`].
#[derive(Clone, Debug)]
pub struct JmapMailboxSetOutput {
    /// The new server state after the call.
    pub new_state: String,
    /// The created mailboxes, keyed by client id.
    pub created: BTreeMap<String, JmapMailbox>,
    /// The updated mailboxes, keyed by id.
    pub updated: BTreeMap<String, Option<JmapMailbox>>,
    /// Ids of the destroyed objects.
    pub destroyed: Vec<String>,
    /// The failed creates, keyed by client id.
    pub not_created: BTreeMap<String, JmapMailboxSetItemError>,
    /// The failed updates, keyed by id.
    pub not_updated: BTreeMap<String, JmapMailboxSetItemError>,
    /// The failed destroys, keyed by id.
    pub not_destroyed: BTreeMap<String, JmapMailboxSetItemError>,
}

/// Creates, updates and destroys mailboxes (`Mailbox/set`).
pub async fn jmap_mailbox_set<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    args: JmapMailboxSetArgs,
) -> Result<JmapMailboxSetOutput, JmapMailboxSetError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);
    let using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()];
    let args = MailboxSetRequest { account_id, args };
    let request = jmap_request_one("Mailbox/set", using, &args)
        .map_err(JmapMailboxSetError::SerializeArgs)?;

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
                let e = serde_json::from_value(v).unwrap_or(JmapMailboxSetItemError::Other {
                    type_name: String::new(),
                    description: None,
                });
                (k, e)
            })
            .collect()
    };

    Ok(JmapMailboxSetOutput {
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
struct MailboxSetRequest {
    #[serde(rename = "accountId")]
    account_id: String,
    #[serde(flatten)]
    args: JmapMailboxSetArgs,
}

#[cfg(test)]
mod tests {
    use alloc::{format, string::ToString};

    use serde_json::{from_value, json};

    use crate::rfc8621::mailbox::set::*;

    #[test]
    fn the_standard_set_errors_are_typed() {
        for name in ["forbidden", "overQuota", "tooLarge", "rateLimit"] {
            let error = json!({"type": name, "description": "d"});
            let refused: JmapMailboxSetItemError = from_value(error).unwrap();
            assert!(
                !matches!(refused, JmapMailboxSetItemError::Other { .. }),
                "{name}"
            );
            assert_eq!(refused.to_string(), format!("JMAP {name}: d"));
        }
    }

    #[test]
    fn mailbox_update_clears_a_nullable_property() {
        let patch = JmapMailboxUpdate {
            parent_id: Some(None),
            role: Some(None),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(patch).unwrap(),
            json!({ "parentId": null, "role": null })
        );

        let patch = JmapMailboxUpdate {
            parent_id: Some(Some("m1".to_string())),
            ..Default::default()
        };
        assert_eq!(
            serde_json::to_value(patch).unwrap(),
            json!({ "parentId": "m1" })
        );
    }
}
