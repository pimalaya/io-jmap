//! # Send
//!
//! The send of an uploaded message (RFC 8621 section 7): imported into
//! the drafts mailbox flagged `$draft` (`Email/import`), submitted under
//! an identity (`EmailSubmission/set`), then moved to the sent mailbox
//! and flagged `$seen` once submitted (`onSuccessUpdateEmail`, RFC 8621
//! section 7.5). A refused submission destroys the draft the import made.
//!
//! The envelope is the server's, read off the message headers. What the
//! server leaves behind (a draft kept, a sent email not filed) is logged
//! as a warning, the send itself having succeeded or failed already.

use core::{error::Error, fmt};

use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec,
};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use log::warn;
use secrecy::SecretString;

use crate::{
    rfc8620::{
        error::{jmap_set_item_error_format, jmap_text_sanitize},
        session::JmapSession,
    },
    rfc8621::{
        email::{
            import::{
                JmapEmailImportArgs, JmapEmailImportError, JmapEmailImportItemError,
                JmapEmailImported, jmap_email_import,
            },
            set::{JmapEmailPatch, JmapEmailSetArgs, jmap_email_set},
        },
        email_submission::{
            JmapEmailSubmissionSetItemError,
            set::{
                JmapEmailSubmissionCreate, JmapEmailSubmissionSetArgs, JmapEmailSubmissionSetError,
                jmap_email_submission_set,
            },
        },
    },
};

/// The creation id of the email a send imports, and of its submission.
const OUTGOING: &str = "outgoing";

/// What a send submits: the uploaded message, the identity sending it,
/// the drafts mailbox it is staged in and the sent mailbox it moves to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JmapEmailSendParams {
    /// The blob of the uploaded message.
    pub blob_id: String,
    /// The identity the submission is sent under.
    pub identity_id: String,
    /// The mailbox the email is imported into as a draft.
    pub drafts_id: String,
    /// The mailbox the email moves to once submitted, `None` leaving it in
    /// the drafts mailbox.
    pub sent_id: Option<String>,
}

/// Failure causes of [`jmap_email_send`].
#[derive(Debug)]
pub enum JmapEmailSendError {
    /// The `Email/import` request failed.
    Import(JmapEmailImportError),
    /// The server refused the import.
    ImportRefused(JmapEmailImportItemError),
    /// The import answer names the import neither created nor refused.
    ImportMissing,
    /// The import created an email without naming its id.
    ImportWithoutId,
    /// The `EmailSubmission/set` request failed.
    Submit(JmapEmailSubmissionSetError),
    /// The server refused the submission.
    Refused(JmapEmailSubmissionSetItemError),
}

impl fmt::Display for JmapEmailSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Import(err) => fmt::Display::fmt(err, f),
            Self::ImportRefused(err) => {
                let err = jmap_set_item_error_format(err);
                write!(f, "Import JMAP message error{err}")
            }
            Self::ImportMissing => f.write_str("Email/import did not create the imported email"),
            Self::ImportWithoutId => {
                f.write_str("Email/import response did not include an email id")
            }
            Self::Submit(err) => fmt::Display::fmt(err, f),
            Self::Refused(
                err @ JmapEmailSubmissionSetItemError::InvalidRecipients {
                    invalid_recipients, ..
                },
            ) => {
                f.write_str("JMAP server refused the recipients")?;
                if !invalid_recipients.is_empty() {
                    let recipients = jmap_text_sanitize(&invalid_recipients.join(", "));
                    write!(f, " {recipients}")?;
                }
                f.write_str(&jmap_set_item_error_format(err))
            }
            Self::Refused(err) => {
                let err = jmap_set_item_error_format(err);
                write!(f, "Submit JMAP message error{err}")
            }
        }
    }
}

impl Error for JmapEmailSendError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Import(err) => err.source(),
            Self::Submit(err) => err.source(),
            _ => None,
        }
    }
}

