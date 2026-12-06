//! RFC 8620: The JSON Meta Application Protocol (JMAP).

use alloc::{string::String, vec::Vec};

use serde::Deserialize;

#[cfg(feature = "client")]
pub mod blob_download;
#[cfg(feature = "client")]
pub mod blob_upload;
#[cfg(feature = "client")]
pub mod changes;
pub mod error;
pub mod event_source;
pub mod filter;
#[cfg(feature = "client")]
pub mod get;
pub mod push_subscription;
#[cfg(feature = "client")]
pub mod query;
#[cfg(feature = "client")]
pub mod query_changes;
pub mod request;
#[cfg(feature = "client")]
pub mod send;
pub mod session;
#[cfg(feature = "client")]
pub mod session_get;
#[cfg(feature = "client")]
pub mod set;

/// Core JMAP capability (RFC 8620).
pub const JMAP_CORE_CAPABILITY: &str = "urn:ietf:params:jmap:core";

/// Value of the core capability in the session's `capabilities` (RFC
/// 8620 §2): the server's limits, each `None` when the server left it
/// out.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapCoreCapability {
    /// Max size of one uploaded blob, in octets.
    #[serde(default)]
    pub max_size_upload: Option<u64>,
    /// Max number of uploads the server takes at once.
    #[serde(default)]
    pub max_concurrent_upload: Option<u64>,
    /// Max size of one API request, in octets.
    #[serde(default)]
    pub max_size_request: Option<u64>,
    /// Max number of API requests the server takes at once.
    #[serde(default)]
    pub max_concurrent_requests: Option<u64>,
    /// Max number of method calls in one API request.
    #[serde(default)]
    pub max_calls_in_request: Option<u64>,
    /// Max number of objects one `Foo/get` may fetch.
    #[serde(default)]
    pub max_objects_in_get: Option<u64>,
    /// Max number of objects one `Foo/set` may change.
    #[serde(default)]
    pub max_objects_in_set: Option<u64>,
    /// The collation algorithms the server sorts and filters with (RFC
    /// 4790).
    #[serde(default)]
    pub collation_algorithms: Vec<String>,
}

/// A URL as the library logs it, and as its errors and `Debug` outputs
/// show it: scheme, host, port and path, never its userinfo, query or
/// fragment, which may carry a secret.
///
/// It reads the text as written, so that a URL template, or a URL that
/// does not parse, shows the same way: the authority ends at the first
/// `/` past the scheme, the userinfo at the last `@` in it.
pub(crate) struct JmapUrlLog<'a>(pub(crate) &'a str);

impl core::fmt::Display for JmapUrlLog<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let url = self.0;
        let url = url.split(['?', '#']).next().unwrap_or_default();

        let (scheme, rest) = match url.split_once("://") {
            Some((scheme, rest)) => (Some(scheme), rest),
            None => (None, url),
        };

        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);

        match scheme {
            Some(scheme) => write!(f, "{scheme}://{host}{path}"),
            None => write!(f, "{host}{path}"),
        }
    }
}

impl core::fmt::Debug for JmapUrlLog<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "\"{self}\"")
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use crate::rfc8620::JmapUrlLog;

    #[test]
    fn url_log_keeps_no_userinfo_query_nor_fragment() {
        let cases = [
            (
                "https://alice:hunter2@api.example.com:8443/jmap/x?token=s3cr3t#f",
                "https://api.example.com:8443/jmap/x",
            ),
            ("https://api.example.com", "https://api.example.com"),
            (
                "https://api.example.com/d/{accountId}/{blobId}?accept={type}",
                "https://api.example.com/d/{accountId}/{blobId}",
            ),
            (
                "https://a:b@exa mple.org/sse?t=1",
                "https://exa mple.org/sse",
            ),
            ("", ""),
        ];

        for (url, logged) in cases {
            assert_eq!(JmapUrlLog(url).to_string(), logged, "{url}");
        }
    }
}
