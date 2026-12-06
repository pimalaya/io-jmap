//! JMAP `VacationResponse/set` coroutine (RFC 8621 §8.3): updates the singleton
//! VacationResponse (id `"singleton"`).
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClient, JmapClientStd},
//!     rfc8621::vacation_response::set::JmapVacationResponseUpdate,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let patch = JmapVacationResponseUpdate {
//!     is_enabled: Some(true),
//!     subject: Some(Some("Out of office".into())),
//!     ..Default::default()
//! };
//! let updated = client.vacation_response_set(patch).unwrap();
//!
//! println!("updated: {updated:?}");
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
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        vacation_response::{JMAP_VACATION_RESPONSE_CAPABILITY, JmapVacationResponse},
    },
};

/// Patch object for `VacationResponse/set` update (RFC 8621 §8).
///
/// A `None` field is left unchanged, `Some(None)` clears it (`null`), as
/// RFC 8620 §5.3 patches a property.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapVacationResponseUpdate {
    /// Whether the vacation response is sent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_enabled: Option<bool>,
    /// RFC 3339 start of the vacation period.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_date: Option<Option<String>>,
    /// RFC 3339 end of the vacation period.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_date: Option<Option<String>>,
    /// Subject of the auto-reply message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub subject: Option<Option<String>>,
    /// Plaintext body of the auto-reply message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_body: Option<Option<String>>,
    /// HTML body of the auto-reply message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_body: Option<Option<String>>,
}

/// Per-object error returned in `VacationResponse/set` responses
/// (RFC 8621 §8).
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JmapVacationResponseSetItemError {
    /// Standard set error (RFC 8620 §5.3): patch could not be applied.
    InvalidPatch {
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

impl fmt::Display for JmapVacationResponseSetItemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidPatch { description } => write_described(f, "invalidPatch", description),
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

/// Failure causes during a JMAP `VacationResponse/set` flow.
#[derive(Debug)]
pub enum JmapVacationResponseSetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The server refused the update, leaving the singleton as it was.
    NotUpdated(JmapVacationResponseSetItemError),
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

impl fmt::Display for JmapVacationResponseSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP VacationResponse/set failed"),
            Self::NotUpdated(refusal) => write!(f, "JMAP VacationResponse/set failed: {refusal}"),
            Self::MissingResponse => f.write_str(
                "JMAP VacationResponse/set failed: missing response in method_responses",
            ),
            Self::Send(..) => f.write_str("JMAP VacationResponse/set failed"),
            Self::SerializeArgs(..) => {
                f.write_str("JMAP VacationResponse/set failed: serialize args")
            }
            Self::ParseResponse(..) => {
                f.write_str("JMAP VacationResponse/set failed: parse response")
            }
            Self::Method(..) => f.write_str("JMAP VacationResponse/set failed"),
        }
    }
}