/// Imports the uploaded message as a draft, then submits it, filing it as
/// sent on success; returns the id of the email submitted.
///
/// An existing email (`alreadyExists`, RFC 8621 section 4.8) is submitted
/// instead. A refused submission destroys only the email the import made,
/// and the refusal is the result whatever the destroy does.
pub async fn jmap_email_send<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    params: JmapEmailSendParams,
) -> Result<String, JmapEmailSendError> {
    let imports = jmap_email_send_imports(params.blob_id, &params.drafts_id);
    let imported = jmap_email_import(io, session, http_auth, imports)
        .await
        .map_err(JmapEmailSendError::Import)?;

    let (email_id, created) = match imported.imported(OUTGOING) {
        JmapEmailImported::Created(Some(id)) => (id, true),
        JmapEmailImported::Existing(id) => (id, false),
        JmapEmailImported::Created(None) => return Err(JmapEmailSendError::ImportWithoutId),
        JmapEmailImported::Refused(err) => return Err(JmapEmailSendError::ImportRefused(err)),
        JmapEmailImported::Missing => return Err(JmapEmailSendError::ImportMissing),
    };

    let mut submissions = BTreeMap::new();
    submissions.insert(
        OUTGOING.to_string(),
        JmapEmailSubmissionCreate {
            identity_id: params.identity_id,
            email_id: email_id.clone(),
            envelope: None,
        },
    );

    let mut sent = JmapEmailPatch::default()
        .unset_keyword("$draft")
        .set_keyword("$seen");
    if let Some(sent_id) = params.sent_id {
        sent = sent
            .remove_from_mailbox(params.drafts_id)
            .add_to_mailbox(sent_id);
    }

    let args = JmapEmailSubmissionSetArgs {
        create: submissions,
        on_success_update_email: Some(BTreeMap::from([(format!("#{OUTGOING}"), sent)])),
        on_success_destroy_email: None,
    };
    let submission = jmap_email_submission_set(io, session, http_auth, args).await;

    let draft = jmap_text_sanitize(&email_id);

    let output = match submission {
        Ok(output) => output,
        Err(err) => {
            if created {
                warn!("send failed and may have gone out, the draft {draft} is kept");
            }
            return Err(JmapEmailSendError::Submit(err));
        }
    };

    if let Some((_, err)) = output.not_created.into_iter().next() {
        if created {
            let destroy = JmapEmailSetArgs {
                destroy: Some(vec![email_id.clone()]),
                ..Default::default()
            };

            match jmap_email_set(io, session, http_auth, destroy).await {
                Ok(set) => {
                    if let Some(err) = set.not_destroyed.get(&email_id) {
                        let err = jmap_set_item_error_format(err);
                        warn!("send refused, but the draft {draft} stays{err}");
                    }
                }
                Err(err) => {
                    let err = jmap_text_sanitize(&err.to_string());
                    warn!("send refused, but the draft {draft} stays: {err}");
                }
            }
        }

        return Err(JmapEmailSendError::Refused(err));
    }

    match output.email_set {
        Some(Err(err)) => {
            let err = jmap_text_sanitize(&err.to_string());
            warn!("message sent, but it stays a draft: {err}");
        }
        Some(Ok(set)) => {
            for err in set.not_updated.values() {
                let err = jmap_set_item_error_format(err);
                warn!("message sent, but it stays a draft{err}");
            }
        }
        None => {}
    }

    Ok(email_id)
}

/// The import of the blob `blob_id` into `drafts_id`, flagged `$draft`,
/// under [`OUTGOING`].
fn jmap_email_send_imports(
    blob_id: String,
    drafts_id: &str,
) -> BTreeMap<String, JmapEmailImportArgs> {
    let mailbox_ids = BTreeMap::from([(drafts_id.to_string(), true)]);
    let keywords = BTreeMap::from([(String::from("$draft"), true)]);

    BTreeMap::from([(
        OUTGOING.to_string(),
        JmapEmailImportArgs {
            blob_id,
            mailbox_ids,
            keywords: Some(keywords),
            received_at: None,
        },
    )])
}
