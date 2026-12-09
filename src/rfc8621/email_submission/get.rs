//! # EmailSubmission/get
//!
//! JMAP `EmailSubmission/get` coroutine (RFC 8621 §7.2): the generic
//! [`jmap_get`] with the Submission capability.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::email_submission::get::JmapEmailSubmissionGetOptions,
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
//! let opts = JmapEmailSubmissionGetOptions::default();
//! let out = app
//!     .jmap_email_submission_get(&mut state, opts)
//!     .unwrap();
//!
//! println!("{} submissions", out.submissions.len());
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
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email_submission::{JMAP_SUBMISSION_CAPABILITY, JmapEmailSubmission},
    },
};

/// Failure causes during a JMAP `EmailSubmission/get` flow.
#[derive(Debug)]
pub enum JmapEmailSubmissionGetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The inner generic get coroutine failed.
    Get(JmapGetError),
}

impl fmt::Display for JmapEmailSubmissionGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP EmailSubmission/get failed"),
            Self::Get(..) => f.write_str("JMAP EmailSubmission/get failed"),
        }
    }
}

impl Error for JmapEmailSubmissionGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Get(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapEmailSubmissionGetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapGetError> for JmapEmailSubmissionGetError {
    fn from(err: JmapGetError) -> Self {
        Self::Get(err)
    }
}

/// Options for [`jmap_email_submission_get`].
#[derive(Clone, Debug, Default)]
pub struct JmapEmailSubmissionGetOptions {
    /// Restrict the fetch to these submission IDs; `None` fetches all.
    pub ids: Option<Vec<String>>,
}

/// Successful output of [`jmap_email_submission_get`].
#[derive(Clone, Debug)]
pub struct JmapEmailSubmissionGetOutput {
    /// The fetched email submissions.
    pub submissions: Vec<JmapEmailSubmission>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
    /// The new server state after the call.
    pub new_state: String,
}

/// Fetches email submissions (`EmailSubmission/get`).
pub async fn jmap_email_submission_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapEmailSubmissionGetOptions,
) -> Result<JmapEmailSubmissionGetOutput, JmapEmailSubmissionGetError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let get = jmap_get(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "EmailSubmission/get",
        vec![
            JMAP_CORE_CAPABILITY.into(),
            JMAP_MAIL_CAPABILITY.into(),
            JMAP_SUBMISSION_CAPABILITY.into(),
        ],
        JmapGetOptions {
            ids: opts.ids,
            properties: None,
        },
    );

    let JmapGetOutput {
        list,
        not_found,
        state,
    } = get.await?;

    Ok(JmapEmailSubmissionGetOutput {
        submissions: list,
        not_found,
        new_state: state,
    })
}
