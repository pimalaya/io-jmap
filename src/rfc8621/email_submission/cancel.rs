//! JMAP `EmailSubmission/set` cancel coroutine (RFC 8621 §7.5): patches
//! `undoStatus: "canceled"` on each pending submission id.  Submissions not in
//! `pending` state surface in `notUpdated`.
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
//! let out = client.email_submission_cancel(vec!["s1".into()]).unwrap();
//!
//! println!("{} submissions canceled", out.updated.len());
//! ```

use alloc::{boxed::Box, collections::BTreeMap, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::Serialize;
use serde_json::value::RawValue;
use thiserror::Error;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        error::JmapMethodError,
        send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
        session::{JmapSession, JmapSessionAccountError},
        set::SetResponse,
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email_submission::{
            JMAP_SUBMISSION_CAPABILITY, JmapEmailSubmission, JmapEmailSubmissionSetItemError,
            JmapUndoStatus,
        },
    },
};

/// Patch object for `EmailSubmission/set` update.
///
/// Only `undoStatus` can be updated (to `"canceled"`).
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapEmailSubmissionUpdate {
    /// The new undo status.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_status: Option<JmapUndoStatus>,
}

/// Failure causes during a JMAP `EmailSubmission/set` cancel flow.
#[derive(Debug, Error)]
pub enum JmapEmailSubmissionCancelError {
    /// The session names no account to address the call to.
    #[error("JMAP EmailSubmission/set (cancel) failed: {0}")]
    Account(#[from] JmapSessionAccountError),
    /// The response carried no method response.
    #[error("JMAP EmailSubmission/set (cancel) failed: missing response in method_responses")]
    MissingResponse,
    /// The inner send coroutine failed.
    #[error("JMAP EmailSubmission/set (cancel) failed: {0}")]
    Send(#[from] JmapSendError),
    /// The method arguments could not be serialized.
    #[error("JMAP EmailSubmission/set (cancel) failed: serialize args: {0}")]
    SerializeArgs(#[source] serde_json::Error),
    /// The method response could not be parsed.
    #[error("JMAP EmailSubmission/set (cancel) failed: parse response: {0}")]
    ParseResponse(#[source] serde_json::Error),
    /// The server returned a method-level error.
    #[error("JMAP EmailSubmission/set (cancel) failed: {0}")]
    Method(#[from] JmapMethodError),
}

jmap_call_error!(JmapEmailSubmissionCancelError);

/// Successful output of [`jmap_email_submission_cancel`].
#[derive(Clone, Debug)]
pub struct JmapEmailSubmissionCancelOutput {
    /// The new server state after the call.
    pub new_state: String,
    /// The updated submissions, keyed by id.
    pub updated: BTreeMap<String, Option<JmapEmailSubmission>>,
    /// The failed updates, keyed by id.
    pub not_updated: BTreeMap<String, JmapEmailSubmissionSetItemError>,
}

/// Cancels the pending email submissions of the given `ids`
/// (`EmailSubmission/set` with `undoStatus: "canceled"`).
pub async fn jmap_email_submission_cancel<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    ids: Vec<String>,
) -> Result<JmapEmailSubmissionCancelOutput, JmapEmailSubmissionCancelError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let update = ids
        .into_iter()
        .map(|id| {
            (
                id,
                JmapEmailSubmissionUpdate {
                    undo_status: Some(JmapUndoStatus::Canceled),
                },
            )
        })
        .collect();

    let using = vec![
        JMAP_CORE_CAPABILITY.into(),
        JMAP_MAIL_CAPABILITY.into(),
        JMAP_SUBMISSION_CAPABILITY.into(),
    ];
    let args = CancelEmailSubmissionsArgs { account_id, update };
    let request = jmap_request_one("EmailSubmission/set", using, &args)
        .map_err(JmapEmailSubmissionCancelError::SerializeArgs)?;

    let args: Box<RawValue> = jmap_send_one(io, http_auth, &session.api_url, &request).await?;
    let r: SetResponse<JmapEmailSubmission, JmapEmailSubmissionSetItemError> =
        serde_json::from_str(args.get()).map_err(JmapEmailSubmissionCancelError::ParseResponse)?;

    Ok(JmapEmailSubmissionCancelOutput {
        new_state: r.new_state.unwrap_or_default(),
        updated: r.updated.unwrap_or_default(),
        not_updated: r.not_updated.unwrap_or_default(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CancelEmailSubmissionsArgs {
    account_id: String,
    update: BTreeMap<String, JmapEmailSubmissionUpdate>,
}
