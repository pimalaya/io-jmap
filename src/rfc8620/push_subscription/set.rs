//! JMAP `PushSubscription/set` coroutine (RFC 8620 §7.2.2): sends its own
//! set call rather than the generic [`jmap_set`], the method taking no
//! `accountId` or `ifInState` and returning no `oldState`/`newState`.
//!
//! [`jmap_set`]: crate::rfc8620::set::jmap_set
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClient, JmapClientStd},
//!     rfc8620::push_subscription::set::{
//!         JmapPushSubscriptionCreate, JmapPushSubscriptionSetArgs,
//!     },
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let mut args = JmapPushSubscriptionSetArgs::default();
//! args.create(
//!     "c1",
//!     JmapPushSubscriptionCreate {
//!         device_client_id: "a889-ffea-910".into(),
//!         url: "https://push.example.com/?device=X8980fc".into(),
//!         ..Default::default()
//!     },
//! );
//! let out = client.push_subscription_set(args).unwrap();
//!
//! println!("created {} push subscriptions", out.created.len());
//! ```

use core::{error::Error, fmt};

use alloc::{boxed::Box, collections::BTreeMap, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::rfc8620::{
    JMAP_CORE_CAPABILITY,
    error::{JmapMethodError, JmapSetError},
    push_subscription::JmapPushSubscription,
    send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
    session::JmapSession,
};

/// A partial [`JmapPushSubscription`] for `PushSubscription/set` create
/// requests.
///
/// `verificationCode` MUST NOT be set on create (RFC 8620 §7.2): the server
/// pushes a [`super::JmapPushVerification`] to `url` and the client copies the
/// code back via [`JmapPushSubscriptionUpdate`].
///
/// Its `Debug` leaves the `url` out, a push URL being a capability.
#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapPushSubscriptionCreate {
    /// An ID unique to the client + device, containing no unobfuscated
    /// device ID (RFC 8620 §7.2).
    pub device_client_id: String,
    /// Absolute `https://` URL the server will POST push messages to.
    pub url: String,
    /// Client-generated encryption keys; when supplied, the server MUST
    /// encrypt all pushed data with them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keys: Option<JmapPushSubscriptionKeys>,
    /// RFC 3339 expiry time; the server may clamp it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    /// Type names to restrict pushes to; `None` pushes all types.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub types: Option<Vec<String>>,
}

impl fmt::Debug for JmapPushSubscriptionCreate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JmapPushSubscriptionCreate")
            .field("device_client_id", &self.device_client_id)
            .field("url", &"[REDACTED]")
            .field("keys", &self.keys)
            .field("expires", &self.expires)
            .field("types", &self.types)
            .finish()
    }
}

/// Patch object for `PushSubscription/set` update requests; only `Some`
/// fields are serialized.
///
/// `url` and `keys` are immutable (RFC 8620 §7.2.2): to change them, destroy
/// the subscription and create a new one.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapPushSubscriptionUpdate {
    /// The code from the pushed [`super::JmapPushVerification`]; an invalid
    /// code is rejected with an `invalidProperties` set error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification_code: Option<String>,
    /// New RFC 3339 expiry time extending (or shortening) the subscription
    /// lifetime; the server may clamp it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires: Option<String>,
    /// Type names to restrict pushes to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub types: Option<Vec<String>>,
}

/// Client-generated Web Push encryption keys (RFC 8620 §7.2), both encoded
/// in URL-safe base64 as specified by RFC 8291.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct JmapPushSubscriptionKeys {
    /// The P-256 ECDH public key.
    pub p256dh: String,
    /// The authentication secret.
    #[serde(
        serialize_with = "serialize_auth",
        deserialize_with = "deserialize_auth"
    )]
    pub auth: SecretString,
}

/// Failure causes during a JMAP `PushSubscription/set` flow.
#[derive(Debug)]
pub enum JmapPushSubscriptionSetError {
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

impl fmt::Display for JmapPushSubscriptionSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingResponse => f.write_str(
                "JMAP PushSubscription/set failed: missing response in method_responses",
            ),
            Self::Send(..) => f.write_str("JMAP PushSubscription/set failed"),
            Self::SerializeArgs(..) => {
                f.write_str("JMAP PushSubscription/set failed: serialize args")
            }
            Self::ParseResponse(..) => {
                f.write_str("JMAP PushSubscription/set failed: parse response")
            }
            Self::Method(..) => f.write_str("JMAP PushSubscription/set failed"),
        }
    }
}

