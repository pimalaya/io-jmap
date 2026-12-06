//! JMAP `Identity/set` coroutine (RFC 8621 §6.4): builds a custom set batch
//! rather than reuse the generic [`jmap_set`], a `created` entry holding
//! only what the server set (RFC 8620 §5.3), which reads as an identity once
//! laid over the create it answers.
//!
//! [`jmap_set`]: crate::rfc8620::set::jmap_set
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClient, JmapClientStd},
//!     rfc8621::identity::set::JmapIdentitySetArgs,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let mut args = JmapIdentitySetArgs::default();
//! args.destroy("id1");
//! let out = client.identity_set(args).unwrap();
//!
//! println!("new state {}", out.new_state);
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
        JMAP_MAIL_CAPABILITY, email::JmapEmailAddress,
        email_submission::JMAP_SUBMISSION_CAPABILITY, identity::JmapIdentity,
    },
};

/// A partial [`JmapIdentity`] object for `Identity/set` create requests.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapIdentityCreate {
    /// The display name for the sender.
    pub name: String,
    /// The email address for the sender.
    pub email: String,
    /// `Reply-To` addresses to set on outgoing email.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Vec<JmapEmailAddress>>,
    /// `Bcc` addresses to add to all outgoing email.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bcc: Option<Vec<JmapEmailAddress>>,
    /// Plaintext signature to append to outgoing email.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_signature: Option<String>,
    /// HTML signature to append to outgoing email.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_signature: Option<String>,
}

/// Patch object for `Identity/set` update requests.
///
/// A `None` field is left unchanged; on a nullable property `Some(None)`
/// clears it (`null`).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapIdentityUpdate {
    /// The display name for the sender.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// `Reply-To` addresses to set on outgoing email; `Some(None)` clears
    /// them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Option<Vec<JmapEmailAddress>>>,
    /// `Bcc` addresses to add to all outgoing email; `Some(None)` clears
    /// them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bcc: Option<Option<Vec<JmapEmailAddress>>>,
    /// Plaintext signature to append to outgoing email.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text_signature: Option<String>,
    /// HTML signature to append to outgoing email.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub html_signature: Option<String>,
}

/// Per-object error returned in `Identity/set` responses (RFC 8621 §6.4).
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JmapIdentitySetItemError {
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

impl fmt::Display for JmapIdentitySetItemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound { description } => write_described(f, "notFound", description),
            Self::InvalidPatch { description } => write_described(f, "invalidPatch", description),
            Self::WillDestroy { description } => write_described(f, "willDestroy", description),
            Self::InvalidProperties {
                description,
                properties,
            } => write_properties(f, description, properties),
            Self::Singleton { description } => write_described(f, "singleton", description),
            Self::Other {
                type_name,
                description,
            } => write_described(f, type_name, description),
        }
    }
}

/// Failure causes during a JMAP `Identity/set` flow.
#[derive(Debug)]
pub enum JmapIdentitySetError {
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

impl fmt::Display for JmapIdentitySetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Identity/set failed"),
            Self::MissingResponse => {
                f.write_str("JMAP Identity/set failed: missing response in method_responses")
            }
            Self::Send(..) => f.write_str("JMAP Identity/set failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP Identity/set failed: serialize args"),
            Self::ParseResponse(..) => f.write_str("JMAP Identity/set failed: parse response"),
            Self::Method(..) => f.write_str("JMAP Identity/set failed"),
        }
    }
}

impl Error for JmapIdentitySetError {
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

impl From<JmapSessionAccountError> for JmapIdentitySetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapIdentitySetError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapIdentitySetError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

/// Arguments for an `Identity/set` request.
#[derive(Clone, Debug, Default)]
pub struct JmapIdentitySetArgs {
    /// The identities to create, keyed by client id.
    pub create: BTreeMap<String, JmapIdentityCreate>,
    /// The patches to apply, keyed by identity id.
    pub update: BTreeMap<String, JmapIdentityUpdate>,
    /// The ids of the objects to destroy.
    pub destroy: Vec<String>,
}

impl JmapIdentitySetArgs {
    /// Queues an object to create under the given client id.
    pub fn create(
        &mut self,
        client_id: impl Into<String>,
        identity: JmapIdentityCreate,
    ) -> &mut Self {
        self.create.insert(client_id.into(), identity);
        self
    }

