//! JMAP `EmailSubmission/get` coroutine (RFC 8621 §7.2): the generic
//! [`jmap_get`] with the Submission capability.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClient, JmapClientStd},
//!     rfc8621::email_submission::get::JmapEmailSubmissionGetOptions,
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let out = client
//!     .email_submission_get(JmapEmailSubmissionGetOptions::default())
//!     .unwrap();
//!
//! println!("{} submissions", out.submissions.len());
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
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email_submission::{JMAP_SUBMISSION_CAPABILITY, JmapEmailSubmission},
    },
};

/// Failure causes during a JMAP `EmailSubmission/get` flow.
#[derive(Debug, Error)]
pub enum JmapEmailSubmissionGetError {
    /// The session names no account to address the call to.
    #[error("JMAP EmailSubmission/get failed: {0}")]
    Account(#[from] JmapSessionAccountError),
    /// The inner generic get coroutine failed.
    #[error("JMAP EmailSubmission/get failed: {0}")]
    Get(#[from] JmapGetError),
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
