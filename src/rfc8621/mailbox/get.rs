//! # Mailbox/get
//!
//! JMAP `Mailbox/get` coroutine (RFC 8621 §2.5): the generic [`jmap_get`]
//! with the JMAP-Mail capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::mailbox::get::JmapMailboxGetOptions,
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
//! let opts = JmapMailboxGetOptions::default();
//! let out = app.jmap_mailbox_get(&mut state, opts).unwrap();
//!
//! println!("{} mailboxes", out.mailboxes.len());
//! ```

use core::{error::Error, fmt};

use alloc::{borrow::ToOwned, format, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        get::*,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        mailbox::{JmapMailbox, JmapMailboxProperty},
    },
};

/// Failure causes during a JMAP `Mailbox/get` flow.
#[derive(Debug)]
pub enum JmapMailboxGetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The inner generic get coroutine failed.
    Get(JmapGetError),
}

impl fmt::Display for JmapMailboxGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Mailbox/get failed"),
            Self::Get(..) => f.write_str("JMAP Mailbox/get failed"),
        }
    }
}

impl Error for JmapMailboxGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Get(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapMailboxGetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapGetError> for JmapMailboxGetError {
    fn from(err: JmapGetError) -> Self {
        Self::Get(err)
    }
}

/// Options for [`jmap_mailbox_get`].
#[derive(Clone, Debug, Default)]
pub struct JmapMailboxGetOptions {
    /// Restrict the fetch to these mailbox IDs; `None` fetches all.
    pub ids: Option<Vec<String>>,
    /// Restrict the returned properties; `None` returns all.
    pub properties: Option<Vec<JmapMailboxProperty>>,
}

/// Successful output of [`jmap_mailbox_get`].
#[derive(Clone, Debug)]
pub struct JmapMailboxGetOutput {
    /// The fetched mailboxes.
    pub mailboxes: Vec<JmapMailbox>,
    /// The returned objects that did not deserialize.
    pub unparsed: Vec<JmapUnparsed>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
    /// The new server state after the call.
    pub new_state: String,
}

/// Fetches mailboxes (`Mailbox/get`).
pub async fn jmap_mailbox_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapMailboxGetOptions,
) -> Result<JmapMailboxGetOutput, JmapMailboxGetError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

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

    let get = jmap_get::<_, JmapGetItem<JmapMailbox>>(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "Mailbox/get",
        vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()],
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
    let (mailboxes, unparsed) = split_unparsed(list);

    Ok(JmapMailboxGetOutput {
        mailboxes,
        unparsed,
        not_found,
        new_state: state,
    })
}
