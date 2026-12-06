//! Tests for RFC 8620: JSON Meta Application Protocol.
//!
//! All tests run JMAP coroutines against canned HTTP responses. No
//! network connection is made.

mod script;

use io_free::io::Io;
use io_http::coroutine::{Http, HttpOutput};
use io_jmap::rfc8620::{
    session::JmapSession,
    session_get::{JmapSessionGetError, jmap_session_get},
};
use secrecy::SecretString;
use url::Url;

use crate::script::*;

const IO: Io<Http> = Io::new();

const SESSION_JSON: &[u8] = br#"{
  "username": "user@example.com",
  "accounts": {
    "acc1": {
      "name": "Test Account",
      "isPersonal": true,
      "isReadOnly": false,
      "accountCapabilities": {}
    }
  },
  "primaryAccounts": {
    "urn:ietf:params:jmap:mail": "acc1"
  },
  "capabilities": {
    "urn:ietf:params:jmap:core": {},
    "urn:ietf:params:jmap:mail": {}
  },
  "apiUrl": "https://example.com/jmap/api/",
  "downloadUrl": "https://example.com/jmap/download/{accountId}/{blobId}/{name}?accept={type}",
  "uploadUrl": "https://example.com/jmap/upload/{accountId}/",
  "eventSourceUrl": "https://example.com/jmap/eventsource/?types={types}&closeafter={closeafter}&ping={ping}",
  "state": "s1"
}"#;

fn run_session_get(reply: HttpOutput<'static>) -> Result<JmapSession, JmapSessionGetError> {
    let token = SecretString::from("Bearer test-token");
    let url = Url::parse("http://example.com/jmap/session/").unwrap();
    run(jmap_session_get(IO, &token, &url), reply)
}

#[test]
fn session_get_200() {
    let session = run_session_get(send(200, SESSION_JSON)).unwrap();

    assert_eq!(session.username, "user@example.com");
    assert_eq!(
        session.primary_account_id_for("urn:ietf:params:jmap:mail"),
        "acc1"
    );
}

#[test]
fn session_get_401() {
    let err = run_session_get(send(401, b"{}")).unwrap_err();
    assert!(err.to_string().contains("401"));
}

#[test]
fn session_get_invalid_json() {
    let err = run_session_get(send(200, b"not-json")).unwrap_err();
    assert!(matches!(err, JmapSessionGetError::ParseSession(_)));
}

/// A redirect to another origin is not followed: the credential would go
/// there.
#[test]
fn session_get_redirect() {
    let location = "http://api.example.com/jmap/session/";
    let reply = send_with(301, &[("Location", location)]);

    match run_session_get(reply) {
        Err(JmapSessionGetError::UnexpectedRedirect(url)) => {
            assert_eq!(url.as_str(), location);
        }
        other => panic!("unexpected result: {other:?}"),
    }
}