impl Error for JmapVacationResponseSetError {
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

impl From<JmapSessionAccountError> for JmapVacationResponseSetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapVacationResponseSetError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapVacationResponseSetError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

jmap_call_error!(JmapVacationResponseSetError);

/// Successful output of [`jmap_vacation_response_set`].
#[derive(Clone, Debug)]
pub struct JmapVacationResponseSetOutput {
    /// The new server state after the call; empty when the server named
    /// none, which Fastmail does.
    pub new_state: String,
    /// The updated singleton, when the server echoed it back.
    pub updated: Option<JmapVacationResponse>,
}

/// Updates the vacation response singleton (`VacationResponse/set`).
pub async fn jmap_vacation_response_set<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    patch: JmapVacationResponseUpdate,
) -> Result<JmapVacationResponseSetOutput, JmapVacationResponseSetError> {
    let account_id = session
        .account_for(JMAP_VACATION_RESPONSE_CAPABILITY)
        .or_else(|_| session.account_for(JMAP_MAIL_CAPABILITY))?;
    let account_id = String::from(account_id);

    let args = VacationResponseSetArgs {
        account_id,
        update: BTreeMap::from([("singleton", patch)]),
    };

    let mut using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()];
    if session
        .capabilities
        .contains_key(JMAP_VACATION_RESPONSE_CAPABILITY)
    {
        using.push(JMAP_VACATION_RESPONSE_CAPABILITY.into());
    }

    let request = jmap_request_one("VacationResponse/set", using, &args)
        .map_err(JmapVacationResponseSetError::SerializeArgs)?;

    let args: Box<RawValue> = jmap_send_one(io, http_auth, &session.api_url, &request).await?;
    let r: VacationResponseSetResponse =
        serde_json::from_str(args.get()).map_err(JmapVacationResponseSetError::ParseResponse)?;

    if let Some(refusal) = r.not_updated.unwrap_or_default().into_values().next() {
        let refusal =
            serde_json::from_value(refusal).unwrap_or(JmapVacationResponseSetItemError::Other {
                type_name: String::new(),
                description: None,
            });
        return Err(JmapVacationResponseSetError::NotUpdated(refusal));
    }

    Ok(JmapVacationResponseSetOutput {
        new_state: r.new_state.unwrap_or_default(),
        updated: r
            .updated
            .unwrap_or_default()
            .into_values()
            .flatten()
            .find_map(|value| serde_json::from_value(value).ok()),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VacationResponseSetArgs {
    account_id: String,
    update: BTreeMap<&'static str, JmapVacationResponseUpdate>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VacationResponseSetResponse {
    /// RFC 8620 §5.3 requires it, but Fastmail answers `null`.
    #[serde(default)]
    new_state: Option<String>,
    /// RFC 8620 §5.3 echoes only the properties the server changed itself,
    /// which Fastmail fills with the ones it was sent: a partial object,
    /// read as a whole response only when it is one.
    #[serde(default)]
    updated: Option<BTreeMap<String, Option<serde_json::Value>>>,
    not_updated: Option<BTreeMap<String, serde_json::Value>>,
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec};

    use io_http::coroutine::Http;

    use crate::{rfc8621::vacation_response::set::*, script::*};

    const IO: Io<Http> = Io::new();

    /// A field left `None` stays out of the patch, `Some(None)` clears it.
    #[test]
    fn a_cleared_field_is_sent_as_null() {
        let patch = JmapVacationResponseUpdate {
            subject: Some(None),
            text_body: Some(Some("away".into())),
            ..Default::default()
        };

        assert_eq!(
            serde_json::to_value(&patch).unwrap(),
            serde_json::json!({ "subject": null, "textBody": "away" })
        );
    }

    /// Fastmail answers `newState: null` to an update it applied, echoing
    /// the properties it was sent as a partial object.
    #[test]
    fn a_null_new_state_reads_as_empty() {
        let out = set(br#"{
            "methodResponses": [["VacationResponse/set", {
                "accountId": "a1", "oldState": null, "newState": null,
                "updated": {"singleton": {"fromDate": null}}
            }, "c0"]],
            "sessionState": "s1"
        }"#)
        .expect("the update did not complete");

        assert!(out.new_state.is_empty());
        assert!(out.updated.is_none());
    }

    #[test]
    fn a_refused_update_returns_an_error() {
        let err = set(br#"{
            "methodResponses": [["VacationResponse/set", {
                "accountId": "a1", "oldState": "v1", "newState": "v1",
                "updated": null,
                "notUpdated": {"singleton": {
                    "type": "invalidProperties", "properties": ["toDate"]
                }}
            }, "c0"]],
            "sessionState": "s1"
        }"#)
        .expect_err("the refusal read as a success");

        assert!(matches!(
            &err,
            JmapVacationResponseSetError::NotUpdated(
                JmapVacationResponseSetItemError::InvalidProperties { properties, .. }
            ) if properties == &["toDate"]
        ));
        assert_eq!(
            err.to_string(),
            "JMAP VacationResponse/set failed: JMAP invalidProperties [toDate]"
        );
    }

    /// Runs one `VacationResponse/set` against the response `body`.
    fn set(body: &[u8]) -> Result<JmapVacationResponseSetOutput, JmapVacationResponseSetError> {
        script(update(), vec![ok(body)]).output
    }

    async fn update() -> Result<JmapVacationResponseSetOutput, JmapVacationResponseSetError> {
        let session: JmapSession = serde_json::from_value(serde_json::json!({
            "username": "",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "a1" },
            "capabilities": {},
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "",
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": "",
        }))
        .unwrap();
        let patch = JmapVacationResponseUpdate {
            is_enabled: Some(false),
            ..Default::default()
        };
        let auth = SecretString::from("Bearer t");
        jmap_vacation_response_set(IO, &session, &auth, patch).await
    }
}
