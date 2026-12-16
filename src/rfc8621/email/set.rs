//! # Email/set
//!
//! JMAP `Email/set` coroutine (RFC 8621 §4.7): [`jmap_email_set`] sends
//! [`JmapEmailSetArgs`] (create/update/destroy) through the generic
//! [`jmap_set_send`] and decodes per-object [`JmapEmailSetItemError`]
//! payloads.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::email::set::JmapEmailSetArgs,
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
//! let mut args = JmapEmailSetArgs::default();
//! args.destroy("e1");
//! let out = app.jmap_email_set(&mut state, args).unwrap();
//!
//! println!("new state {}", out.new_state);
//! ```

use core::{error::Error, fmt};

use alloc::{collections::BTreeMap, format, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize, Serializer, ser::Error as _};
use serde_json::Value;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        error::{jmap_set_item_error, write_described, write_properties},
        send::jmap_request_one,
        session::{JmapSession, JmapSessionAccountError},
        set::*,
    },
    rfc8621::{JMAP_MAIL_CAPABILITY, email::JmapEmail},
};

/// Failure causes during a JMAP `Email/set` flow.
#[derive(Debug)]
pub enum JmapEmailSetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The method arguments could not be serialized.
    SerializeArgs(serde_json::Error),
    /// The inner generic set coroutine failed.
    Set(JmapSetError),
}

impl fmt::Display for JmapEmailSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Email/set failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP Email/set failed: serialize args"),
            Self::Set(..) => f.write_str("JMAP Email/set failed"),
        }
    }
}

