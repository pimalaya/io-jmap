//! # Email/copy
//!
//! JMAP `Email/copy` coroutine (RFC 8621 §4.10): copies emails from one account
//! into the current session account.
//!
//! # Example
//!
//! ```rust,no_run
//! use std::collections::BTreeMap;
//!
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::email::copy::JmapEmailCopyArgs,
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
//! let mut create = BTreeMap::new();
//! create.insert(
//!     "c1".to_string(),
//!     JmapEmailCopyArgs {
//!         id: "e1".into(),
//!         mailbox_ids: Default::default(),
//!         keywords: None,
//!         received_at: None,
//!     },
//! );
//! let out = app.jmap_email_copy(&mut state, "from", create).unwrap();
//!
//! println!("{} created", out.created.len());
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
    rfc8621::{JMAP_MAIL_CAPABILITY, email::JmapEmail},
};

/// Failure causes during a JMAP `Email/copy` flow.
#[derive(Debug)]
pub enum JmapEmailCopyError {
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

impl fmt::Display for JmapEmailCopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Email/copy failed"),
            Self::MissingResponse => {
                f.write_str("JMAP Email/copy failed: missing response in method_responses")
            }
            Self::Send(..) => f.write_str("JMAP Email/copy failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP Email/copy failed: serialize args"),
            Self::ParseResponse(..) => f.write_str("JMAP Email/copy failed: parse response"),
            Self::Method(..) => f.write_str("JMAP Email/copy failed"),
        }
    }
}

impl Error for JmapEmailCopyError {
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

impl From<JmapSessionAccountError> for JmapEmailCopyError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapEmailCopyError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapEmailCopyError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

/// Per-object error returned in `Email/copy` responses (RFC 8621 §4.10).
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JmapEmailCopyItemError {
    /// The server forbids duplicates and the email already exists in the
    /// destination account (RFC 8620 §5.4, RFC 8621 §4.7).
    AlreadyExists {
        /// The id of the existing email.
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

impl fmt::Display for JmapEmailCopyItemError {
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

/// Arguments for copying a single email between accounts via `Email/copy`.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapEmailCopyArgs {
    /// Source email ID.
    pub id: String,
    /// `{ mailbox-id -> true }` for destination mailboxes.
    pub mailbox_ids: BTreeMap<String, bool>,
    /// Keywords on the copy (replaces source keywords).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<BTreeMap<String, bool>>,
    /// RFC 3339 override for the copy's `receivedAt`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_at: Option<String>,
}

jmap_call_error!(JmapEmailCopyError);

/// Successful output of [`jmap_email_copy`].
#[derive(Clone, Debug)]
pub struct JmapEmailCopyOutput {
    /// The new server state after the call.
    pub new_state: String,
    /// The created emails, keyed by client id.
    pub created: BTreeMap<String, JmapEmail>,
    /// The failed copies, keyed by client id.
    pub not_created: BTreeMap<String, JmapEmailCopyItemError>,
}

/// Copies emails from the account `from_account_id` into the session
/// account (`Email/copy`).
pub async fn jmap_email_copy<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    from_account_id: impl Into<String>,
    emails: BTreeMap<String, JmapEmailCopyArgs>,
) -> Result<JmapEmailCopyOutput, JmapEmailCopyError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let args = EmailCopyArgs {
        from_account_id: from_account_id.into(),
        account_id,
        create: emails,
    };

    let using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()];
    let request =
        jmap_request_one("Email/copy", using, &args).map_err(JmapEmailCopyError::SerializeArgs)?;
    let args: Box<RawValue> = jmap_send_one(io, http_auth, &session.api_url, &request).await?;
    let response: SetResponse<JmapEmail, JmapEmailCopyItemError> =
        serde_json::from_str(args.get()).map_err(JmapEmailCopyError::ParseResponse)?;

    Ok(JmapEmailCopyOutput {
        new_state: response.new_state.unwrap_or_default(),
        created: response.created.unwrap_or_default(),
        not_created: response.not_created.unwrap_or_default(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmailCopyArgs {
    from_account_id: String,
    account_id: String,
    create: BTreeMap<String, JmapEmailCopyArgs>,
}

#[cfg(test)]
mod tests {
    use alloc::{format, string::ToString};

    use serde_json::{from_value, json};

    use crate::rfc8621::email::copy::*;

    #[test]
    fn the_standard_set_errors_are_typed() {
        for name in ["forbidden", "overQuota", "tooLarge", "rateLimit"] {
            let error = json!({"type": name, "description": "d"});
            let refused: JmapEmailCopyItemError = from_value(error).unwrap();
            assert!(
                !matches!(refused, JmapEmailCopyItemError::Other { .. }),
                "{name}"
            );
            assert_eq!(refused.to_string(), format!("JMAP {name}: d"));
        }
    }
}
