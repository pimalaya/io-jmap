//! JMAP `Thread/get` coroutine (RFC 8621 §3.3): the generic [`jmap_get`]
//! with the JMAP-Mail capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::client::{JmapClient, JmapClientStd};
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let out = client.thread_get(vec!["t1".into()]).unwrap();
//!
//! println!("{} threads", out.threads.len());
//! ```

use alloc::{string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use thiserror::Error;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        get::*,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc8621::{JMAP_MAIL_CAPABILITY, thread::JmapThread},
};

/// Failure causes during a JMAP `Thread/get` flow.
#[derive(Debug, Error)]
pub enum JmapThreadGetError {
    /// The session names no account to address the call to.
    #[error("JMAP Thread/get failed: {0}")]
    Account(#[from] JmapSessionAccountError),
    /// The inner generic get coroutine failed.
    #[error("JMAP Thread/get failed: {0}")]
    Get(#[from] JmapGetError),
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