impl Error for JmapPushSubscriptionSetError {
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

impl From<JmapSendError> for JmapPushSubscriptionSetError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapPushSubscriptionSetError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

/// Arguments for a `PushSubscription/set` request.
#[derive(Clone, Debug, Default)]
pub struct JmapPushSubscriptionSetArgs {
    /// The subscriptions to create, keyed by client id.
    pub create: BTreeMap<String, JmapPushSubscriptionCreate>,
    /// The patches to apply, keyed by subscription id.
    pub update: BTreeMap<String, JmapPushSubscriptionUpdate>,
    /// The ids of the objects to destroy.
    pub destroy: Vec<String>,
}

impl JmapPushSubscriptionSetArgs {
    /// Queues an object to create under the given client id.
    pub fn create(
        &mut self,
        client_id: impl Into<String>,
        subscription: JmapPushSubscriptionCreate,
    ) -> &mut Self {
        self.create.insert(client_id.into(), subscription);
        self
    }

    /// Queues a patch for the object with the given id.
    pub fn update(
        &mut self,
        id: impl Into<String>,
        patch: JmapPushSubscriptionUpdate,
    ) -> &mut Self {
        self.update.insert(id.into(), patch);
        self
    }

    /// Queues the object with the given id for destruction.
    pub fn destroy(&mut self, id: impl Into<String>) -> &mut Self {
        self.destroy.push(id.into());
        self
    }
}

jmap_call_error!(JmapPushSubscriptionSetError);

/// Successful output of [`jmap_push_subscription_set`].
///
/// No state strings: `PushSubscription/set` returns no `oldState`/`newState`
/// (RFC 8620 §7.2.2).
#[derive(Clone, Debug)]
pub struct JmapPushSubscriptionSetOutput {
    /// The created subscriptions, keyed by client id.
    pub created: BTreeMap<String, JmapPushSubscription>,
    /// The updated subscriptions, keyed by id.
    pub updated: BTreeMap<String, Option<JmapPushSubscription>>,
    /// Ids of the destroyed objects.
    pub destroyed: Vec<String>,
    /// The failed creates, keyed by client id.
    pub not_created: BTreeMap<String, JmapSetError>,
    /// The failed updates, keyed by id.
    pub not_updated: BTreeMap<String, JmapSetError>,
    /// The failed destroys, keyed by id.
    pub not_destroyed: BTreeMap<String, JmapSetError>,
}

/// Creates, updates and destroys push subscriptions (RFC 8620 §7.2.2).
pub async fn jmap_push_subscription_set<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    args: JmapPushSubscriptionSetArgs,
) -> Result<JmapPushSubscriptionSetOutput, JmapPushSubscriptionSetError> {
    let args = PushSubscriptionSetRequest {
        create: args.create,
        update: args.update,
        destroy: args.destroy,
    };

    let using = vec![JMAP_CORE_CAPABILITY.into()];
    let request = jmap_request_one("PushSubscription/set", using, &args)
        .map_err(JmapPushSubscriptionSetError::SerializeArgs)?;
    let args: Box<RawValue> = jmap_send_one(io, http_auth, &session.api_url, &request).await?;
    let response: PushSubscriptionSetResponse =
        serde_json::from_str(args.get()).map_err(JmapPushSubscriptionSetError::ParseResponse)?;

    Ok(JmapPushSubscriptionSetOutput {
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
struct PushSubscriptionSetRequest {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    create: BTreeMap<String, JmapPushSubscriptionCreate>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    update: BTreeMap<String, JmapPushSubscriptionUpdate>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    destroy: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushSubscriptionSetResponse {
    #[serde(default)]
    created: Option<BTreeMap<String, JmapPushSubscription>>,
    #[serde(default)]
    updated: Option<BTreeMap<String, Option<JmapPushSubscription>>>,
    #[serde(default)]
    destroyed: Option<Vec<String>>,
    #[serde(default)]
    not_created: Option<BTreeMap<String, JmapSetError>>,
    #[serde(default)]
    not_updated: Option<BTreeMap<String, JmapSetError>>,
    #[serde(default)]
    not_destroyed: Option<BTreeMap<String, JmapSetError>>,
}

fn serialize_auth<S: Serializer>(auth: &SecretString, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(auth.expose_secret())
}

fn deserialize_auth<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SecretString, D::Error> {
    String::deserialize(deserializer).map(SecretString::from)
}

#[cfg(test)]
mod tests {
    use alloc::{format, string::ToString, vec};

    use io_http::coroutine::{Http, HttpOutput};

    use crate::{rfc8620::push_subscription::set::*, script::*};

    const IO: Io<Http> = Io::new();

    fn make_session() -> JmapSession {
        serde_json::from_str(
            r#"{
                "username": "",
                "accounts": {},
                "primaryAccounts": {},
                "capabilities": {},
                "apiUrl": "https://api.example.com/jmap/",
                "downloadUrl": "",
                "uploadUrl": "",
                "eventSourceUrl": "",
                "state": ""
            }"#,
        )
        .unwrap()
    }

    async fn set() -> Result<JmapPushSubscriptionSetOutput, JmapPushSubscriptionSetError> {
        let mut args = JmapPushSubscriptionSetArgs::default();
        args.create(
            "c1",
            JmapPushSubscriptionCreate {
                device_client_id: "a889-ffea-910".to_string(),
                url: "https://push.example.com/?device=X8980fc".to_string(),
                ..Default::default()
            },
        );

        let session = make_session();
        let auth = SecretString::from("Bearer test");
        jmap_push_subscription_set(IO, &session, &auth, args).await
    }

    fn run(
        reply: HttpOutput<'static>,
    ) -> Result<JmapPushSubscriptionSetOutput, JmapPushSubscriptionSetError> {
        script(set(), vec![reply]).output
    }

    #[test]
    fn debug_redacts_the_url_and_the_auth_secret() {
        let create = JmapPushSubscriptionCreate {
            device_client_id: "a889-ffea-910".to_string(),
            url: "https://push.example.com/?device=X8980fc".to_string(),
            keys: Some(JmapPushSubscriptionKeys {
                p256dh: "BPublicKey".to_string(),
                auth: "S3cr3tAuth".to_string().into(),
            }),
            ..Default::default()
        };

        let wire = serde_json::to_string(&create).unwrap();
        assert!(wire.contains("X8980fc"), "{wire}");
        assert!(wire.contains(r#""auth":"S3cr3tAuth""#), "{wire}");

        let mut args = JmapPushSubscriptionSetArgs::default();
        args.create("c1", create);

        let debug = format!("{args:?}");
        assert!(debug.contains("a889-ffea-910"), "{debug}");
        assert!(debug.contains("BPublicKey"), "{debug}");
        assert!(!debug.contains("X8980fc"), "{debug}");
        assert!(!debug.contains("S3cr3tAuth"), "{debug}");
    }

    #[test]
    fn request_omits_account_id_and_if_in_state() {
        let request = wire(&request(set()));
        assert!(!request.contains("accountId"));
        assert!(!request.contains("ifInState"));
    }

    #[test]
    fn success_returns_ok_without_state() {
        let body = br#"{
            "methodResponses": [["PushSubscription/set", {
                "created": {
                    "c1": {
                        "id": "P1",
                        "keys": null,
                        "expires": "2018-07-13T02:14:29Z"
                    }
                }
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.created["c1"].id, "P1");
        assert_eq!(
            out.created["c1"].expires.as_deref(),
            Some("2018-07-13T02:14:29Z")
        );
    }

    #[test]
    fn updated_echo_without_id_parses() {
        let body = br#"{
            "methodResponses": [["PushSubscription/set", {
                "updated": {
                    "P1": { "expires": "2018-07-15T02:22:50Z" }
                }
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        let echo = out.updated["P1"].as_ref().unwrap();
        assert!(echo.id.is_empty());
        assert_eq!(echo.expires.as_deref(), Some("2018-07-15T02:22:50Z"));
    }

    #[test]
    fn invalid_verification_code_surfaces_in_not_updated() {
        let body = br#"{
            "methodResponses": [["PushSubscription/set", {
                "notUpdated": {
                    "P1": {
                        "type": "invalidProperties",
                        "properties": ["verificationCode"]
                    }
                }
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.not_updated["P1"].r#type, "invalidProperties");
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"invalidArguments"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapPushSubscriptionSetError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s1"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapPushSubscriptionSetError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["PushSubscription/set", {"created":42}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapPushSubscriptionSetError::ParseResponse(_)
        ));
    }

    #[test]
    fn http_error_surfaces_as_send_error() {
        let reply = send(401, b"");
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapPushSubscriptionSetError::Send(JmapSendError::HttpStatus(401))
        ));
    }
}