    /// Queues a patch for the identity with the given id.
    pub fn update(&mut self, id: impl Into<String>, patch: JmapIdentityUpdate) -> &mut Self {
        self.update.insert(id.into(), patch);
        self
    }

    /// Queues the object with the given id for destruction.
    pub fn destroy(&mut self, id: impl Into<String>) -> &mut Self {
        self.destroy.push(id.into());
        self
    }
}

jmap_call_error!(JmapIdentitySetError);

/// Successful output of [`jmap_identity_set`].
#[derive(Clone, Debug)]
pub struct JmapIdentitySetOutput {
    /// The new server state after the call.
    pub new_state: String,
    /// The created identities, keyed by client id.
    pub created: BTreeMap<String, JmapIdentity>,
    /// The updated identities, keyed by id.
    pub updated: BTreeMap<String, Option<JmapIdentity>>,
    /// Ids of the destroyed objects.
    pub destroyed: Vec<String>,
    /// The failed creates, keyed by client id.
    pub not_created: BTreeMap<String, JmapIdentitySetItemError>,
    /// The failed updates, keyed by id.
    pub not_updated: BTreeMap<String, JmapIdentitySetItemError>,
    /// The failed destroys, keyed by id.
    pub not_destroyed: BTreeMap<String, JmapIdentitySetItemError>,
}

/// Creates, updates and destroys sender identities (`Identity/set`).
pub async fn jmap_identity_set<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    args: JmapIdentitySetArgs,
) -> Result<JmapIdentitySetOutput, JmapIdentitySetError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);
    let using = vec![
        JMAP_CORE_CAPABILITY.into(),
        JMAP_MAIL_CAPABILITY.into(),
        JMAP_SUBMISSION_CAPABILITY.into(),
    ];
    let args = IdentitySetRequest {
        account_id,
        create: args.create,
        update: args.update,
        destroy: args.destroy,
    };
    let request = jmap_request_one("Identity/set", using, &args)
        .map_err(JmapIdentitySetError::SerializeArgs)?;

    let creates = request
        .method_calls
        .first()
        .and_then(|(_, args, _)| args.get("create"));

    let creates = match creates {
        Some(serde_json::Value::Object(creates)) => creates.clone(),
        _ => serde_json::Map::new(),
    };

    let args: Box<RawValue> = jmap_send_one(io, http_auth, &session.api_url, &request).await?;
    let r: IdentitySetResponse =
        serde_json::from_str(args.get()).map_err(JmapIdentitySetError::ParseResponse)?;

    let mut created = BTreeMap::new();
    for (client_id, entry) in r.created.unwrap_or_default() {
        let mut identity = match creates.get(&client_id) {
            Some(serde_json::Value::Object(create)) => create.clone(),
            _ => serde_json::Map::new(),
        };
        identity.extend(entry);

        let identity = serde_json::from_value(serde_json::Value::Object(identity))
            .map_err(JmapIdentitySetError::ParseResponse)?;
        created.insert(client_id, identity);
    }

    let updated = r
        .updated
        .unwrap_or_default()
        .into_iter()
        .map(|(id, entry)| {
            let identity = entry.and_then(|mut entry| {
                entry.insert("id".into(), id.clone().into());
                serde_json::from_value(serde_json::Value::Object(entry)).ok()
            });
            (id, identity)
        })
        .collect();

    Ok(JmapIdentitySetOutput {
        new_state: r.new_state.unwrap_or_default(),
        created,
        updated,
        destroyed: r.destroyed.unwrap_or_default(),
        not_created: r.not_created.unwrap_or_default(),
        not_updated: r.not_updated.unwrap_or_default(),
        not_destroyed: r.not_destroyed.unwrap_or_default(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IdentitySetRequest {
    account_id: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    create: BTreeMap<String, JmapIdentityCreate>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    update: BTreeMap<String, JmapIdentityUpdate>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    destroy: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentitySetResponse {
    #[serde(default)]
    new_state: Option<String>,
    /// What the server set on each created identity, its id at least.
    #[serde(default)]
    created: Option<BTreeMap<String, serde_json::Map<String, serde_json::Value>>>,
    /// What the server changed on each updated identity beyond the patch,
    /// `null` when nothing.
    #[serde(default)]
    updated: Option<BTreeMap<String, Option<serde_json::Map<String, serde_json::Value>>>>,
    #[serde(default)]
    destroyed: Option<Vec<String>>,
    #[serde(default)]
    not_created: Option<BTreeMap<String, JmapIdentitySetItemError>>,
    #[serde(default)]
    not_updated: Option<BTreeMap<String, JmapIdentitySetItemError>>,
    #[serde(default)]
    not_destroyed: Option<BTreeMap<String, JmapIdentitySetItemError>>,
}

#[cfg(test)]
mod tests {
    use alloc::{collections::BTreeMap, string::ToString, vec};

    use io_http::coroutine::{Http, HttpOutput};
    use serde_json::{from_value, json};

    use crate::{rfc8621::identity::set::*, script::*};

    const IO: Io<Http> = Io::new();

    fn make_session() -> JmapSession {
        serde_json::from_value(json!({
            "username": "", "accounts": {},
            "primaryAccounts": {"urn:ietf:params:jmap:mail": "a1"},
            "capabilities": {}, "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "", "uploadUrl": "", "eventSourceUrl": "", "state": ""
        }))
        .unwrap()
    }

    async fn set() -> Result<JmapIdentitySetOutput, JmapIdentitySetError> {
        let create = JmapIdentityCreate {
            name: "Alice".into(),
            email: "alice@example.org".into(),
            ..Default::default()
        };
        let args = JmapIdentitySetArgs {
            create: BTreeMap::from([("c1".into(), create)]),
            ..Default::default()
        };

        let session = make_session();
        let auth = SecretString::from("Bearer test");
        jmap_identity_set(IO, &session, &auth, args).await
    }

    fn run(reply: HttpOutput<'static>) -> Result<JmapIdentitySetOutput, JmapIdentitySetError> {
        script(set(), vec![reply]).output
    }

    /// What Fastmail answers a create (RFC 8620 §5.3): the id and what it
    /// set, `mayDelete`, the rest being the client's.
    #[test]
    fn a_created_identity_reads_from_its_create_and_the_answer() {
        let body = br#"{"methodResponses":[["Identity/set",{"accountId":"a1","newState":"s2","created":{"c1":{"id":"I1","mayDelete":true}},"updated":{"I0":null}},"c0"]],"sessionState":"s2"}"#;

        let out = run(ok(body)).unwrap();
        let identity = &out.created["c1"];
        assert_eq!(identity.id, "I1");
        assert_eq!(identity.name, "Alice");
        assert_eq!(identity.email, "alice@example.org");
        assert!(identity.may_delete);
        assert!(out.updated.contains_key("I0"));
    }

    #[test]
    fn a_refusal_reads_as_its_type_and_description() {
        let refused: JmapIdentitySetItemError =
            from_value(json!({ "type": "singleton", "description": "d" })).unwrap();

        assert!(matches!(
            refused,
            JmapIdentitySetItemError::Singleton { .. }
        ));
        assert_eq!(refused.to_string(), "JMAP singleton: d");
    }

    #[test]
    fn an_unmodelled_error_keeps_its_type_and_description() {
        let refused: JmapIdentitySetItemError =
            from_value(json!({ "type": "forbiddenFrom", "description": "d" })).unwrap();

        assert!(matches!(
            &refused,
            JmapIdentitySetItemError::Other { type_name, .. } if type_name == "forbiddenFrom"
        ));
        assert_eq!(refused.to_string(), "JMAP forbiddenFrom: d");
    }
}