impl Error for JmapEmailSetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::Set(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapEmailSetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSetError> for JmapEmailSetError {
    fn from(err: JmapSetError) -> Self {
        Self::Set(err)
    }
}

/// Per-object error returned in `Email/set` responses (RFC 8621 §4.7).
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JmapEmailSetItemError {
    /// The email would exceed the server's keyword limit (RFC 8621 §4.7).
    TooManyKeywords {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// The email would be in too many mailboxes (RFC 8621 §4.7).
    TooManyMailboxes {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// One or more blob IDs in the email were not found (RFC 8621 §4.7).
    BlobNotFound {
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
    /// Standard set error (RFC 8620 §5.3): one or more properties were invalid.
    InvalidProperties {
        /// Optional human-readable detail.
        description: Option<String>,
        /// The invalid property names.
        #[serde(default)]
        properties: Vec<String>,
    },
    /// Standard set error (RFC 8620 §5.3): tried to create/destroy a
    /// server-managed singleton.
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

jmap_set_item_error!(JmapEmailSetItemError {
    TooManyKeywords => "tooManyKeywords",
    TooManyMailboxes => "tooManyMailboxes",
    BlobNotFound => "blobNotFound",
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

impl fmt::Display for JmapEmailSetItemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyKeywords { description } => {
                write_described(f, "tooManyKeywords", description)
            }
            Self::TooManyMailboxes { description } => {
                write_described(f, "tooManyMailboxes", description)
            }
            Self::BlobNotFound { description } => write_described(f, "blobNotFound", description),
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

/// A single operation in an `Email/set` update patch (RFC 8621 §4.7). Each
/// variant serialises as a JSON Pointer entry in a flat patch object.
#[derive(Clone, Debug)]
pub enum JmapEmailPatchOp {
    /// Set a keyword: `"keywords/<kw>": true`
    SetKeyword(String),
    /// Unset a keyword: `"keywords/<kw>": null`
    UnsetKeyword(String),
    /// Replace all keywords atomically: `"keywords": { ... }`
    ReplaceKeywords(BTreeMap<String, bool>),
    /// Add email to a mailbox: `"mailboxIds/<id>": true`
    AddToMailbox(String),
    /// Remove email from a mailbox: `"mailboxIds/<id>": null`
    RemoveFromMailbox(String),
    /// Replace mailbox membership atomically: `"mailboxIds": { ... }`
    ReplaceMailboxIds(BTreeMap<String, bool>),
}

/// A set of patch operations applied to a single email in `Email/set`.
///
/// Serializes to a flat JSON Merge Patch object (RFC 7396).
#[derive(Clone, Debug, Default)]
pub struct JmapEmailPatch(pub Vec<JmapEmailPatchOp>);

impl JmapEmailPatch {
    /// Appends a [`JmapEmailPatchOp::SetKeyword`] operation.
    pub fn set_keyword(mut self, keyword: impl Into<String>) -> Self {
        self.0.push(JmapEmailPatchOp::SetKeyword(keyword.into()));
        self
    }

    /// Appends a [`JmapEmailPatchOp::UnsetKeyword`] operation.
    pub fn unset_keyword(mut self, keyword: impl Into<String>) -> Self {
        self.0.push(JmapEmailPatchOp::UnsetKeyword(keyword.into()));
        self
    }

    /// Appends a [`JmapEmailPatchOp::ReplaceKeywords`] operation.
    pub fn replace_keywords(mut self, keywords: BTreeMap<String, bool>) -> Self {
        self.0.push(JmapEmailPatchOp::ReplaceKeywords(keywords));
        self
    }

    /// Appends a [`JmapEmailPatchOp::AddToMailbox`] operation.
    pub fn add_to_mailbox(mut self, id: impl Into<String>) -> Self {
        self.0.push(JmapEmailPatchOp::AddToMailbox(id.into()));
        self
    }

    /// Appends a [`JmapEmailPatchOp::RemoveFromMailbox`] operation.
    pub fn remove_from_mailbox(mut self, id: impl Into<String>) -> Self {
        self.0.push(JmapEmailPatchOp::RemoveFromMailbox(id.into()));
        self
    }

    /// Appends a [`JmapEmailPatchOp::ReplaceMailboxIds`] operation.
    pub fn replace_mailbox_ids(mut self, ids: BTreeMap<String, bool>) -> Self {
        self.0.push(JmapEmailPatchOp::ReplaceMailboxIds(ids));
        self
    }
}

impl Serialize for JmapEmailPatch {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = s.serialize_map(Some(self.0.len()))?;
        for op in &self.0 {
            match op {
                JmapEmailPatchOp::SetKeyword(kw) => {
                    map.serialize_entry(&format!("keywords/{}", pointer(kw)), &true)?
                }
                JmapEmailPatchOp::UnsetKeyword(kw) => {
                    let path = format!("keywords/{}", pointer(kw));
                    map.serialize_entry(&path, &Option::<bool>::None)?
                }
                JmapEmailPatchOp::ReplaceKeywords(kws) => map.serialize_entry("keywords", kws)?,
                JmapEmailPatchOp::AddToMailbox(id) => {
                    map.serialize_entry(&format!("mailboxIds/{}", pointer(id)), &true)?
                }
                JmapEmailPatchOp::RemoveFromMailbox(id) => {
                    let path = format!("mailboxIds/{}", pointer(id));
                    map.serialize_entry(&path, &Option::<bool>::None)?
                }
                JmapEmailPatchOp::ReplaceMailboxIds(ids) => {
                    map.serialize_entry("mailboxIds", ids)?
                }
            }
        }
        map.end()
    }
}

/// Arguments for an `Email/set` request.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapEmailSetArgs {
    /// Objects to create (client ID → partial email object), sent without
    /// their unset properties.
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_create"
    )]
    pub create: Option<BTreeMap<String, JmapEmail>>,
    /// Objects to update (email ID → patch).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<BTreeMap<String, JmapEmailPatch>>,
    /// IDs to destroy (delete).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destroy: Option<Vec<String>>,
}

impl JmapEmailSetArgs {
    /// Queue an email for creation under the given client-chosen ID.
    pub fn create(&mut self, client_id: impl Into<String>, email: JmapEmail) -> &mut Self {
        self.create
            .get_or_insert_with(Default::default)
            .insert(client_id.into(), email);
        self
    }

    /// Queue an email ID for destruction.
    pub fn destroy(&mut self, id: impl Into<String>) -> &mut Self {
        self.destroy
            .get_or_insert_with(Default::default)
            .push(id.into());
        self
    }

    /// Queues a patch setting a keyword on the email with the given id.
    pub fn set_keyword(&mut self, id: impl Into<String>, keyword: impl Into<String>) -> &mut Self {
        self.patch(id)
            .0
            .push(JmapEmailPatchOp::SetKeyword(keyword.into()));
        self
    }

    /// Queues a patch unsetting a keyword on the email with the given id.
    pub fn unset_keyword(
        &mut self,
        id: impl Into<String>,
        keyword: impl Into<String>,
    ) -> &mut Self {
        self.patch(id)
            .0
            .push(JmapEmailPatchOp::UnsetKeyword(keyword.into()));
        self
    }

    /// Queues a patch replacing all keywords of the email with the given id.
    pub fn replace_keywords(
        &mut self,
        id: impl Into<String>,
        keywords: BTreeMap<String, bool>,
    ) -> &mut Self {
        self.patch(id)
            .0
            .push(JmapEmailPatchOp::ReplaceKeywords(keywords));
        self
    }

    /// Queues a patch adding the email with the given id to a mailbox.
    pub fn add_to_mailbox(
        &mut self,
        id: impl Into<String>,
        mailbox_id: impl Into<String>,
    ) -> &mut Self {
        self.patch(id)
            .0
            .push(JmapEmailPatchOp::AddToMailbox(mailbox_id.into()));
        self
    }

    /// Queues a patch removing the email with the given id from a mailbox.
    pub fn remove_from_mailbox(
        &mut self,
        id: impl Into<String>,
        mailbox_id: impl Into<String>,
    ) -> &mut Self {
        self.patch(id)
            .0
            .push(JmapEmailPatchOp::RemoveFromMailbox(mailbox_id.into()));
        self
    }

    /// Queues a patch replacing the mailbox membership of the email with
    /// the given id.
    pub fn replace_mailbox_ids(
        &mut self,
        id: impl Into<String>,
        ids: BTreeMap<String, bool>,
    ) -> &mut Self {
        self.patch(id)
            .0
            .push(JmapEmailPatchOp::ReplaceMailboxIds(ids));
        self
    }

    fn patch(&mut self, id: impl Into<String>) -> &mut JmapEmailPatch {
        self.update
            .get_or_insert_with(Default::default)
            .entry(id.into())
            .or_default()
    }
}

/// Successful output of [`jmap_email_set`].
#[derive(Clone, Debug)]
pub struct JmapEmailSetOutput {
    /// The new server state after the call.
    pub new_state: String,
    /// The created emails, keyed by client id.
    pub created: BTreeMap<String, JmapEmail>,
    /// The updated emails, keyed by id.
    pub updated: BTreeMap<String, Option<JmapEmail>>,
    /// Ids of the destroyed objects.
    pub destroyed: Vec<String>,
    /// The failed creates, keyed by client id.
    pub not_created: BTreeMap<String, JmapEmailSetItemError>,
    /// The failed updates, keyed by id.
    pub not_updated: BTreeMap<String, JmapEmailSetItemError>,
    /// The failed destroys, keyed by id.
    pub not_destroyed: BTreeMap<String, JmapEmailSetItemError>,
}

/// Creates, updates and destroys emails (`Email/set`).
pub async fn jmap_email_set<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    args: JmapEmailSetArgs,
) -> Result<JmapEmailSetOutput, JmapEmailSetError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);
    let using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()];
    let args = EmailSetRequest { account_id, args };
    let request =
        jmap_request_one("Email/set", using, &args).map_err(JmapEmailSetError::SerializeArgs)?;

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
                let e = serde_json::from_value(v).unwrap_or(JmapEmailSetItemError::Other {
                    type_name: String::new(),
                    description: None,
                });
                (k, e)
            })
            .collect()
    };

    Ok(JmapEmailSetOutput {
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
struct EmailSetRequest {
    #[serde(rename = "accountId")]
    account_id: String,
    #[serde(flatten)]
    args: JmapEmailSetArgs,
}

/// Serialises the emails to create without the properties left unset,
/// which RFC 8620 §5.3 wants omitted where `JmapEmail` writes `null`.
fn serialize_create<S: Serializer>(
    create: &Option<BTreeMap<String, JmapEmail>>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let mut create = serde_json::to_value(create).map_err(S::Error::custom)?;
    strip_nulls(&mut create);
    create.serialize(serializer)
}

/// Removes every `null` member of the objects in `value`.
fn strip_nulls(value: &mut Value) {
    match value {
        Value::Object(object) => {
            object.retain(|_, member| !member.is_null());
            object.values_mut().for_each(strip_nulls);
        }
        Value::Array(items) => items.iter_mut().for_each(strip_nulls),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use alloc::{collections::BTreeMap, format, string::ToString, vec};

    use serde_json::{from_value, json};

    use crate::rfc8621::email::{
        JmapEmail, JmapEmailAddress, JmapEmailBodyPart,
        set::{JmapEmailPatch, JmapEmailSetArgs, JmapEmailSetItemError},
    };

    #[test]
    fn the_standard_set_errors_are_typed() {
        for name in ["forbidden", "overQuota", "tooLarge", "rateLimit"] {
            let error = json!({"type": name, "description": "d"});
            let refused: JmapEmailSetItemError = from_value(error).unwrap();
            assert!(
                !matches!(refused, JmapEmailSetItemError::Other { .. }),
                "{name}"
            );
            assert_eq!(refused.to_string(), format!("JMAP {name}: d"));
        }
    }

    #[test]
    fn create_omits_unset_properties() {
        let email = JmapEmail {
            mailbox_ids: Some(BTreeMap::from([("drafts".to_string(), true)])),
            subject: Some("Hi".to_string()),
            from: Some(vec![JmapEmailAddress {
                name: None,
                email: "a@example.org".to_string(),
            }]),
            text_body: Some(vec![JmapEmailBodyPart {
                part_id: Some("1".to_string()),
                r#type: Some("text/plain".to_string()),
                ..Default::default()
            }]),
            ..Default::default()
        };
        let mut args = JmapEmailSetArgs::default();
        args.create("k1", email);

        assert_eq!(
            serde_json::to_value(args).unwrap(),
            json!({
                "create": {"k1": {
                    "mailboxIds": {"drafts": true},
                    "subject": "Hi",
                    "from": [{"email": "a@example.org"}],
                    "textBody": [{"partId": "1", "type": "text/plain"}],
                }},
            })
        );
    }

    #[test]
    fn patch_paths_escape_keywords_and_mailbox_ids() {
        let patch = JmapEmailPatch::default()
            .set_keyword("todo/later")
            .unset_keyword("a~b")
            .add_to_mailbox("m/1")
            .remove_from_mailbox("m~2");

        assert_eq!(
            serde_json::to_value(patch).unwrap(),
            json!({
                "keywords/todo~1later": true,
                "keywords/a~0b": null,
                "mailboxIds/m~11": true,
                "mailboxIds/m~02": null,
            })
        );
    }
}
