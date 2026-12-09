//! # Thread/get
//!
//! JMAP `Thread/get` coroutine (RFC 8621 §3.3): the generic [`jmap_get`]
//! with the JMAP-Mail capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::client::{JmapClientState, JmapRun};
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
//! let out = app.jmap_thread_get(&mut state, vec!["t1".into()]).unwrap();
//!
//! println!("{} threads", out.threads.len());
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
    rfc8621::{JMAP_MAIL_CAPABILITY, thread::JmapThread},
};

/// Failure causes during a JMAP `Thread/get` flow.
#[derive(Debug)]
pub enum JmapThreadGetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The inner generic get coroutine failed.
    Get(JmapGetError),
}

impl fmt::Display for JmapThreadGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Thread/get failed"),
            Self::Get(..) => f.write_str("JMAP Thread/get failed"),
        }
    }
}

impl Error for JmapThreadGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Get(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapThreadGetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapGetError> for JmapThreadGetError {
    fn from(err: JmapGetError) -> Self {
        Self::Get(err)
    }
}

/// Successful output of [`jmap_thread_get`].
#[derive(Clone, Debug)]
pub struct JmapThreadGetOutput {
    /// The fetched threads.
    pub threads: Vec<JmapThread>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
    /// The new server state after the call.
    pub new_state: String,
}

/// Fetches the threads of the given ids (`Thread/get`).
pub async fn jmap_thread_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    ids: Vec<String>,
) -> Result<JmapThreadGetOutput, JmapThreadGetError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let get = jmap_get(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "Thread/get",
        vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()],
        JmapGetOptions {
            ids: Some(ids),
            properties: None,
        },
    );

    let JmapGetOutput {
        list,
        not_found,
        state,
    } = get.await?;

    Ok(JmapThreadGetOutput {
        threads: list,
        not_found,
        new_state: state,
    })
}
