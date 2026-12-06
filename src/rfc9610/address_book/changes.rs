//! JMAP `AddressBook/changes` coroutine (RFC 9610 §2.2): wraps the generic
//! [`jmap_changes`] with the JMAP-Contacts capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClient, JmapClientStd},
//!     rfc9610::address_book::changes::JmapAddressBookChangesOptions,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let out = client
//!     .address_book_changes("s1", JmapAddressBookChangesOptions::default())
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
    rfc9610::JMAP_CONTACTS_CAPABILITY,
};

/// Failure causes during a JMAP `AddressBook/changes` flow.
#[derive(Debug, Error)]
pub enum JmapAddressBookChangesError {
    /// The session names no account to address the call to.
    #[error("JMAP AddressBook/changes failed: {0}")]
    Account(#[from] JmapSessionAccountError),
    /// The inner generic changes coroutine failed.
    #[error("JMAP AddressBook/changes failed: {0}")]
    Changes(#[from] JmapChangesError),
}

/// Options for [`jmap_address_book_changes`].
#[derive(Clone, Debug, Default)]
pub struct JmapAddressBookChangesOptions {
    /// Server-side cap on the number of changes returned.
    pub max_changes: Option<u64>,
}

/// Lists the address books changed since `since_state`
/// (`AddressBook/changes`).
pub async fn jmap_address_book_changes<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    since_state: impl Into<String>,
    opts: JmapAddressBookChangesOptions,
) -> Result<JmapChangesOutput, JmapAddressBookChangesError> {
    let account_id = String::from(session.account_for(JMAP_CONTACTS_CAPABILITY)?);

    let changes = jmap_changes(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "AddressBook/changes",
        vec![JMAP_CORE_CAPABILITY.into(), JMAP_CONTACTS_CAPABILITY.into()],
        since_state,
        JmapChangesOptions {
            max_changes: opts.max_changes,
        },
    );

    Ok(changes.await?)
}
