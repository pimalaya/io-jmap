//! JMAP `Email/changes` coroutine (RFC 8621 §4.3): the generic
//! [`jmap_changes`] with the JMAP-Mail capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClient, JmapClientStd},
//!     rfc8621::email::changes::JmapEmailChangesOptions,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let out = client
//!     .email_changes("s1", JmapEmailChangesOptions::default())
//!     .unwrap();
//!
//! println!("new state {}", out.new_state);
//! ```

use alloc::{string::String, vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use thiserror::Error;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        changes::*,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc8621::JMAP_MAIL_CAPABILITY,
};

/// Failure causes during a JMAP `Email/changes` flow.
#[derive(Debug, Error)]
pub enum JmapEmailChangesError {
    /// The session names no account to address the call to.
    #[error("JMAP Email/changes failed: {0}")]
    Account(#[from] JmapSessionAccountError),
    /// The inner generic changes coroutine failed.
    #[error("JMAP Email/changes failed: {0}")]
    Changes(#[from] JmapChangesError),
}

/// Options for [`jmap_email_changes`].
#[derive(Clone, Debug, Default)]
pub struct JmapEmailChangesOptions {
    /// Server-side cap on the number of changes returned.
    pub max_changes: Option<u64>,
}

/// Lists the emails changed since `since_state` (`Email/changes`).
pub async fn jmap_email_changes<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    since_state: impl Into<String>,
    opts: JmapEmailChangesOptions,
) -> Result<JmapChangesOutput, JmapEmailChangesError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let changes = jmap_changes(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "Email/changes",
        vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()],
        since_state,
        JmapChangesOptions {
            max_changes: opts.max_changes,
        },
    );

    Ok(changes.await?)
}
