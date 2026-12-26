//! # Session
//!
//! JMAP session object (RFC 8620 §2): the account map and capability set
//! returned by the well-known session URL.

use core::{
    error::Error,
    fmt::{self, Write},
};

use alloc::{collections::BTreeMap, string::String};

use io_http::rfc3986::redact::HttpUrlLog;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::{ParseError, Url};

use crate::rfc8620::{JMAP_CORE_CAPABILITY, JmapCoreCapability};

/// The session names no primary account for a capability (RFC 8620 §2).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JmapSessionAccountError(
    /// The capability URN.
    pub String,
);

impl fmt::Display for JmapSessionAccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no primary account for the capability {}", self.0)
    }
}

impl Error for JmapSessionAccountError {}

/// The JMAP session object returned by the well-known URL (RFC 8620 §2).
///
/// Its `Debug` shows the four URLs without their userinfo, query and
/// fragment, where a server may put a token.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapSession {
    /// The username associated with the credentials used to fetch the
    /// session.
    pub username: String,
    /// The accounts the user has access to, keyed by account id.
    pub accounts: BTreeMap<String, JmapAccountInfo>,
    /// The primary account id per capability URN.
    pub primary_accounts: BTreeMap<String, String>,
    /// The capabilities the server supports, keyed by capability URN.
    pub capabilities: BTreeMap<String, Value>,
    /// The URL to POST JMAP API requests to.
    pub api_url: Url,
    /// The blob download URL template (RFC 6570).
    pub download_url: String,
    /// The blob upload URL template (RFC 6570).
    pub upload_url: String,
    /// The URL of the event source push channel.
    pub event_source_url: String,
    /// The opaque server state; changes when the session object changes.
    pub state: String,
}

impl JmapSession {
    /// Returns the primary account ID for the given capability URN, or an empty
    /// string if none is advertised.
    pub fn primary_account_id_for(&self, capability: &str) -> String {
        self.primary_accounts
            .get(capability)
            .cloned()
            .unwrap_or_default()
    }

    /// Returns the primary account id for the given capability URN,
    /// failing when the session names none or an empty one.
    pub fn account_for(&self, capability: &str) -> Result<&str, JmapSessionAccountError> {
        match self.primary_accounts.get(capability) {
            Some(id) if !id.is_empty() => Ok(id),
            _ => Err(JmapSessionAccountError(capability.into())),
        }
    }

    /// Returns the server's core limits (RFC 8620 §2), every one `None`
    /// when the core capability is absent or unreadable.
    pub fn core_capability(&self) -> JmapCoreCapability {
        self.capabilities
            .get(JMAP_CORE_CAPABILITY)
            .and_then(|core| serde_json::from_value(core.clone()).ok())
            .unwrap_or_default()
    }

    /// Resolves the `uploadUrl` template (RFC 8620 §6.1) for one
    /// account.
    pub fn resolve_upload_url(&self, account_id: &str) -> Result<Url, ParseError> {
        Url::parse(&self.upload_url.replace("{accountId}", &encode(account_id)))
    }

    /// Resolves the `downloadUrl` template (RFC 8620 §6.2) for one blob
    /// of one account, offered under `name` as the media type `type_`.
    pub fn resolve_download_url(
        &self,
        account_id: &str,
        blob_id: &str,
        name: &str,
        type_: &str,
    ) -> Result<Url, ParseError> {
        let filled = self
            .download_url
            .replace("{accountId}", &encode(account_id))
            .replace("{blobId}", &encode(blob_id))
            .replace("{name}", &encode(name))
            .replace("{type}", &encode(type_));
        Url::parse(&filled)
    }
}

impl fmt::Debug for JmapSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JmapSession")
            .field("username", &self.username)
            .field("accounts", &self.accounts)
            .field("primary_accounts", &self.primary_accounts)
            .field("capabilities", &self.capabilities)
            .field("api_url", &HttpUrlLog(self.api_url.as_str()))
            .field("download_url", &HttpUrlLog(&self.download_url))
            .field("upload_url", &HttpUrlLog(&self.upload_url))
            .field("event_source_url", &HttpUrlLog(&self.event_source_url))
            .field("state", &self.state)
            .finish()
    }
}

