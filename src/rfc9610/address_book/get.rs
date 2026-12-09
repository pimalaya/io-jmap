//! # AddressBook/get
//!
//! JMAP `AddressBook/get` coroutine (RFC 9610 §2.1): wraps the generic
//! [`jmap_get`] with the JMAP-Contacts capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc9610::address_book::get::JmapAddressBookGetOptions,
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
//! let out = app
//!     .jmap_address_book_get(&mut state, JmapAddressBookGetOptions::default())
//!     .unwrap();
//!
//! println!("{} address books", out.address_books.len());
//! ```

use core::{error::Error, fmt};

use alloc::{borrow::ToOwned, format, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::Serialize;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        get::*,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc9610::{JMAP_CONTACTS_CAPABILITY, address_book::JmapAddressBook},
};

/// Failure causes during a JMAP `AddressBook/get` flow.
#[derive(Debug)]
pub enum JmapAddressBookGetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The inner generic get coroutine failed.
    Get(JmapGetError),
}

impl fmt::Display for JmapAddressBookGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP AddressBook/get failed"),
            Self::Get(..) => f.write_str("JMAP AddressBook/get failed"),
        }
    }
}

impl Error for JmapAddressBookGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Get(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapAddressBookGetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapGetError> for JmapAddressBookGetError {
    fn from(err: JmapGetError) -> Self {
        Self::Get(err)
    }
}

/// [`JmapAddressBook`] properties requestable in `AddressBook/get`
/// (RFC 9610 §2).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum JmapAddressBookProperty {
    /// The `id` property.
    Id,
    /// The `name` property.
    Name,
    /// The `description` property.
    Description,
    /// The `sortOrder` property.
    SortOrder,
    /// The `isDefault` property.
    IsDefault,
    /// The `isSubscribed` property.
    IsSubscribed,
    /// The `shareWith` property.
    ShareWith,
    /// The `myRights` property.
    MyRights,
}

/// Options for [`jmap_address_book_get`].
#[derive(Clone, Debug, Default)]
pub struct JmapAddressBookGetOptions {
    /// Restrict the fetch to these AddressBook IDs; `None` fetches all.
    pub ids: Option<Vec<String>>,
    /// Restrict the returned properties; `None` returns all.
    pub properties: Option<Vec<JmapAddressBookProperty>>,
}

/// Successful output of [`jmap_address_book_get`].
#[derive(Clone, Debug)]
pub struct JmapAddressBookGetOutput {
    /// The fetched address books.
    pub address_books: Vec<JmapAddressBook>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
    /// The new server state after the call.
    pub new_state: String,
}

/// Fetches address books (`AddressBook/get`).
pub async fn jmap_address_book_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapAddressBookGetOptions,
) -> Result<JmapAddressBookGetOutput, JmapAddressBookGetError> {
    let account_id = String::from(session.account_for(JMAP_CONTACTS_CAPABILITY)?);

    let props = opts.properties.map(|ps| {
        ps.iter()
            .map(|p| {
                serde_json::to_value(p)
                    .ok()
                    .and_then(|v| v.as_str().map(str::to_owned))
                    .unwrap_or_else(|| format!("{p:?}"))
            })
            .collect()
    });

    let get = jmap_get::<_, JmapAddressBook>(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "AddressBook/get",
        vec![JMAP_CORE_CAPABILITY.into(), JMAP_CONTACTS_CAPABILITY.into()],
        JmapGetOptions {
            ids: opts.ids,
            properties: props,
        },
    );

    let JmapGetOutput {
        list,
        not_found,
        state,
    } = get.await?;

    Ok(JmapAddressBookGetOutput {
        address_books: list,
        not_found,
        new_state: state,
    })
}
