//! JMAP `PushSubscription/get` coroutine (RFC 8620 §7.2.1): sends its own
//! get call rather than the generic [`jmap_get`], the method taking no
//! `accountId` and returning no `state`.
//!
//! [`jmap_get`]: crate::rfc8620::get::jmap_get
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClient, JmapClientStd},
//!     rfc8620::push_subscription::get::JmapPushSubscriptionGetOptions,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let out = client
//!     .push_subscription_get(JmapPushSubscriptionGetOptions::default())
//!     .unwrap();
//!
//! println!("{} subscriptions", out.subscriptions.len());
//! ```

use core::{error::Error, fmt};

use alloc::{boxed::Box, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::rfc8620::{
    JMAP_CORE_CAPABILITY,
    error::JmapMethodError,
    push_subscription::JmapPushSubscription,
    send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
    session::JmapSession,
};

/// Failure causes during a JMAP `PushSubscription/get` flow.
#[derive(Debug)]
pub enum JmapPushSubscriptionGetError {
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

impl fmt::Display for JmapPushSubscriptionGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingResponse => f.write_str(
                "JMAP PushSubscription/get failed: missing response in method_responses",
            ),
            Self::Send(..) => f.write_str("JMAP PushSubscription/get failed"),
            Self::SerializeArgs(..) => {
                f.write_str("JMAP PushSubscription/get failed: serialize args")
            }
            Self::ParseResponse(..) => {
                f.write_str("JMAP PushSubscription/get failed: parse response")
            }
            Self::Method(..) => f.write_str("JMAP PushSubscription/get failed"),
        }
    }
}

impl Error for JmapPushSubscriptionGetError {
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

impl From<JmapSendError> for JmapPushSubscriptionGetError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapPushSubscriptionGetError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

/// Options for [`jmap_push_subscription_get`].
#[derive(Clone, Debug, Default)]
pub struct JmapPushSubscriptionGetOptions {
    /// Restrict the fetch to these subscription IDs; `None` fetches all.
    pub ids: Option<Vec<String>>,
    /// Restrict the returned properties; `None` returns all but `url` and
    /// `keys`. Requesting `url` or `keys` is rejected with a `forbidden`
    /// error (RFC 8620 §7.2.1).
    pub properties: Option<Vec<String>>,
}

jmap_call_error!(JmapPushSubscriptionGetError);

/// Successful output of [`jmap_push_subscription_get`].
#[derive(Clone, Debug)]
pub struct JmapPushSubscriptionGetOutput {
    /// The fetched push subscriptions.
    pub subscriptions: Vec<JmapPushSubscription>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
}

/// Fetches the push subscriptions of the credential (RFC 8620 §7.2.1).
pub async fn jmap_push_subscription_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapPushSubscriptionGetOptions,
) -> Result<JmapPushSubscriptionGetOutput, JmapPushSubscriptionGetError> {
    let args = PushSubscriptionGetArgs {
        ids: opts.ids.as_deref(),
        properties: opts.properties.as_deref(),
    };

    let using = vec![JMAP_CORE_CAPABILITY.into()];
    let request = jmap_request_one("PushSubscription/get", using, &args)
        .map_err(JmapPushSubscriptionGetError::SerializeArgs)?;
    let args: Box<RawValue> = jmap_send_one(io, http_auth, &session.api_url, &request).await?;
    let response: PushSubscriptionGetResponse =
        serde_json::from_str(args.get()).map_err(JmapPushSubscriptionGetError::ParseResponse)?;

    Ok(JmapPushSubscriptionGetOutput {
        subscriptions: response.list,
        not_found: response.not_found,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PushSubscriptionGetArgs<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    ids: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<&'a [String]>,
}

/// No `state` field: `PushSubscription/get` does not return one (RFC 8620
/// §7.2.1).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PushSubscriptionGetResponse {
    list: Vec<JmapPushSubscription>,
    #[serde(default)]
    not_found: Vec<String>,
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use io_http::coroutine::{Http, HttpOutput};

    use crate::{rfc8620::push_subscription::get::*, script::*};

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

    async fn get() -> Result<JmapPushSubscriptionGetOutput, JmapPushSubscriptionGetError> {
        let session = make_session();
        let auth = SecretString::from("Bearer test");
        let opts = JmapPushSubscriptionGetOptions::default();
        jmap_push_subscription_get(IO, &session, &auth, opts).await
    }

    fn run(
        reply: HttpOutput<'static>,
    ) -> Result<JmapPushSubscriptionGetOutput, JmapPushSubscriptionGetError> {
        script(get(), vec![reply]).output
    }

    #[test]
    fn request_omits_account_id() {
        let request = request(get());
        assert!(!wire(&request).contains("accountId"));
    }
    #[test]
    fn success_returns_ok_without_state() {
        let body = br#"{
            "methodResponses": [["PushSubscription/get", {
                "list": [{
                    "id": "P1",
                    "deviceClientId": "a889-ffea-910",
                    "verificationCode": "b210ef734fe5f439c1ca386421359f7b",
                    "expires": "2018-07-31T00:13:21Z",
                    "types": ["Email"]
                }],
                "notFound": []
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let out = run(reply).unwrap();
        assert_eq!(out.subscriptions.len(), 1);
        assert_eq!(out.subscriptions[0].id, "P1");
        assert_eq!(
            out.subscriptions[0].device_client_id.as_deref(),
            Some("a889-ffea-910")
        );
        assert!(out.not_found.is_empty());
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"forbidden"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapPushSubscriptionGetError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let reply = ok(br#"{"methodResponses":[], "sessionState":"s1"}"#);
        let err = run(reply).unwrap_err();
        assert!(matches!(err, JmapPushSubscriptionGetError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["PushSubscription/get", {"list":"nope"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let reply = ok(body);
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapPushSubscriptionGetError::ParseResponse(_)
        ));
    }

    #[test]
    fn http_error_surfaces_as_send_error() {
        let reply = send(401, b"");
        let err = run(reply).unwrap_err();
        assert!(matches!(
            err,
            JmapPushSubscriptionGetError::Send(JmapSendError::HttpStatus(401))
        ));
    }
}
