//! Generic JMAP `Foo/get` coroutine (RFC 8620 §5.1): [`jmap_get`] sends one
//! method call and decodes its response as typed objects.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{IO, JmapClient, JmapClientStd},
//!     rfc8620::get::{JmapGetOptions, jmap_get},
//! };
//! use secrecy::SecretString;
//! use serde::Deserialize;
//! use url::Url;
//!
//! #[derive(Deserialize)]
//! struct Mailbox { id: String, name: String }
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth.clone(), opts).unwrap();
//! let api_url = client.session().unwrap().api_url.clone();
//!
//! let out = client
//!     .run(jmap_get::<_, Mailbox>(
//!         IO,
//!         "a1".into(),
//!         &auth,
//!         &api_url,
//!         "Mailbox/get",
//!         vec!["urn:ietf:params:jmap:mail".into()],
//!         JmapGetOptions::default(),
//!     ))
//!     .unwrap();
//!
//! println!("got {} items", out.list.len());
//! ```

use core::{error::Error, fmt};

use alloc::{
    boxed::Box,
    string::{String, ToString},
    vec::Vec,
};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use serde_json::value::RawValue;
use url::Url;

use crate::rfc8620::{
    error::JmapMethodError,
    request::JmapRequest,
    send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
};

/// Failure causes during a JMAP `Foo/get` flow.
#[derive(Debug)]
pub enum JmapGetError {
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

impl fmt::Display for JmapGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingResponse => f.write_str("missing response in method_responses"),
            Self::Send(..) => f.write_str("send request"),
            Self::SerializeArgs(..) => f.write_str("serialize args"),
            Self::ParseResponse(..) => f.write_str("parse response"),
            Self::Method(..) => f.write_str("method call refused"),
        }
    }
}

impl Error for JmapGetError {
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

impl From<JmapSendError> for JmapGetError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapGetError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

jmap_call_error!(JmapGetError);

/// Options for [`jmap_get`].
#[derive(Clone, Debug, Default)]
pub struct JmapGetOptions {
    /// Restrict the fetch to these ids; `None` fetches all.
    pub ids: Option<Vec<String>>,
    /// Restrict the returned properties; `None` returns all.
    pub properties: Option<Vec<String>>,
}

/// Successful output of [`jmap_get`].
#[derive(Clone, Debug)]
pub struct JmapGetOutput<T> {
    /// The fetched objects.
    pub list: Vec<T>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
    /// The server state the objects were fetched at.
    pub state: String,
}

/// An object of a `Foo/get` `list` that did not deserialize.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JmapUnparsed {
    /// The object's `id`, when it is a string.
    pub id: Option<String>,
    /// What the deserialization said.
    pub error: String,
}

/// Sends a single-call `Foo/get` and decodes its response (RFC 8620 §5.1).
pub async fn jmap_get<V: Yields<HttpSend>, T: DeserializeOwned>(
    io: Io<V>,
    account_id: String,
    http_auth: &SecretString,
    api_url: &Url,
    method: impl Into<String>,
    capabilities: Vec<String>,
    opts: JmapGetOptions,
) -> Result<JmapGetOutput<T>, JmapGetError> {
    let args = GetArgs {
        account_id: &account_id,
        ids: opts.ids.as_deref(),
        properties: opts.properties.as_deref(),
    };

    let request =
        jmap_request_one(method, capabilities, &args).map_err(JmapGetError::SerializeArgs)?;
    jmap_get_send(io, http_auth, api_url, &request).await
}

