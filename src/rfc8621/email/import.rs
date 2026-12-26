//! # Email/import
//!
//! JMAP `Email/import` coroutine (RFC 8621 §4.9): imports RFC 5322 messages
//! (previously uploaded as blobs) into mailboxes. JMAP equivalent of IMAP
//! `APPEND`.
//!
//! # Example
//!
//! ```rust,no_run
//! use std::collections::BTreeMap;
//!
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::email::import::JmapEmailImportArgs,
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
//! let mut emails = BTreeMap::new();
//! emails.insert(
//!     "c1".to_string(),
//!     JmapEmailImportArgs {
//!         blob_id: "b1".into(),
//!         mailbox_ids: Default::default(),
//!         keywords: None,
//!         received_at: None,
//!     },
//! );
//! let out = app.jmap_email_import(&mut state, emails).unwrap();
//!
//! println!("{} imported", out.created.len());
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
        error::{JmapMethodError, jmap_set_item_error, write_described, write_properties},
        send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
        session::{JmapSession, JmapSessionAccountError},
        set::SetResponse,
    },
    rfc8621::{JMAP_MAIL_CAPABILITY, email::JmapEmail},
};

/// Failure causes during a JMAP `Email/import` flow.
#[derive(Debug)]
pub enum JmapEmailImportError {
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

impl fmt::Display for JmapEmailImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Email/import failed"),
            Self::MissingResponse => {
                f.write_str("JMAP Email/import failed: missing response in method_responses")
            }
            Self::Send(..) => f.write_str("JMAP Email/import failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP Email/import failed: serialize args"),
            Self::ParseResponse(..) => f.write_str("JMAP Email/import failed: parse response"),
            Self::Method(..) => f.write_str("JMAP Email/import failed"),
        }
    }
}

impl Error for JmapEmailImportError {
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

impl From<JmapSessionAccountError> for JmapEmailImportError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapEmailImportError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapEmailImportError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

/// Per-object error returned in `Email/import` responses (RFC 8621 §4.8).
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JmapEmailImportItemError {
    /// The server forbids duplicates and the email already exists in the
    /// account (RFC 8621 §4.8).
    AlreadyExists {
        /// The id of the existing email.
        #[serde(rename = "existingId")]
        existing_id: String,
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// The message body was not a valid RFC 5322 message (RFC 8621 §4.8).
    InvalidEmail {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): target id not found.
    NotFound {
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

jmap_set_item_error!(JmapEmailImportItemError {
    AlreadyExists => "alreadyExists",
    InvalidEmail => "invalidEmail",
    NotFound => "notFound",
    InvalidProperties => "invalidProperties",
    Forbidden => "forbidden",
    OverQuota => "overQuota",
    TooLarge => "tooLarge",
    RateLimit => "rateLimit",
});

impl fmt::Display for JmapEmailImportItemError {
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
            Self::InvalidEmail { description } => write_described(f, "invalidEmail", description),
            Self::NotFound { description } => write_described(f, "notFound", description),
            Self::InvalidProperties {
                description,
                properties,
            } => write_properties(f, description, properties),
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

/// Arguments for importing a single RFC 5322 message via `Email/import`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapEmailImportArgs {
    /// Blob ID of the RFC 5322 message.
    pub blob_id: String,
    /// `{ mailbox-id -> true }` for destination mailboxes.
    pub mailbox_ids: BTreeMap<String, bool>,
    /// `{ keyword -> true }` to set on the imported email.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<BTreeMap<String, bool>>,
    /// RFC 3339 override for `receivedAt`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_at: Option<String>,
}

jmap_call_error!(JmapEmailImportError);

/// Successful output of [`jmap_email_import`].
#[derive(Clone, Debug)]
pub struct JmapEmailImportOutput {
    /// The new server state after the call.
    pub new_state: String,
    /// The created emails, keyed by client id.
    pub created: BTreeMap<String, JmapEmail>,
    /// The failed imports, keyed by client id.
    pub not_created: BTreeMap<String, JmapEmailImportItemError>,
}

impl JmapEmailImportOutput {
    /// What the import keyed `key` gave, a refusal read first.
    pub fn imported(mut self, key: &str) -> JmapEmailImported {
        match self.not_created.remove(key) {
            Some(JmapEmailImportItemError::AlreadyExists { existing_id, .. }) => {
                JmapEmailImported::Existing(existing_id)
            }
            Some(err) => JmapEmailImported::Refused(err),
            None => match self.created.remove(key) {
                Some(email) => JmapEmailImported::Created(email.id),
                None => JmapEmailImported::Missing,
            },
        }
    }
}

/// What the import of one message gave
/// ([`JmapEmailImportOutput::imported`]).
#[derive(Clone, Debug)]
pub enum JmapEmailImported {
    /// The email it created, with its id when the server named it.
    Created(Option<String>),
    /// The email holding the same bytes already, which a server forbidding
    /// duplicates names on `alreadyExists` (RFC 8621 §4.8).
    Existing(String),
    /// The SetError the server refused the import with.
    Refused(JmapEmailImportItemError),
    /// The answer names the import neither created nor refused.
    Missing,
}

/// Imports uploaded RFC 5322 messages into mailboxes (`Email/import`).
///
/// `emails` maps client-assigned IDs to [`JmapEmailImportArgs`] descriptors.
pub async fn jmap_email_import<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    emails: BTreeMap<String, JmapEmailImportArgs>,
) -> Result<JmapEmailImportOutput, JmapEmailImportError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);
    let args = EmailImportArgs { account_id, emails };

    let using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()];
    let request = jmap_request_one("Email/import", using, &args)
        .map_err(JmapEmailImportError::SerializeArgs)?;
    let args: Box<RawValue> = jmap_send_one(io, http_auth, &session.api_url, &request).await?;
    let response: SetResponse<JmapEmail, JmapEmailImportItemError> =
        serde_json::from_str(args.get()).map_err(JmapEmailImportError::ParseResponse)?;

    Ok(JmapEmailImportOutput {
        new_state: response.new_state.unwrap_or_default(),
        created: response.created.unwrap_or_default(),
        not_created: response.not_created.unwrap_or_default(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmailImportArgs {
    account_id: String,
    emails: BTreeMap<String, JmapEmailImportArgs>,
}

#[cfg(test)]
mod tests {
    use alloc::{format, string::ToString};

    use serde_json::{from_value, json};

    use crate::rfc8621::email::import::*;

    #[test]
    fn the_standard_set_errors_are_typed() {
        for name in ["forbidden", "overQuota", "tooLarge", "rateLimit"] {
            let error = json!({"type": name, "description": "d"});
            let refused: JmapEmailImportItemError = from_value(error).unwrap();
            assert!(
                !matches!(refused, JmapEmailImportItemError::Other { .. }),
                "{name}"
            );
            assert_eq!(refused.to_string(), format!("JMAP {name}: d"));
        }
    }
}
