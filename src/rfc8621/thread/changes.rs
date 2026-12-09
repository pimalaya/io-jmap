//! # Thread/changes
//!
//! JMAP `Thread/changes` coroutine (RFC 8621 §3.2): the generic
//! [`jmap_changes`] with the JMAP-Mail capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::thread::changes::JmapThreadChangesOptions,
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
//! let opts = JmapThreadChangesOptions::default();
//! let out = app
//!     .jmap_thread_changes(&mut state, "s1", opts)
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
    rfc8621::JMAP_MAIL_CAPABILITY,
};

/// Failure causes during a JMAP `Thread/changes` flow.
#[derive(Debug)]
pub enum JmapThreadChangesError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The inner generic changes coroutine failed.
    Changes(JmapChangesError),
}

impl fmt::Display for JmapThreadChangesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Thread/changes failed"),
            Self::Changes(..) => f.write_str("JMAP Thread/changes failed"),
        }
    }
}

impl Error for JmapThreadChangesError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Changes(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapThreadChangesError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapChangesError> for JmapThreadChangesError {
    fn from(err: JmapChangesError) -> Self {
        Self::Changes(err)
    }
}

/// Options for [`jmap_thread_changes`].
#[derive(Clone, Debug, Default)]
pub struct JmapThreadChangesOptions {
    /// Server-side cap on the number of changes returned.
    pub max_changes: Option<u64>,
}

/// Lists the threads changed since `since_state` (`Thread/changes`).
pub async fn jmap_thread_changes<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    since_state: impl Into<String>,
    opts: JmapThreadChangesOptions,
) -> Result<JmapChangesOutput, JmapThreadChangesError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let changes = jmap_changes(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "Thread/changes",
        vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()],
        since_state,
        JmapChangesOptions {
            max_changes: opts.max_changes,
        },
    );

    Ok(changes.await?)
}