/// Sends a pre-built `request` and decodes its first method response as a
/// `Foo/get` one (advanced: lets callers compose custom batches and still
/// benefit from the typed response decode).
pub async fn jmap_get_send<V: Yields<HttpSend>, T: DeserializeOwned>(
    io: Io<V>,
    http_auth: &SecretString,
    api_url: &Url,
    request: &JmapRequest,
) -> Result<JmapGetOutput<T>, JmapGetError> {
    let args: Box<RawValue> = jmap_send_one(io, http_auth, api_url, request).await?;
    let response: GetResponse<T> =
        serde_json::from_str(args.get()).map_err(JmapGetError::ParseResponse)?;

    Ok(JmapGetOutput {
        list: response.list,
        not_found: response.not_found,
        state: response.state,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GetArgs<'a> {
    account_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    ids: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<&'a [String]>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct GetResponse<T> {
    list: Vec<T>,
    #[serde(default)]
    not_found: Vec<String>,
    state: String,
}

/// One object of a `Foo/get` `list`, read on its own.
///
/// Reads from borrowed JSON text only (`serde_json::from_str`).
pub(crate) enum JmapGetItem<T> {
    Parsed(T),
    Unparsed(JmapUnparsed),
}

impl<'de, T: DeserializeOwned> Deserialize<'de> for JmapGetItem<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = <&RawValue>::deserialize(deserializer)?;

        match serde_json::from_str(raw.get()) {
            Ok(item) => Ok(Self::Parsed(item)),
            Err(err) => {
                let id = serde_json::from_str::<UnparsedId>(raw.get())
                    .ok()
                    .and_then(|unparsed| unparsed.id);
                let error = err.to_string();
                Ok(Self::Unparsed(JmapUnparsed { id, error }))
            }
        }
    }
}

#[derive(Deserialize)]
struct UnparsedId {
    id: Option<String>,
}

/// Splits the objects read from the ones that did not deserialize.
pub(crate) fn split_unparsed<T>(items: Vec<JmapGetItem<T>>) -> (Vec<T>, Vec<JmapUnparsed>) {
    let mut parsed = Vec::with_capacity(items.len());
    let mut unparsed = Vec::new();

    for item in items {
        match item {
            JmapGetItem::Parsed(item) => parsed.push(item),
            JmapGetItem::Unparsed(item) => unparsed.push(item),
        }
    }

    (parsed, unparsed)
}

#[cfg(test)]
mod tests {
    use alloc::{string::ToString, vec};

    use io_http::coroutine::{Http, HttpOutput};

    use crate::{rfc8620::get::*, script::*};

    const IO: Io<Http> = Io::new();

    #[derive(Debug, Deserialize, PartialEq)]
    struct Probe {
        id: String,
    }

    fn run(reply: HttpOutput<'static>) -> Result<JmapGetOutput<Probe>, JmapGetError> {
        let auth = SecretString::from("Bearer test");
        let url = "https://api.example.com/jmap/".parse().unwrap();
        let get = jmap_get(
            IO,
            "a1".to_string(),
            &auth,
            &url,
            "Mailbox/get",
            vec!["urn:ietf:params:jmap:mail".to_string()],
            JmapGetOptions::default(),
        );

        script(get, vec![reply]).output
    }

    #[test]
    fn success_returns_ok() {
        let body = br#"{
            "methodResponses": [["Mailbox/get", {"list":[{"id":"m1"}],"notFound":[],"state":"s1"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let out = run(ok(body)).unwrap();
        assert_eq!(out.list, vec![Probe { id: "m1".into() }]);
        assert_eq!(out.state, "s1");
    }

    #[test]
    fn method_error_returns_method_error() {
        let body = br#"{
            "methodResponses": [["error", {"type":"accountNotFound"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let err = run(ok(body)).unwrap_err();
        assert!(matches!(err, JmapGetError::Method(_)));
    }

    #[test]
    fn missing_response_returns_missing_response() {
        let body = br#"{"methodResponses": [], "sessionState": "s1"}"#;
        let err = run(ok(body)).unwrap_err();
        assert!(matches!(err, JmapGetError::MissingResponse));
    }

    #[test]
    fn parse_error_returns_parse_response() {
        let body = br#"{
            "methodResponses": [["Mailbox/get", {"list":"nope"}, "c0"]],
            "sessionState": "s1"
        }"#;
        let err = run(ok(body)).unwrap_err();
        assert!(matches!(err, JmapGetError::ParseResponse(_)));
    }

    #[test]
    fn http_error_surfaces_as_send_error() {
        let err = run(send(401, b"")).unwrap_err();
        assert!(matches!(
            err,
            JmapGetError::Send(JmapSendError::HttpStatus(401))
        ));
    }
}
