//! # ContactCard/get
//!
//! JMAP `ContactCard/get` coroutine (RFC 9610 §3.1): wraps the generic
//! [`jmap_get`] with the JMAP-Contacts capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc9610::contact_card::get::JmapContactCardGetOptions,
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
//!     .jmap_contact_card_get(&mut state, JmapContactCardGetOptions::default())
//!     .unwrap();
//!
//! println!("{} cards", out.cards.len());
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        get::*,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc9610::{JMAP_CONTACTS_CAPABILITY, contact_card::JmapContactCard},
};

/// Failure causes during a JMAP `ContactCard/get` flow.
#[derive(Debug)]
pub enum JmapContactCardGetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The inner generic get coroutine failed.
    Get(JmapGetError),
}

impl fmt::Display for JmapContactCardGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP ContactCard/get failed"),
            Self::Get(..) => f.write_str("JMAP ContactCard/get failed"),
        }
    }
}

impl Error for JmapContactCardGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Get(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapContactCardGetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapGetError> for JmapContactCardGetError {
    fn from(err: JmapGetError) -> Self {
        Self::Get(err)
    }
}

/// Options for [`jmap_contact_card_get`].
#[derive(Clone, Debug, Default)]
pub struct JmapContactCardGetOptions {
    /// Restrict the fetch to these ContactCard IDs; `None` fetches all.
    pub ids: Option<Vec<String>>,
    /// Restrict the returned properties (JSContact property names plus `id`
    /// and `addressBookIds`); `None` returns all.
    pub properties: Option<Vec<String>>,
}

/// Successful output of [`jmap_contact_card_get`].
#[derive(Clone, Debug)]
pub struct JmapContactCardGetOutput {
    /// The fetched contact cards.
    pub cards: Vec<JmapContactCard>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
    /// The new server state after the call.
    pub new_state: String,
}

/// Fetches contact cards (`ContactCard/get`).
pub async fn jmap_contact_card_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapContactCardGetOptions,
) -> Result<JmapContactCardGetOutput, JmapContactCardGetError> {
    let account_id = String::from(session.account_for(JMAP_CONTACTS_CAPABILITY)?);

    let get = jmap_get::<_, JmapContactCard>(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "ContactCard/get",
        vec![JMAP_CORE_CAPABILITY.into(), JMAP_CONTACTS_CAPABILITY.into()],
        JmapGetOptions {
            ids: opts.ids,
            properties: opts.properties,
        },
    );

    let JmapGetOutput {
        list,
        not_found,
        state,
    } = get.await?;

    Ok(JmapContactCardGetOutput {
        cards: list,
        not_found,
        new_state: state,
    })
}