/// One RFC 6570 template variable as a URL component: everything outside
/// the RFC 3986 unreserved set percent-encoded, an id being opaque and
/// free to carry a `/`.
fn encode(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                encoded.push(char::from(byte))
            }
            _ => {
                let _ = write!(encoded, "%{byte:02X}");
            }
        }
    }
    encoded
}

/// Information about a single JMAP account within a session.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapAccountInfo {
    /// The human-readable account name.
    pub name: String,
    /// Whether the account belongs to the authenticated user.
    pub is_personal: bool,
    /// Whether the account is read-only.
    pub is_read_only: bool,
    /// Account-level capability objects, keyed by capability URN.
    pub account_capabilities: BTreeMap<String, Value>,
}

#[cfg(test)]
mod tests {
    use alloc::format;

    use crate::rfc8620::session::*;
    use serde_json::{Value, json};

    fn session(capabilities: Value) -> JmapSession {
        serde_json::from_value(json!({
            "username": "",
            "accounts": {},
            "primaryAccounts": {},
            "capabilities": capabilities,
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "https://api.example.com/d/{accountId}/{blobId}/{name}?accept={type}",
            "uploadUrl": "https://api.example.com/u/{accountId}/",
            "eventSourceUrl": "",
            "state": "s1",
        }))
        .unwrap()
    }

    #[test]
    fn account_for_wants_a_named_non_empty_account() {
        let mut session = session(json!({}));
        let missing = JmapSessionAccountError("mail".into());
        assert_eq!(session.account_for("mail"), Err(missing.clone()));

        session.primary_accounts.insert("mail".into(), "".into());
        assert_eq!(session.account_for("mail"), Err(missing));

        session.primary_accounts.insert("mail".into(), "a1".into());
        assert_eq!(session.account_for("mail"), Ok("a1"));
    }

    #[test]
    fn core_limits_read_from_the_capability() {
        let session = session(json!({
            "urn:ietf:params:jmap:core": {
                "maxSizeUpload": 50000000,
                "maxObjectsInGet": 1000,
                "collationAlgorithms": ["i;ascii-casemap"],
            },
        }));

        let core = session.core_capability();

        assert_eq!(core.max_size_upload, Some(50_000_000));
        assert_eq!(core.max_objects_in_get, Some(1000));
        assert_eq!(core.max_objects_in_set, None);
        assert_eq!(core.collation_algorithms, ["i;ascii-casemap"]);
    }

    #[test]
    fn no_core_capability_reads_as_no_limit() {
        let core = session(json!({})).core_capability();

        assert_eq!(core.max_objects_in_get, None);
        assert!(core.collation_algorithms.is_empty());
    }

    #[test]
    fn templates_leave_no_variable_and_encode_ids() {
        let session = session(json!({}));

        let upload = session.resolve_upload_url("u42").unwrap();
        let download = session
            .resolve_download_url("u42", "a/b c", "message.eml", "message/rfc822")
            .unwrap();

        assert_eq!(upload.as_str(), "https://api.example.com/u/u42/");
        assert_eq!(
            download.as_str(),
            "https://api.example.com/d/u42/a%2Fb%20c/message.eml?accept=message%2Frfc822"
        );
    }

    /// The URLs a server hands out may carry a token in their userinfo or
    /// query, which the debug output of a session leaves out.
    #[test]
    fn debug_keeps_no_url_secret() {
        let secret = "https://alice:hunter2@api.example.com/jmap/?token=s3cr3t";
        let mut session = session(json!({}));
        session.api_url = secret.parse().unwrap();
        session.download_url = secret.into();
        session.upload_url = secret.into();
        session.event_source_url = secret.into();

        let debug = format!("{session:?}");

        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");

        if cfg!(feature = "client") {
            let shown = "https://[REDACTED]@api.example.com/jmap/?token=[REDACTED]";
            assert!(debug.contains(shown), "{debug}");
        }
    }
}
