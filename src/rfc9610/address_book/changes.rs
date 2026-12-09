//! # AddressBook/changes
//!
//! JMAP `AddressBook/changes` coroutine (RFC 9610 §2.2): wraps the generic
//! [`jmap_changes`] with the JMAP-Contacts capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc9610::address_book::changes::JmapAddressBookChangesOptions,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! # use io_free_hosts::net::view::NetView;
//! # io_free::app! {
//! #     net: io_free_hosts::net::std;
//! #     env: io_free_hosts::env::std;
//! # }
//! # struct Config(std::sync::Arc<NetView>);
//! # impl AsRef<std::sync::Arc<NetView>> for Config {
//! #     fn as_ref(&self) -> &std::sync::Arc<NetView> {
//! #         &self.0
//! #     }
//! # }
//! # let config = Config(std::sync::Arc::new(NetView::default()));
//! let mut app = App::new(&config);
//! let mut state = JmapClientState::new(auth);
//! app.jmap_session_get(&mut state, &url).unwrap();
//! let opts = JmapAddressBookChangesOptions::default();
//! let out = app
//!     .jmap_address_book_changes(&mut state, "s1", opts)
//!     .unwrap();
//!
//! println!("new state {}", out.new_state);
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        changes::*,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc9610::JMAP_CONTACTS_CAPABILITY,
};

/// Failure causes during a JMAP `AddressBook/changes` flow.
#[derive(Debug)]
pub enum JmapAddressBookChangesError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The inner generic changes coroutine failed.
    Changes(JmapChangesError),
}

impl fmt::Display for JmapAddressBookChangesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP AddressBook/changes failed"),
            Self::Changes(..) => f.write_str("JMAP AddressBook/changes failed"),
        }
    }
}

impl Error for JmapAddressBookChangesError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Changes(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapAddressBookChangesError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapChangesError> for JmapAddressBookChangesError {
    fn from(err: JmapChangesError) -> Self {
        Self::Changes(err)
    }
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
