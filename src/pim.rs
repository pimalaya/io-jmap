//! # PIM
//!
//! JMAP as a backend of io-pim's contract: [`JmapPimConfig`] lists the
//! mailboxes and the envelopes of an account, searches them, reads a
//! message, adds one to a mailbox and submits one, copies, moves and
//! deletes messages, writes the flags of messages, reads and changes the
//! auto-reply, on the [`JmapClientState`] its caller lends: the session
//! resource and the HTTP connections.
//!
//! With the `vcard` feature it also serves the address books of the
//! account and their cards, with the `ical` feature its calendars and
//! their events; without one, it refuses the capabilities of its domain.
//!
//! One session serves the three, and the account may have one of them
//! alone: each capability asks the session for the account of its own
//! domain when it runs, so opening one requires none. A caller wanting the
//! calendars refuses a session without any with
//! `jmap_pim_calendars_check`, as each calendar capability does first.
//!
//! It declares what it serves, each capability with its level and its
//! note (io-pim's `PimCapabilities`). It opens the session by reading the
//! session resource with the secret given in clear, and closes it by
//! closing its connections (`PimSessionOpen`); the HTTP layer reconnecting
//! itself, the session is never lost. It watches collections for io-pim's
//! `pim_watch` ([`watch`]).

#[cfg(feature = "ical")]
mod calendar;
#[cfg(any(feature = "ical", feature = "vcard"))]
mod collection;
#[cfg(feature = "vcard")]
mod contact;
#[cfg(test)]
mod hand;
#[cfg(feature = "ical")]
mod jscalendar;
pub mod watch;

use core::{error::Error, iter};

use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    sync::Arc,
    vec,
    vec::Vec,
};

use base64_codec::codec::Base64Codec;
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, TimeDelta, Utc};
use io_free::{buffer::Handle, io::Io};
use io_http::coroutine::Http;
use io_net::{NetIo, connect::NetProfile};
use io_pim::{
    capability::{
        PimCapabilities, PimCapability as C, PimSearchOption as O,
        PimSupport::{self, Full, None as Not, Partial, Server},
    },
    error::{PimError, PimErrorCode, Result},
    mail::{
        envelope::{
            PimAddress, PimEnvelope, PimEnvelopeList, PimEnvelopeListParams, PimEnvelopes,
            pim_envelopes_page,
        },
        flag::{
            PimFlag, PimFlagIana, PimFlagOp, PimFlagWrite, PimFlagWriteParams, PimFlagged,
            pim_flags,
        },
        header::pim_message_id,
        mailbox::{
            PimMailbox, PimMailboxCreate, PimMailboxCreateParams, PimMailboxCreated,
            PimMailboxDelete, PimMailboxDeleteParams, PimMailboxDeleted, PimMailboxList,
            PimMailboxListParams, PimMailboxRename, PimMailboxRenameParams, PimMailboxRenamed,
            PimMailboxRole, PimMailboxes, pim_mailbox_duplicate, pim_mailbox_resolve,
            pim_mailbox_role,
        },
        message::{
            PimDeletion, PimMessage, PimMessageAdd, PimMessageAddParams, PimMessageAdded,
            PimMessageCopy, PimMessageCopyParams, PimMessageGet, PimMessageGetParams,
            PimMessageMove, PimMessageTrash, PimMessagesDeleted, PimMessagesDone, PimSubmit,
            PimSubmitOutput, PimSubmitParams, pim_message_missing,
        },
        search::{
            PimEnvelopeSearch, PimEnvelopeSearchParams, PimSearchDay, PimSearchFilter,
            PimSearchSortKey, PimSearchText,
        },
        vacation::{
            PimVacation, PimVacationGet, PimVacationGetParams, PimVacationSet,
            PimVacationSetParams, pim_vacation_date,
        },
    },
    session::{PimBackend, PimSession, PimSessionOpen},
};
use secrecy::{ExposeSecret, SecretString};
use url::Url;

#[cfg(feature = "ical")]
use crate::{calendars::JMAP_CALENDARS_CAPABILITY, rfc8620::session::JmapSession};
use crate::{
    client::{JmapClientState, error::JmapClientError},
    rfc8620::{
        blob_download::{JmapBlobDownloadError, jmap_blob_download},
        blob_upload::{JmapBlobUploadError, jmap_blob_upload},
        error::{
            JmapMethodError, JmapSetItemError, jmap_set_item_error_format, jmap_text_sanitize,
        },
        filter::JmapFilter,
        get::JmapUnparsed,
        query::jmap_query_page_follows,
        send::JmapSendError,
        session_get::{JmapSessionGetError, jmap_session_get},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email::{
            JmapEmail, JmapEmailAddress, JmapEmailProperty,
            get::{JmapEmailGetOptions, jmap_email_get},
            import::{JmapEmailImportArgs, JmapEmailImported, jmap_email_import},
            query::{
                JmapEmailComparator, JmapEmailFilter, JmapEmailQueryOptions, JmapEmailSortProperty,
                jmap_email_query,
            },
            set::{JmapEmailSetArgs, jmap_email_set},
        },
        email_submission::{
            JMAP_SUBMISSION_CAPABILITY, JmapEmailSubmissionSetItemError,
            send::{JmapEmailSendError, JmapEmailSendParams, jmap_email_send},
        },
        identity::get::jmap_identity_get,
        mailbox::{
            JmapMailbox, JmapMailboxRole,
            get::jmap_mailbox_get,
            set::{
                JmapMailboxCreate, JmapMailboxSetArgs, JmapMailboxSetOutput, JmapMailboxUpdate,
                jmap_mailbox_set,
            },
        },
        vacation_response::{
            JMAP_VACATION_RESPONSE_CAPABILITY,
            get::jmap_vacation_response_get,
            set::{JmapVacationResponseUpdate, jmap_vacation_response_set},
        },
    },
};

/// The vocabulary the coroutines run with inside the HTTP layer.
const HTTP: Io<Http> = Io::new();

/// What a version compared in a request of its own leaves open.
#[cfg(any(feature = "ical", feature = "vcard"))]
const DIGEST: &str = "compared before the write, not by the server";

/// What a CalendarEvent holds.
#[cfg(feature = "ical")]
const EVENT: &str = "an event alone, its contents holding one `UID`";

/// Where the text clauses differ.
const TEXT: &str = "text as the server defines it, often a substring";

/// Where the date clauses differ.
const DATE: &str = "received date under `or` or `not`, not `Date:`";

/// The `Email/get` properties of an envelope.
const ENVELOPE_PROPERTIES: [JmapEmailProperty; 10] = [
    JmapEmailProperty::Id,
    JmapEmailProperty::Keywords,
    JmapEmailProperty::Subject,
    JmapEmailProperty::From,
    JmapEmailProperty::To,
    JmapEmailProperty::SentAt,
    JmapEmailProperty::Size,
    JmapEmailProperty::HasAttachment,
    JmapEmailProperty::MessageId,
    JmapEmailProperty::InReplyTo,
];

/// The JMAP account: the session resource, the protocols an `https`
/// connection offers through ALPN, how every request authenticates, and
/// the identity, drafts and sent mailboxes a send goes through, each
/// looked up when not given. It serves the capabilities on the session its
/// caller lends, on which the caller may also run any JMAP command.
pub struct JmapPimConfig {
    /// The session resource.
    pub server: Url,
    /// The protocols an `https` connection offers through ALPN.
    pub alpn: Vec<String>,
    /// How every request authenticates.
    pub auth: JmapPimAuth,
    /// The identity a send goes under.
    pub identity_id: Option<String>,
    /// The mailbox a send is staged in.
    pub drafts_mailbox_id: Option<String>,
    /// The mailbox a send moves to.
    pub sent_mailbox_id: Option<String>,
    /// The network settings (TLS, proxy) every request connects with, as
    /// the application numbers them in its net module: the session opened
    /// carries it ([`JmapClientState::profile`]), so the session read, the
    /// method calls and the blob transfers all connect with it.
    pub profile: NetProfile,
}

/// The `Authorization` header of every request, built from the secret
/// given in clear when the session opens: the secret sent as is, an OAuth
/// 2.0 bearer token (RFC 6750), or HTTP Basic (RFC 7617).
pub enum JmapPimAuth {
    /// The secret sent as is.
    Header,
    /// The secret as an OAuth 2.0 bearer token.
    Bearer,
    /// HTTP Basic credentials, the secret as the password.
    Basic {
        /// The user name.
        username: String,
    },
}

impl JmapPimAuth {
    /// The header value of `secret`, empty when none is given.
    fn header(&self, secret: Option<SecretString>) -> SecretString {
        let secret = secret.unwrap_or_else(|| SecretString::from(""));
        match self {
            Self::Header => secret,
            Self::Bearer => format!("Bearer {}", secret.expose_secret()).into(),
            Self::Basic { username } => {
                let creds = format!("{username}:{}", secret.expose_secret());
                let mut encoded = Vec::new();
                Base64Codec::default().encode_vec(creds.as_bytes(), &mut encoded);
                format!("Basic {}", String::from_utf8_lossy(&encoded)).into()
            }
        }
    }
}

/// Every mailbox (`Mailbox/get`), in the server's order, and each object
/// that does not deserialize.
async fn mailboxes<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
) -> Result<(Vec<JmapMailbox>, Vec<JmapUnparsed>)> {
    let (session, auth) = state.context().map_err(failed)?;
    let get = jmap_mailbox_get(HTTP, &session, &auth, Default::default());
    let output = state.run(io, get).await.map_err(failed)?;
    Ok((output.mailboxes, output.unparsed))
}

/// The mailboxes the session keeps, listed when it keeps none: a mailbox
/// made elsewhere since is not among them. [`mailbox_set`] empties them.
async fn mailboxes_kept<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
) -> Result<&[JmapMailbox]> {
    if state.mailboxes.is_none() {
        state.mailboxes = Some(mailboxes(io, state).await?.0);
    }

    Ok(state.mailboxes.as_deref().unwrap_or_default())
}

/// Creates, updates and destroys mailboxes (`Mailbox/set`).
async fn mailbox_set<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    args: JmapMailboxSetArgs,
) -> Result<JmapMailboxSetOutput> {
    let (session, auth) = state.context().map_err(failed)?;
    let set = jmap_mailbox_set(HTTP, &session, &auth, args);
    state.mailboxes = None;
    state.run(io, set).await.map_err(failed)
}

/// The id of the mailbox the session keeps under the id `mailbox`, else
/// the name, else the role; `mailbox-not-found` when none is, an error
/// naming the ids when several carry the name or the role.
async fn resolve<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    mailbox: &str,
) -> Result<String> {
    let listed = mailboxes_kept(io, state)
        .await?
        .iter()
        .filter_map(|m| Some((m.id.as_deref()?, m.name.as_deref(), role(m))));
    let text = format!("Mailbox `{mailbox}` not found");
    let not_found = || PimError::new(PimErrorCode::MailboxNotFound, text);
    pim_mailbox_resolve(mailbox, listed)?.ok_or_else(not_found)
}

/// The emails of `ids` the mailbox of id `mailbox` holds, each with the
/// mailboxes holding it, as an `Email/get` tells, JMAP ids naming emails
/// account-wide; beside the error of each other id, unreadable when its
/// object does not deserialize, else not found.
async fn held<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    mailbox: &str,
    ids: &[&str],
) -> Result<(Held, Vec<(Option<String>, PimError)>)> {
    if ids.is_empty() {
        return Ok((Held::new(), Vec::new()));
    }

    let (session, auth) = state.context().map_err(failed)?;
    let opts = JmapEmailGetOptions {
        properties: Some(vec![JmapEmailProperty::Id, JmapEmailProperty::MailboxIds]),
        ..Default::default()
    };
    let asked = Vec::from_iter(ids.iter().map(ToString::to_string));
    let get = jmap_email_get(HTTP, &session, &auth, asked, opts);
    let output = state.run(io, get).await.map_err(failed)?;
    let found = Held::from_iter(output.emails.into_iter().filter_map(|email| {
        let mailboxes = email.mailbox_ids.unwrap_or_default();
        let holds = mailboxes.get(mailbox).copied().unwrap_or(false);
        holds.then_some((email.id?, mailboxes))
    }));

    let mut unread = unreadable(output.unparsed, PimErrorCode::MessageUnreadable);
    let mut errors = Vec::new();
    for id in ids.iter().filter(|id| !found.contains_key(**id)) {
        match unread
            .iter()
            .position(|(other, _)| other.as_deref() == Some(id))
        {
            Some(place) => errors.push(unread.swap_remove(place)),
            None => errors.push(pim_message_missing(id)),
        }
    }

    Ok((found, errors))
}

/// Writes `args` (`Email/set`), the `errors` met before it first: how many
/// emails it updated or destroyed, beside the error of each one it
/// refused, a SetError coded by its type, `notFound` as not found.
async fn email_set<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    args: JmapEmailSetArgs,
    mut errors: Vec<(Option<String>, PimError)>,
) -> Result<PimMessagesDone> {
    let (session, auth) = state.context().map_err(failed)?;
    let set = jmap_email_set(HTTP, &session, &auth, args);
    let set = state.run(io, set).await.map_err(failed)?;
    let refused = set.not_updated.iter().chain(&set.not_destroyed);
    errors.extend(refused.map(|(id, refusal)| {
        let code = match refusal.type_name() {
            "notFound" => PimErrorCode::MessageNotFound,
            _ => JmapPimConfig::set_error_code(refusal),
        };
        let text = jmap_set_item_error_format(refusal);
        let mut err = PimError::new(code, format!("JMAP server refused the write{text}"));
        err.sources.push(jmap_text_sanitize(refusal.type_name()));
        (Some(id.clone()), err)
    }));

    let count = set.updated.len() + set.destroyed.len();
    Ok(PimMessagesDone { count, errors })
}

/// Refused under `unsupported` when the session does not advertise the
/// auto-reply (RFC 8621 section 8).
fn vacation_supported(state: &JmapClientState) -> Result<()> {
    let capabilities = state.session.as_ref().map(|session| &session.capabilities);
    if !capabilities.is_some_and(|c| c.contains_key(JMAP_VACATION_RESPONSE_CAPABILITY)) {
        let text = "Cannot `vacation` over jmap: the server does not advertise \
            `urn:ietf:params:jmap:vacationresponse`";
        return Err(PimError::new(PimErrorCode::Unsupported, text));
    }
    Ok(())
}

/// The emails a mailbox holds, by id, each with the mailboxes holding it.
type Held = BTreeMap<String, BTreeMap<String, bool>>;

impl JmapPimConfig {
    /// The code of a SetError, by its type (RFC 8620 section 5.3):
    /// `forbidden`, `overQuota`, `rateLimit`, else `backend`. A `notFound`
    /// is `backend` too, the caller knowing which object it names.
    pub fn set_error_code(err: &impl JmapSetItemError) -> PimErrorCode {
        match err.type_name() {
            "forbidden" => PimErrorCode::PermissionDenied,
            "overQuota" => PimErrorCode::QuotaExceeded,
            "rateLimit" => PimErrorCode::RateLimited,
            _ => PimErrorCode::Backend,
        }
    }
}

impl PimBackend for JmapPimConfig {
    type Session = JmapClientState;
}

impl PimSession for JmapClientState {
    /// The connections of the HTTP layer, the streams' too.
    fn handles(&self) -> Vec<Handle> {
        self.http.handles()
    }
}

impl<V: NetIo> PimSessionOpen<V> for JmapPimConfig {
    /// Reads the session resource, every request carrying the header
    /// [`JmapPimAuth`] builds from `secret`. A failed read closes the
    /// connections, coded `secret` when the server refuses the credential
    /// (HTTP 401), else as any other request.
    async fn session_open(
        &self,
        io: Io<V>,
        secret: Option<SecretString>,
    ) -> Result<JmapClientState> {
        let mut state = JmapClientState::new(self.auth.header(secret));
        state.http.alpn = self.alpn.clone();
        state.profile = self.profile;
        let auth = state.http_auth.clone();
        let read = jmap_session_get(HTTP, &auth, &self.server);

        match state.run(io, read).await {
            Ok(session) => {
                state.session = Some(Arc::new(session));
                Ok(state)
            }
            Err(err) => {
                let _ = state.http.close(io).await;
                match err {
                    JmapClientError::SessionGet(JmapSessionGetError::HttpStatus(401)) => {
                        Err(PimError::caused(PimErrorCode::Secret, &err))
                    }
                    err => Err(failed(err)),
                }
            }
        }
    }

    /// Nothing: the HTTP layer reconnects itself.
    async fn session_keep(&self, _io: Io<V>, _state: &mut JmapClientState) -> Result<()> {
        Ok(())
    }

    /// Closes every connection of the HTTP layer, the streams' too.
    async fn session_close(&self, io: Io<V>, mut state: JmapClientState) -> Result<()> {
        let closed = state.http.close(io).await;
        closed.map_err(|err| PimError::caused(PimErrorCode::Session, &err))
    }
}

/// JMAP (RFC 8620, RFC 8621), for contacts (RFC 9610) with the `vcard`
/// feature and for calendars (draft-ietf-jmap-calendars) with the `ical`
/// one.
impl PimCapabilities for JmapPimConfig {
    const CAPABILITIES: &'static [(C, PimSupport)] = &[
        (C::MailboxList, Full),
        (C::EnvelopeList, Full),
        (C::MessageRead, Full),
        (C::AttachmentList, Full),
        (C::MessageMove, Full),
        (C::FlagsSeen, Full),
        (C::FlagsFlagged, Full),
        (C::Search(O::Text), Partial(TEXT)),
        (C::Search(O::Title), Partial(TEXT)),
        (C::Search(O::Body), Partial(TEXT)),
        (C::Search(O::From), Partial(TEXT)),
        (C::Search(O::To), Partial(TEXT)),
        (C::Search(O::Cc), Partial(TEXT)),
        (C::Search(O::Bcc), Partial(TEXT)),
        (C::Search(O::With), Partial(TEXT)),
        (C::Search(O::IsRead), Full),
        (C::Search(O::IsFlagged), Full),
        (C::Search(O::IsAnswered), Full),
        (C::Search(O::IsDraft), Full),
        (C::Search(O::Tag), Full),
        (C::Search(O::HasAttachment), Full),
        (C::Search(O::Date), Partial(DATE)),
        (C::Search(O::DateInstant), Partial(DATE)),
        (
            C::Search(O::Mid),
            Not("io-jmap has no `header` condition yet"),
        ),
        (C::Search(O::SortNewestFirst), Full),
        (C::Search(O::SortOldestFirst), Full),
        (C::Search(O::SortTitle), Full),
        (C::Search(O::SortSender), Full),
        (
            C::Search(O::SortRelevance),
            Not("no ranking without a local index"),
        ),
        (C::MailboxCreate, Full),
        (C::MailboxRename, Full),
        (
            C::MailboxDelete,
            Partial("messages also in another mailbox stay there"),
        ),
        (C::FlagsImportant, Full),
        (C::FlagsJunk, Full),
        (C::Vacation, Server("needs the vacationresponse capability")),
        (C::EnvelopeSearch, Partial("text as the server defines it")),
        (C::MessageAdd, Full),
        (
            C::MessageCopy,
            Partial("shared, not duplicated: deleting one deletes both"),
        ),
        (C::MessageRemove, Full),
        (C::MessageTrash, Full),
        (C::FlagsAnswered, Full),
        (C::FlagsDraft, Full),
        (C::Submit, Server("needs the submission capability")),
        (C::SubmitCopy, Full),
        #[cfg(feature = "vcard")]
        (C::AddressbookList, Full),
        #[cfg(feature = "vcard")]
        (
            C::AddressbookCreate,
            Server("an account may forbid it, as Fastmail's does"),
        ),
        #[cfg(feature = "vcard")]
        (C::AddressbookCreateId, Not("the server mints the id")),
        #[cfg(feature = "vcard")]
        (
            C::AddressbookUpdate,
            Server("the server may forbid it, as Fastmail does"),
        ),
        #[cfg(feature = "vcard")]
        (
            C::AddressbookDelete,
            Server("an address book may forbid it (`mayDelete`)"),
        ),
        #[cfg(feature = "vcard")]
        (C::AddressbookUpdateDescription, Full),
        #[cfg(feature = "vcard")]
        (
            C::AddressbookUpdateColor,
            Not("a JMAP address book carries no colour"),
        ),
        #[cfg(feature = "vcard")]
        (C::CardList, Full),
        #[cfg(feature = "vcard")]
        (C::CardRead, Full),
        #[cfg(feature = "vcard")]
        (C::CardAdd, Full),
        #[cfg(feature = "vcard")]
        (C::CardUpdate, Full),
        #[cfg(feature = "vcard")]
        (C::CardDelete, Full),
        #[cfg(feature = "vcard")]
        (C::CardUpdateIfMatch, Partial(DIGEST)),
        #[cfg(feature = "vcard")]
        (C::CardDeleteIfMatch, Partial(DIGEST)),
        #[cfg(feature = "ical")]
        (C::CalendarList, Full),
        #[cfg(feature = "ical")]
        (
            C::CalendarCreate,
            Server("the account may forbid it (`mayCreateCalendar`)"),
        ),
        #[cfg(feature = "ical")]
        (C::CalendarCreateId, Not("the server mints the id")),
        #[cfg(feature = "ical")]
        (C::CalendarUpdate, Full),
        #[cfg(feature = "ical")]
        (
            C::CalendarDelete,
            Server("a calendar may forbid it (`mayDelete`)"),
        ),
        #[cfg(feature = "ical")]
        (C::CalendarUpdateDescription, Full),
        #[cfg(feature = "ical")]
        (C::CalendarUpdateColor, Full),
        #[cfg(feature = "ical")]
        (C::EventList, Full),
        #[cfg(feature = "ical")]
        (C::EventRead, Full),
        #[cfg(feature = "ical")]
        (C::EventAdd, Partial(EVENT)),
        #[cfg(feature = "ical")]
        (C::EventUpdate, Partial(EVENT)),
        #[cfg(feature = "ical")]
        (C::EventDelete, Full),
        #[cfg(feature = "ical")]
        (C::EventUpdateIfMatch, Partial(DIGEST)),
        #[cfg(feature = "ical")]
        (C::EventDeleteIfMatch, Partial(DIGEST)),
        #[cfg(feature = "ical")]
        (
            C::EventUpdateSendUpdates,
            Not("the server is asked for no scheduling message"),
        ),
    ];
}

impl<V: NetIo> PimMailboxList<V> for JmapPimConfig {
    /// The mailboxes, their counts kept with `counts`, JMAP answering them
    /// inline; an object that does not deserialize is an item error.
    async fn mailbox_list(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimMailboxListParams<'_>,
    ) -> Result<PimMailboxes> {
        let counts = params.counts;
        let (listed, unparsed) = mailboxes(io, state).await?;
        let mailboxes = listed.into_iter().map(|mailbox| PimMailbox {
            role: role(&mailbox),
            id: mailbox.id.unwrap_or_default(),
            name: mailbox.name.unwrap_or_default(),
            total: counts.then_some(mailbox.total_emails.into()),
            unread: counts.then_some(mailbox.unread_emails.into()),
        });
        let errors = unreadable(unparsed, PimErrorCode::MailboxUnreadable);
        let mailboxes = mailboxes.collect();
        Ok(PimMailboxes {
            mailboxes,
            errors,
            aliases: Vec::new(),
        })
    }
}

impl<V: NetIo> PimMailboxCreate<V> for JmapPimConfig {
    /// Creates `name` at the top or under `parent`, resolved as listed. No
    /// two siblings share a name (RFC 8621 section 2), so a refusal while
    /// one holds `name` is `mailbox-duplicate`.
    async fn mailbox_create(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimMailboxCreateParams<'_>,
    ) -> Result<PimMailboxCreated> {
        let PimMailboxCreateParams { name, parent } = *params;
        let parent = match parent {
            Some(parent) => Some(resolve(io, state, parent).await?),
            None => None,
        };
        let mailbox = JmapMailboxCreate {
            name: Some(name.to_string()),
            parent_id: parent.clone(),
            ..Default::default()
        };
        let args = JmapMailboxSetArgs {
            create: Some(BTreeMap::from([(String::from("new"), mailbox)])),
            ..Default::default()
        };
        let mut output = mailbox_set(io, state, args).await?;

        if let Some(err) = output.not_created.remove("new") {
            let refused = set_refusal(&format!("Create JMAP mailbox `{name}`"), &err);
            let sibling = mailboxes(io, state).await.is_ok_and(|(listed, _)| {
                let named = |m: &JmapMailbox| m.name.as_deref() == Some(name);
                listed.iter().any(|m| named(m) && m.parent_id == parent)
            });
            if !sibling {
                return Err(refused);
            }
            let mut duplicate = pim_mailbox_duplicate(name, None);
            duplicate.sources.push(refused.text);
            return Err(duplicate);
        }

        let id = output.created.remove("new").and_then(|mailbox| mailbox.id);
        let text = format!("JMAP server created mailbox `{name}` without naming its id");
        Ok(PimMailboxCreated {
            id: Some(id.ok_or_else(|| backend(text))?),
            name: name.to_string(),
        })
    }
}

impl<V: NetIo> PimMailboxRename<V> for JmapPimConfig {
    /// Renames the mailbox, resolved as listed, its parent and id kept.
    async fn mailbox_rename(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimMailboxRenameParams<'_>,
    ) -> Result<PimMailboxRenamed> {
        let PimMailboxRenameParams { mailbox, name } = *params;
        let id = resolve(io, state, mailbox).await?;
        let patch = JmapMailboxUpdate {
            name: Some(name.to_string()),
            ..Default::default()
        };
        let args = JmapMailboxSetArgs {
            update: Some(BTreeMap::from([(id.clone(), patch)])),
            ..Default::default()
        };

        match mailbox_set(io, state, args).await?.not_updated.get(&id) {
            None => Ok(PimMailboxRenamed {
                id: Some(id),
                name: name.to_string(),
            }),
            Some(err) => Err(set_refusal(&format!("Rename JMAP mailbox `{id}`"), err)),
        }
    }
}

impl<V: NetIo> PimMailboxDelete<V> for JmapPimConfig {
    /// Destroys the mailbox, resolved as listed, with its messages
    /// (`onDestroyRemoveEmails`), one also elsewhere staying there (RFC
    /// 8621 section 2.5).
    async fn mailbox_delete(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimMailboxDeleteParams<'_>,
    ) -> Result<PimMailboxDeleted> {
        let id = resolve(io, state, params.mailbox).await?;
        let args = JmapMailboxSetArgs {
            destroy: Some(vec![id.clone()]),
            on_destroy_remove_emails: Some(true),
            ..Default::default()
        };

        match mailbox_set(io, state, args).await?.not_destroyed.get(&id) {
            None => Ok(PimMailboxDeleted { id }),
            Some(err) => Err(set_refusal(&format!("Delete JMAP mailbox `{id}`"), err)),
        }
    }
}

impl<V: NetIo> PimEnvelopeList<V> for JmapPimConfig {
    /// An `Email/query` of the mailbox, resolved as listed, chained into
    /// its `Email/get`: the window of the page, the newest `sentAt` first,
    /// the total computed, a page following below it; an object that does
    /// not deserialize is an item error. JMAP tells the attachment anyway.
    async fn envelope_list(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimEnvelopeListParams<'_>,
    ) -> Result<PimEnvelopes> {
        let (page, size) = (params.page, params.size);
        let mailbox = resolve(io, state, params.mailbox).await?;
        let filter = JmapEmailFilter {
            in_mailbox: Some(mailbox),
            ..Default::default()
        };
        let newest = JmapEmailComparator {
            property: JmapEmailSortProperty::SentAt,
            is_ascending: Some(false),
            collation: None,
            keyword: None,
        };
        let query = JmapEmailQueryOptions {
            filter: Some(filter.into()),
            sort: Some(vec![newest]),
            position: size.map(|size| u64::from(page.max(1) - 1).saturating_mul(u64::from(size))),
            limit: size.map(u64::from),
            calculate_total: true,
            properties: Some(ENVELOPE_PROPERTIES.to_vec()),
            ..Default::default()
        };

        let (session, auth) = state.context().map_err(failed)?;
        let query = jmap_email_query(HTTP, &session, &auth, query);
        let output = state.run(io, query).await.map_err(failed)?;
        let listed = output.emails.len() + output.unparsed.len() + output.not_found.len();
        let more = size.is_some_and(|size| {
            jmap_query_page_follows(output.total, listed, page.into(), size.into())
        });

        Ok(PimEnvelopes {
            envelopes: Vec::from_iter(output.emails.into_iter().map(jmap_pim_envelope)),
            more,
            total: output.total,
            errors: unreadable(output.unparsed, PimErrorCode::MessageUnreadable),
        })
    }
}

impl<V: NetIo> PimEnvelopeSearch<V> for JmapPimConfig {
    /// The `Email/query` of [`PimEnvelopeList`] under the search's filter,
    /// in its order, the newest `sentAt` first without one, no total. JMAP
    /// dates read the `receivedAt`, the search's the `sentAt`: a date on
    /// the chain of `and` from the root widens to its day's earliest
    /// instant in any offset and is rechecked on the fetched `sentAt`,
    /// the page then cut client-side, its item errors on the first page
    /// alone; under `or` or `not` it reads the `receivedAt`. A message id
    /// matches nothing.
    async fn envelope_search(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimEnvelopeSearchParams<'_>,
    ) -> Result<PimEnvelopes> {
        let PimEnvelopeSearchParams {
            mailbox,
            search,
            page,
            size,
            ..
        } = *params;
        let mailbox = resolve(io, state, mailbox).await?;
        let scope = condition(JmapEmailFilter {
            in_mailbox: Some(mailbox),
            ..Default::default()
        });
        let mut checks = Vec::new();
        let filter = match search.filter {
            Some(filter) => JmapFilter::and(vec![scope, email_filter(filter, Some(&mut checks))]),
            None => scope,
        };
        let sort = search.sort.map(|sort| JmapEmailComparator {
            property: match sort.key {
                PimSearchSortKey::Date => JmapEmailSortProperty::SentAt,
                PimSearchSortKey::From => JmapEmailSortProperty::From,
                PimSearchSortKey::Subject => JmapEmailSortProperty::Subject,
            },
            is_ascending: Some(!sort.descending),
            collation: None,
            keyword: None,
        });
        let sort = sort.unwrap_or(JmapEmailComparator {
            property: JmapEmailSortProperty::SentAt,
            is_ascending: Some(false),
            collation: None,
            keyword: None,
        });

        let checked = !checks.is_empty();
        let window = size.filter(|_| !checked);
        let position = |size: u32| u64::from(page.max(1) - 1).saturating_mul(u64::from(size));
        let query = JmapEmailQueryOptions {
            filter: Some(filter),
            sort: Some(vec![sort]),
            position: window.map(position),
            limit: window.map(u64::from),
            calculate_total: !checked,
            properties: Some(ENVELOPE_PROPERTIES.to_vec()),
            ..Default::default()
        };

        let (session, auth) = state.context().map_err(failed)?;
        let query = jmap_email_query(HTTP, &session, &auth, query);
        let output = state.run(io, query).await.map_err(failed)?;
        let listed = output.emails.len() + output.unparsed.len() + output.not_found.len();
        let more = size.is_some_and(|size| {
            jmap_query_page_follows(output.total, listed, page.into(), size.into())
        });
        let envelopes = Vec::from_iter(output.emails.into_iter().map(jmap_pim_envelope));
        let mut errors = unreadable(output.unparsed, PimErrorCode::MessageUnreadable);
        if !checked {
            let total = None;
            return Ok(PimEnvelopes {
                envelopes,
                more,
                total,
                errors,
            });
        }

        let envelopes = envelopes.into_iter().filter(|envelope| {
            let Some(sent) = envelope.date else {
                return false;
            };
            checks.iter().all(|check| match check {
                Check::Date(day) => sent.date_naive() == *day,
                Check::AfterDate(day) => sent.date_naive() > *day,
                Check::BeforeDate(day) => sent.date_naive() < *day,
                Check::AfterInstant(instant) => sent > *instant,
                Check::BeforeInstant(instant) => sent < *instant,
            })
        });
        let (envelopes, more) = pim_envelopes_page(Vec::from_iter(envelopes), page, size);
        if page > 1 {
            errors.clear();
        }

        Ok(PimEnvelopes {
            envelopes,
            more,
            total: None,
            errors,
        })
    }
}

impl<V: NetIo> PimMessageGet<V> for JmapPimConfig {
    /// An `Email/get` of the email's blob, mailboxes and keywords, which
    /// the mailbox, by id else resolved as listed, must hold, JMAP ids
    /// naming emails account-wide; then its blob downloaded. With `seen`,
    /// `$seen` set by an `Email/set`, a refusal of it left unread.
    async fn message_get(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimMessageGetParams<'_>,
    ) -> Result<PimMessage> {
        let PimMessageGetParams { mailbox, id, seen } = *params;
        let (session, auth) = state.context().map_err(failed)?;
        let properties = vec![
            JmapEmailProperty::BlobId,
            JmapEmailProperty::MailboxIds,
            JmapEmailProperty::Keywords,
        ];
        let opts = JmapEmailGetOptions {
            properties: Some(properties),
            ..Default::default()
        };
        let get = jmap_email_get(HTTP, &session, &auth, vec![id.to_string()], opts);
        let output = state.run(io, get).await.map_err(failed)?;
        let Some(email) = output.emails.into_iter().next() else {
            let (code, text) = match output.unparsed.is_empty() {
                true => (
                    PimErrorCode::MessageNotFound,
                    format!("Message `{id}` not found"),
                ),
                false => (
                    PimErrorCode::MessageUnreadable,
                    format!(
                        "Cannot read message `{id}`: its Email/get object does not deserialize"
                    ),
                ),
            };
            return Err(PimError::new(code, text));
        };

        let mailboxes = email.mailbox_ids.unwrap_or_default();
        let held = |mailbox: &str| mailboxes.get(mailbox).copied().unwrap_or(false);
        if !held(mailbox) && !held(&resolve(io, state, mailbox).await?) {
            let text = format!("Message `{id}` not found in `{mailbox}`");
            return Err(PimError::new(PimErrorCode::MessageNotFound, text));
        }

        let text = "Email/get response did not include a blobId";
        let blob_id = email.blob_id.ok_or_else(|| backend(text))?;
        let keywords = email.keywords.unwrap_or_default().into_iter().rev();
        let keywords =
            keywords.filter_map(|(keyword, set)| set.then(|| PimFlag::from_raw(keyword)));
        let mut flags = Vec::from_iter(keywords);

        let (session, auth) = state.context().map_err(failed)?;
        let account = session.primary_account_id_for(JMAP_MAIL_CAPABILITY);
        let url = session.resolve_download_url(&account, &blob_id, "message.eml", "message/rfc822");
        let text = "Resolved JMAP download URL is invalid";
        let url = url.map_err(|err| backend(err).wrap(PimErrorCode::Backend, text))?;
        let download = jmap_blob_download(HTTP, &auth, &url, state.max_blob_len);
        let raw = state.run(io, download).await.map_err(failed)?;

        if seen {
            let seen = PimFlag::from_iana(PimFlagIana::Seen);
            let mut args = JmapEmailSetArgs::default();
            args.set_keyword(id, jmap_keyword(&seen));
            email_set(io, state, args, Vec::new()).await?;
            flags.push(seen);
        }

        let flags = pim_flags(flags);
        Ok(PimMessage { raw, flags })
    }
}

impl<V: NetIo> PimSubmit<V> for JmapPimConfig {
    /// Refused when the session lacks the submission capability (RFC 8621
    /// section 7); else uploaded and sent by io-jmap's send under the
    /// identity, staged in the drafts mailbox and moved to the sent one,
    /// each configured, else the first listed, by role for the mailboxes.
    /// The server reads the envelope off the header. Gives the id of the
    /// email sent.
    async fn submit(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimSubmitParams<'_>,
    ) -> Result<PimSubmitOutput> {
        let identity = self.identity_id.clone();
        let mut drafts = self.drafts_mailbox_id.clone();
        let mut sent = self.sent_mailbox_id.clone();
        let (session, auth) = state.context().map_err(failed)?;

        if !session
            .capabilities
            .contains_key(JMAP_SUBMISSION_CAPABILITY)
        {
            return Err(PimError::new(
                PimErrorCode::Unsupported,
                "Cannot `submit` over jmap: the server does not advertise \
                `urn:ietf:params:jmap:submission`; send over SMTP with `--backend smtp`",
            ));
        }

        let identity_id = match identity {
            Some(id) => id,
            None => {
                let get = jmap_identity_get(HTTP, &session, &auth, Default::default());
                let identities = state.run(io, get).await.map_err(failed)?.identities;
                let first = identities.into_iter().next().map(|identity| identity.id);
                let text = "JMAP send found no identity; set `identity_id` in the account config";
                first.ok_or_else(|| backend(text))?
            }
        };

        if drafts.is_none() || sent.is_none() {
            for mailbox in mailboxes(io, state).await?.0 {
                match mailbox.role {
                    Some(JmapMailboxRole::Drafts) if drafts.is_none() => drafts = mailbox.id,
                    Some(JmapMailboxRole::Sent) if sent.is_none() => sent = mailbox.id,
                    _ => {}
                }
            }
        }

        let text = "JMAP send found no `drafts`-role mailbox; \
            set `drafts_mailbox_id` in the account config";
        let drafts_id = drafts.ok_or_else(|| backend(text))?;
        let blob_id = upload(io, state, params.message).await?;
        let params = JmapEmailSendParams {
            blob_id,
            identity_id,
            drafts_id,
            sent_id: sent,
        };
        let send = jmap_email_send(HTTP, &session, &auth, params);
        let send = async { Ok::<_, JmapClientError>(send.await) };
        let sent = state.run(io, send).await.map_err(failed)?;
        let id = sent.map_err(refused)?;
        Ok(PimSubmitOutput { id: Some(id) })
    }
}

impl<V: NetIo> PimMessageAdd<V> for JmapPimConfig {
    /// Uploads the message and imports it into the mailbox, resolved as
    /// listed, `flags` as its keywords; an email the server holds already
    /// (`alreadyExists`, RFC 8621 section 4.8) is filed there with them
    /// instead. Gives the email's id.
    async fn message_add(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimMessageAddParams<'_>,
    ) -> Result<PimMessageAdded> {
        let mailbox = resolve(io, state, params.mailbox).await?;
        let blob_id = upload(io, state, params.message).await?;
        let keywords = Vec::from_iter(params.flags.iter().map(jmap_keyword));
        let import = JmapEmailImportArgs {
            blob_id,
            mailbox_ids: BTreeMap::from([(mailbox.clone(), true)]),
            keywords: (!keywords.is_empty())
                .then(|| keywords.iter().map(|k| (k.clone(), true)).collect()),
            received_at: None,
        };

        let (session, auth) = state.context().map_err(failed)?;
        let imports = BTreeMap::from([(String::from("new"), import)]);
        let import = jmap_email_import(HTTP, &session, &auth, imports);
        let id = match state.run(io, import).await.map_err(failed)?.imported("new") {
            JmapEmailImported::Created(id) => return Ok(PimMessageAdded { id }),
            JmapEmailImported::Existing(id) => id,
            JmapEmailImported::Refused(err) => {
                return Err(set_refusal("Import JMAP message", &err));
            }
            JmapEmailImported::Missing => {
                return Err(backend("Email/import did not create the imported email"));
            }
        };

        let mut args = JmapEmailSetArgs::default();
        args.add_to_mailbox(id.clone(), mailbox);
        for keyword in keywords {
            args.set_keyword(id.clone(), keyword);
        }
        let set = jmap_email_set(HTTP, &session, &auth, args);
        let set = state.run(io, set).await.map_err(failed)?;
        let unfiled = format!("JMAP server holds the message as `{id}` but could not file it");

        match (set.not_updated.get(&id), set.updated.contains_key(&id)) {
            (Some(err), _) => Err(backend(format!(
                "{unfiled}: JMAP server refused the write{}",
                jmap_set_item_error_format(err)
            ))),
            (None, false) => Err(backend(unfiled)),
            (None, true) => Ok(PimMessageAdded { id: Some(id) }),
        }
    }
}

impl<V: NetIo> PimFlagWrite<V> for JmapPimConfig {
    /// Writes `flags` as keywords on the emails of `ids` the mailbox,
    /// resolved as listed, holds, as an `Email/get` of their mailboxes
    /// tells, JMAP ids naming emails account-wide; then one `Email/set`.
    /// An email it could not read or did not update is an item error, a
    /// SetError coded by its type, `notFound` as not found. Each flag is
    /// spelled as its keyword ([`jmap_keyword`]).
    async fn flag_write(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimFlagWriteParams<'_>,
    ) -> Result<PimFlagged> {
        let PimFlagWriteParams {
            mailbox,
            ids,
            flags,
            op,
        } = *params;
        let keywords = Vec::from_iter(flags.iter().map(jmap_keyword));
        let mailbox = resolve(io, state, mailbox).await?;
        let (found, errors) = held(io, state, &mailbox, ids).await?;
        if found.is_empty() {
            return Ok(PimFlagged {
                count: 0,
                errors,
                spellings: keywords,
            });
        }

        let mut args = JmapEmailSetArgs::default();
        for id in found.into_keys() {
            let keywords = keywords.iter();
            match op {
                PimFlagOp::Add => keywords.for_each(|k| _ = args.set_keyword(&id, k)),
                PimFlagOp::Remove => keywords.for_each(|k| _ = args.unset_keyword(&id, k)),
                PimFlagOp::Set => {
                    let keywords = keywords.map(|k| (k.clone(), true));
                    args.replace_keywords(id, keywords.collect());
                }
            }
        }

        let done = email_set(io, state, args, errors).await?;
        let (count, errors) = (done.count, done.errors);
        Ok(PimFlagged {
            count,
            errors,
            spellings: keywords,
        })
    }
}

impl<V: NetIo> PimMessageCopy<V> for JmapPimConfig {
    /// Adds the mailbox `to` to the emails of `ids` the mailbox `from`
    /// holds, both resolved as listed, in one `Email/set`.
    async fn message_copy(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimMessageCopyParams<'_>,
    ) -> Result<PimMessagesDone> {
        let PimMessageCopyParams { from, to, ids } = *params;
        let from = resolve(io, state, from).await?;
        let to = resolve(io, state, to).await?;
        let (found, errors) = held(io, state, &from, ids).await?;
        if found.is_empty() {
            return Ok(PimMessagesDone { count: 0, errors });
        }

        let mut args = JmapEmailSetArgs::default();
        for id in found.into_keys() {
            args.add_to_mailbox(id, &to);
        }
        email_set(io, state, args, errors).await
    }
}

impl<V: NetIo> PimMessageMove<V> for JmapPimConfig {
    /// Swaps the mailbox `from` for `to` on the emails of `ids` `from`
    /// holds, both resolved as listed, in one `Email/set`; a move onto
    /// `from` itself writes nothing, its removal winning over the addition.
    async fn message_move(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimMessageCopyParams<'_>,
    ) -> Result<PimMessagesDone> {
        let PimMessageCopyParams { from, to, ids } = *params;
        let from = resolve(io, state, from).await?;
        let to = resolve(io, state, to).await?;
        let (found, errors) = held(io, state, &from, ids).await?;
        if found.is_empty() || from == to {
            let count = found.len();
            return Ok(PimMessagesDone { count, errors });
        }

        let mut args = JmapEmailSetArgs::default();
        for id in found.into_keys() {
            args.add_to_mailbox(&id, &to);
            args.remove_from_mailbox(id, &from);
        }
        email_set(io, state, args, errors).await
    }
}

impl<V: NetIo> PimMessageTrash<V> for JmapPimConfig {
    /// The mailbox carrying the `trash` role, refused when several do.
    async fn mailbox_trash(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
    ) -> Result<Option<String>> {
        let listed = mailboxes_kept(io, state)
            .await?
            .iter()
            .map(|m| (m.id.as_deref().unwrap_or_default(), role(m)));
        pim_mailbox_role(PimMailboxRole::Trash, listed)
    }

    async fn mailbox_resolve(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        mailbox: &str,
    ) -> Result<String> {
        resolve(io, state, mailbox).await
    }

    /// Takes the emails of `ids` the mailbox holds out of it in one
    /// `Email/set`: one held there alone destroyed, one held elsewhere too
    /// only leaving it.
    async fn message_expunge(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        mailbox: &str,
        ids: &[&str],
    ) -> Result<PimMessagesDeleted> {
        let (found, errors) = held(io, state, mailbox, ids).await?;
        let done = match found.is_empty() {
            true => PimMessagesDone { count: 0, errors },
            false => {
                let mut args = JmapEmailSetArgs::default();
                for (id, mailboxes) in found {
                    let mut others = mailboxes.iter().filter(|(other, _)| *other != mailbox);
                    match others.any(|(_, held)| *held) {
                        true => _ = args.remove_from_mailbox(id, mailbox),
                        false => _ = args.destroy(id),
                    }
                }
                email_set(io, state, args, errors).await?
            }
        };

        Ok(PimMessagesDeleted {
            deletion: PimDeletion::Removed,
            count: done.count,
            errors: done.errors,
        })
    }
}

impl<V: NetIo> PimVacationGet<V> for JmapPimConfig {
    /// The auto-reply (`VacationResponse/get`), off with nothing set when
    /// the server holds none, its dates brought to UTC.
    async fn vacation_get(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        _params: &PimVacationGetParams,
    ) -> Result<PimVacation> {
        vacation_supported(state)?;
        let (session, auth) = state.context().map_err(failed)?;
        let get = jmap_vacation_response_get(HTTP, &session, &auth);
        let output = state.run(io, get).await.map_err(failed)?;
        let Some(vacation) = output.vacation_response else {
            return Ok(PimVacation::default());
        };

        let date = |value: String| match DateTime::parse_from_rfc3339(&value) {
            Ok(date) => pim_vacation_date(date.with_timezone(&Utc)),
            Err(_) => value,
        };
        Ok(PimVacation {
            enabled: vacation.is_enabled,
            start: vacation.from_date.map(date),
            end: vacation.to_date.map(date),
            subject: vacation.subject,
            text: vacation.text_body,
            html: vacation.html_body,
        })
    }
}

impl<V: NetIo> PimVacationSet<V> for JmapPimConfig {
    /// Updates what the patch names (`VacationResponse/set`), then reads
    /// the auto-reply again.
    async fn vacation_set(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimVacationSetParams<'_>,
    ) -> Result<PimVacation> {
        vacation_supported(state)?;
        let patch = params.patch;
        let (session, auth) = state.context().map_err(failed)?;
        let update = JmapVacationResponseUpdate {
            is_enabled: patch.enabled,
            from_date: patch.start.map(|date| date.map(pim_vacation_date)),
            to_date: patch.end.map(|date| date.map(pim_vacation_date)),
            subject: patch.subject.clone(),
            text_body: patch.text.clone(),
            html_body: patch.html.clone(),
        };
        let set = jmap_vacation_response_set(HTTP, &session, &auth, update);
        state.run(io, set).await.map_err(failed)?;
        self.vacation_get(io, state, &PimVacationGetParams).await
    }
}

/// The JMAP keyword of a flag (RFC 8621 section 4.1.1): an IANA one in
/// lowercase, `$` first, any other as spelled.
pub fn jmap_keyword(flag: &PimFlag) -> String {
    match flag.iana {
        Some(iana) => format!("${}", PimFlag::from_iana(iana).raw[1..].to_lowercase()),
        None => flag.raw.clone(),
    }
}

/// A date clause rechecked on the fetched `sentAt`.
enum Check {
    /// Sent on that day.
    Date(NaiveDate),
    /// Sent after that day.
    AfterDate(NaiveDate),
    /// Sent before that day.
    BeforeDate(NaiveDate),
    /// Sent after that instant.
    AfterInstant(DateTime<FixedOffset>),
    /// Sent before that instant.
    BeforeInstant(DateTime<FixedOffset>),
}

/// One filter condition.
fn condition(filter: JmapEmailFilter) -> JmapFilter<JmapEmailFilter> {
    JmapFilter::Condition(filter)
}

/// The JMAP filter of a search filter. With `checks`, on the chain of
/// `and` from the root, a date widens to its day's earliest instant in
/// any offset and pushes its [`Check`]; without, it reads the
/// `receivedAt`.
fn email_filter(
    filter: &PimSearchFilter,
    mut checks: Option<&mut Vec<Check>>,
) -> JmapFilter<JmapEmailFilter> {
    use PimSearchFilter as Q;

    let text = |text: &PimSearchText| Some(text.text.clone());
    match filter {
        Q::And(left, right) => JmapFilter::and(vec![
            email_filter(left, checks.as_deref_mut()),
            email_filter(right, checks),
        ]),
        Q::Or(left, right) => {
            JmapFilter::or(vec![email_filter(left, None), email_filter(right, None)])
        }
        Q::Not(inner) => JmapFilter::not(vec![email_filter(inner, None)]),
        Q::Text(pattern) => condition(JmapEmailFilter {
            text: text(pattern),
            ..Default::default()
        }),
        Q::From(pattern) => condition(JmapEmailFilter {
            from: text(pattern),
            ..Default::default()
        }),
        Q::To(pattern) => condition(JmapEmailFilter {
            to: text(pattern),
            ..Default::default()
        }),
        Q::Cc(pattern) => condition(JmapEmailFilter {
            cc: text(pattern),
            ..Default::default()
        }),
        Q::Bcc(pattern) => condition(JmapEmailFilter {
            bcc: text(pattern),
            ..Default::default()
        }),
        Q::Address(pattern) => JmapFilter::or(vec![
            condition(JmapEmailFilter {
                from: text(pattern),
                ..Default::default()
            }),
            condition(JmapEmailFilter {
                to: text(pattern),
                ..Default::default()
            }),
            condition(JmapEmailFilter {
                cc: text(pattern),
                ..Default::default()
            }),
            condition(JmapEmailFilter {
                bcc: text(pattern),
                ..Default::default()
            }),
        ]),
        Q::Subject(pattern) => condition(JmapEmailFilter {
            subject: text(pattern),
            ..Default::default()
        }),
        Q::Body(pattern) => condition(JmapEmailFilter {
            body: text(pattern),
            ..Default::default()
        }),
        Q::Flag(flag) => condition(JmapEmailFilter {
            has_keyword: Some(jmap_keyword(flag)),
            ..Default::default()
        }),
        Q::Attachment => condition(JmapEmailFilter {
            has_attachment: Some(true),
            ..Default::default()
        }),
        Q::MessageId(_) => JmapFilter::not(vec![condition(JmapEmailFilter::default())]),
        Q::Date(PimSearchDay { day, .. }) => match checks {
            Some(checks) => {
                checks.push(Check::Date(*day));
                condition(JmapEmailFilter {
                    after: Some(earliest_start(*day)),
                    ..Default::default()
                })
            }
            None => condition(JmapEmailFilter {
                after: Some(utc_midnight(*day)),
                before: Some(utc_midnight(next_day(*day))),
                ..Default::default()
            }),
        },
        Q::AfterDate(PimSearchDay { day, .. }) => match checks {
            Some(checks) => {
                checks.push(Check::AfterDate(*day));
                condition(JmapEmailFilter {
                    after: Some(earliest_start(next_day(*day))),
                    ..Default::default()
                })
            }
            None => condition(JmapEmailFilter {
                after: Some(utc_midnight(next_day(*day))),
                ..Default::default()
            }),
        },
        Q::BeforeDate(PimSearchDay { day, .. }) => match checks {
            Some(checks) => {
                checks.push(Check::BeforeDate(*day));
                condition(JmapEmailFilter::default())
            }
            None => condition(JmapEmailFilter {
                before: Some(utc_midnight(*day)),
                ..Default::default()
            }),
        },
        Q::AfterInstant(instant) => {
            if let Some(checks) = checks {
                checks.push(Check::AfterInstant(*instant));
            }
            condition(JmapEmailFilter {
                after: Some(utc_instant(instant)),
                ..Default::default()
            })
        }
        Q::BeforeInstant(instant) => match checks {
            Some(checks) => {
                checks.push(Check::BeforeInstant(*instant));
                condition(JmapEmailFilter::default())
            }
            None => condition(JmapEmailFilter {
                before: Some(utc_instant(instant)),
                ..Default::default()
            }),
        },
    }
}

/// The day after `date`, `date` itself at the end of the calendar.
fn next_day(date: NaiveDate) -> NaiveDate {
    date.succ_opt().unwrap_or(date)
}

/// The midnight of `date` in UTC, as a JMAP UTCDate.
fn utc_midnight(date: NaiveDate) -> String {
    format!(
        "{:04}-{:02}-{:02}T00:00:00Z",
        date.year(),
        date.month(),
        date.day()
    )
}

/// An instant as a JMAP UTCDate.
fn utc_instant(instant: &DateTime<FixedOffset>) -> String {
    instant.naive_utc().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The first instant of `date` in any offset, UTC+14:00 being the
/// easternmost: 10:00 UTC the day before.
fn earliest_start(date: NaiveDate) -> String {
    let start = date.and_time(NaiveTime::MIN) - TimeDelta::hours(14);
    start.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The role of a mailbox, one no registry knows kept as spelled.
fn role(mailbox: &JmapMailbox) -> Option<PimMailboxRole> {
    let role = mailbox.role.as_ref()?;
    Some(PimMailboxRole::parse(&role.to_string()))
}

/// Uploads `message` as a `message/rfc822` blob, giving its id.
async fn upload<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    message: &[u8],
) -> Result<String> {
    let (session, auth) = state.context().map_err(failed)?;
    let account = session.primary_account_id_for(JMAP_MAIL_CAPABILITY);
    let text = "Resolved JMAP upload URL is invalid";
    let url = session.resolve_upload_url(&account);
    let url = url.map_err(|err| backend(err).wrap(PimErrorCode::Backend, text))?;
    let upload = jmap_blob_upload(HTTP, &auth, &url, "message/rfc822", message.to_vec());
    Ok(state.run(io, upload).await.map_err(failed)?.blob_id)
}

/// The envelope of an `Email/get` object (RFC 8621 section 4.1), as the
/// envelope listing and search give it.
///
/// Its date is the `sentAt`, its flags the keywords set, a keyword spelled
/// twice keeping its last spelling, its `Message-ID` the first id that is
/// not blank.
pub fn jmap_pim_envelope(email: JmapEmail) -> PimEnvelope {
    let keywords = email.keywords.unwrap_or_default().into_iter().rev();
    let flags = keywords.filter_map(|(keyword, set)| set.then(|| PimFlag::from_raw(keyword)));
    let addresses = |list: Option<Vec<JmapEmailAddress>>| {
        let list = list.unwrap_or_default().into_iter();
        Vec::from_iter(list.map(|a| PimAddress {
            name: a.name,
            email: a.email,
        }))
    };
    let message_ids = email.message_id.unwrap_or_default();
    let in_reply_to = email.in_reply_to.unwrap_or_default();
    let date = |date: String| DateTime::parse_from_rfc3339(date.trim()).ok();

    PimEnvelope {
        id: email.id.unwrap_or_default(),
        message_id: message_ids.iter().find_map(|id| pim_message_id(id)),
        in_reply_to: Vec::from_iter(in_reply_to.iter().filter_map(|id| pim_message_id(id))),
        flags: pim_flags(flags),
        subject: email.subject,
        from: addresses(email.from),
        to: addresses(email.to),
        date: email.sent_at.and_then(date),
        size: email.size,
        has_attachment: email.has_attachment,
    }
}

/// The item error of each object a get could not deserialize, under
/// `code`, what the deserialization said as its source.
fn unreadable(objects: Vec<JmapUnparsed>, code: PimErrorCode) -> Vec<(Option<String>, PimError)> {
    let errors = objects.into_iter().map(|object| {
        let err = PimError::new(code, jmap_text_sanitize(&object.error));
        (
            object.id,
            err.wrap(code, "Cannot read the object the JMAP server answered"),
        )
    });
    errors.collect()
}

/// A request that failed, coded by the first refusal of its chain: HTTP
/// 403 or a method error `forbidden` `permission-denied`, HTTP 429
/// `rate-limited`, HTTP 507 (RFC 4918 section 11.5) `quota-exceeded`,
/// else `backend`.
fn failed(err: JmapClientError) -> PimError {
    let wrapped: Option<&(dyn Error + 'static)> = match &err {
        JmapClientError::Send(err) => Some(err),
        JmapClientError::SessionGet(err) => Some(err),
        JmapClientError::BlobUpload(err) => Some(err),
        JmapClientError::BlobDownload(err) => Some(err),
        _ => None,
    };
    let status = |cause: &(dyn Error + 'static)| {
        if let Some(JmapSendError::HttpStatus(status) | JmapSendError::Request { status, .. }) =
            cause.downcast_ref()
        {
            return Some(*status);
        }
        if let Some(JmapSessionGetError::HttpStatus(status)) = cause.downcast_ref() {
            return Some(*status);
        }
        if let Some(JmapBlobUploadError::HttpStatus(status)) = cause.downcast_ref() {
            return Some(*status);
        }
        if let Some(JmapBlobDownloadError::HttpStatus(status)) = cause.downcast_ref() {
            return Some(*status);
        }
        let forbidden = matches!(
            cause.downcast_ref(),
            Some(JmapMethodError::Forbidden { .. })
        );
        forbidden.then_some(403)
    };

    let causes = iter::successors(err.source(), |err| (*err).source());
    let mut chain = wrapped.into_iter().chain(causes);
    let code = chain.find_map(|cause| match status(cause)? {
        403 => Some(PimErrorCode::PermissionDenied),
        429 => Some(PimErrorCode::RateLimited),
        507 => Some(PimErrorCode::QuotaExceeded),
        _ => None,
    });
    PimError::caused(code.unwrap_or(PimErrorCode::Backend), &err)
}

/// A send that failed: refused recipients under `recipient-refused`, a
/// refused import or submission coded by its SetError, a failed request
/// as [`failed`] codes it.
fn refused(err: JmapEmailSendError) -> PimError {
    match err {
        JmapEmailSendError::Import(err) => failed(JmapClientError::EmailImport(err)),
        JmapEmailSendError::Submit(err) => failed(JmapClientError::EmailSubmissionSet(err)),
        JmapEmailSendError::Refused(JmapEmailSubmissionSetItemError::InvalidRecipients {
            ..
        }) => PimError::new(PimErrorCode::RecipientRefused, err.to_string()),
        JmapEmailSendError::ImportRefused(item) => set_refusal("Import JMAP message", &item),
        JmapEmailSendError::Refused(item) => set_refusal("Submit JMAP message", &item),
        _ => PimError::caused(PimErrorCode::Backend, &err),
    }
}

/// The refusal of a write, worded `<what> error` and the SetError, coded
/// by its type (RFC 8620 section 5.3): `forbidden`, `overQuota`,
/// `rateLimit`.
fn set_refusal(what: &str, err: &impl JmapSetItemError) -> PimError {
    PimError::new(
        JmapPimConfig::set_error_code(err),
        format!("{what} error{}", jmap_set_item_error_format(err)),
    )
}

/// A failure the server gave no reason for, under `backend`.
fn backend(text: impl ToString) -> PimError {
    PimError::new(PimErrorCode::Backend, text)
}

/// Refuses a session that does not advertise JMAP for Calendars or names
/// no account for it.
///
/// Every calendar capability refuses it first, before any request: one
/// session serves several domains, so opening it does not.
#[cfg(feature = "ical")]
pub fn jmap_pim_calendars_check(session: &JmapSession) -> Result<()> {
    let advertised = session.capabilities.contains_key(JMAP_CALENDARS_CAPABILITY);

    if advertised && session.account_for(JMAP_CALENDARS_CAPABILITY).is_ok() {
        return Ok(());
    }

    Err(backend(format!(
        "The JMAP session does not advertise `{JMAP_CALENDARS_CAPABILITY}` with an account for \
         it: this server or account serves no calendars"
    )))
}

/// The calendar capabilities, refused without the `ical` feature.
#[cfg(not(feature = "ical"))]
mod calendar {
    use io_net::NetIo;
    use io_pim::calendar::{
        PimCalendarCreate, PimCalendarDelete, PimCalendarList, PimCalendarUpdate, PimEventAdd,
        PimEventDelete, PimEventGet, PimEventList, PimEventSearch, PimEventUpdate,
    };

    use crate::pim::JmapPimConfig;

    impl<V: NetIo> PimCalendarList<V> for JmapPimConfig {}
    impl<V: NetIo> PimCalendarCreate<V> for JmapPimConfig {}
    impl<V: NetIo> PimCalendarUpdate<V> for JmapPimConfig {}
    impl<V: NetIo> PimCalendarDelete<V> for JmapPimConfig {}
    impl<V: NetIo> PimEventList<V> for JmapPimConfig {}
    impl<V: NetIo> PimEventGet<V> for JmapPimConfig {}
    impl<V: NetIo> PimEventAdd<V> for JmapPimConfig {}
    impl<V: NetIo> PimEventUpdate<V> for JmapPimConfig {}
    impl<V: NetIo> PimEventDelete<V> for JmapPimConfig {}
    impl<V: NetIo> PimEventSearch<V> for JmapPimConfig {}
}

/// The contact capabilities, refused without the `vcard` feature.
#[cfg(not(feature = "vcard"))]
mod contact {
    use io_net::NetIo;
    use io_pim::contact::{
        PimAddressbookCreate, PimAddressbookDelete, PimAddressbookList, PimAddressbookUpdate,
        PimCardAdd, PimCardDelete, PimCardGet, PimCardList, PimCardSearch, PimCardUpdate,
    };

    use crate::pim::JmapPimConfig;

    impl<V: NetIo> PimAddressbookList<V> for JmapPimConfig {}
    impl<V: NetIo> PimAddressbookCreate<V> for JmapPimConfig {}
    impl<V: NetIo> PimAddressbookUpdate<V> for JmapPimConfig {}
    impl<V: NetIo> PimAddressbookDelete<V> for JmapPimConfig {}
    impl<V: NetIo> PimCardList<V> for JmapPimConfig {}
    impl<V: NetIo> PimCardGet<V> for JmapPimConfig {}
    impl<V: NetIo> PimCardAdd<V> for JmapPimConfig {}
    impl<V: NetIo> PimCardUpdate<V> for JmapPimConfig {}
    impl<V: NetIo> PimCardDelete<V> for JmapPimConfig {}
    impl<V: NetIo> PimCardSearch<V> for JmapPimConfig {}
}

#[cfg(test)]
mod tests {
    use alloc::{
        boxed::Box,
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    use chrono::{DateTime, NaiveDate};
    use io_free::buffer::Handle;
    use io_pim::{
        capability::PimDomain,
        mail::{
            envelope::{PimEnvelopeList, PimEnvelopeListParams},
            flag::{PimFlag, PimFlagIana, PimFlagOp, PimFlagWrite, PimFlagWriteParams},
            message::{PimMessageCopyParams, PimMessageGet, PimMessageGetParams},
            search::{PimSearchDay, PimSearchFilter, PimSearchText},
            vacation::{PimVacationGet, PimVacationGetParams},
        },
        session::{PimSession, PimSessionOpen},
    };
    use secrecy::SecretString;
    use serde_json::{Value, json};

    use crate::{
        client::JmapClientState,
        pim::{hand::*, *},
    };

    /// A secret outside ASCII, so that its encoding shows.
    const SECRET: &str = "pa\u{e9}ss";

    fn mailboxes() -> (&'static str, Value) {
        let list = json!([
            { "id": "m1", "name": "INBOX", "role": "inbox" },
            { "id": "m2", "name": "Bin", "role": "trash" },
            { "id": "m3", "name": "Work", "role": "x-custom" },
        ]);
        (
            "Mailbox/get",
            json!({ "accountId": "A", "state": "s", "list": list, "notFound": [] }),
        )
    }

    fn vacation(vacation: Value) -> Vec<u8> {
        let list = match vacation {
            Value::Null => json!([]),
            vacation => json!([vacation]),
        };
        let args = json!({ "accountId": "A", "state": "s", "list": list, "notFound": [] });
        ok(&[("VacationResponse/get", args)])
    }

    /// Every note fits a line, and each capability has one row.
    #[test]
    fn the_capabilities_are_stated_once_and_briefly() {
        let rows = JmapPimConfig::CAPABILITIES;
        for (index, (capability, support)) in rows.iter().enumerate() {
            let name = capability.to_string();
            let again = rows[index + 1..].iter();
            assert_eq!(0, again.filter(|(c, _)| c.to_string() == name).count());
            if let Partial(note) | Server(note) | Not(note) = support {
                assert!(note.chars().count() <= 50, "{name}: {note}");
            }
        }

        let stated = |domain| rows.iter().any(|(c, _)| c.domain() == domain);
        assert_eq!(cfg!(feature = "vcard"), stated(PimDomain::Contact));
        assert_eq!(cfg!(feature = "ical"), stated(PimDomain::Calendar));
    }

    /// A date that does not read as RFC 3339 is kept as the server wrote
    /// it, any other brought to UTC.
    #[test]
    fn vacation_dates_are_brought_to_utc_or_kept_raw() {
        let (config, mut state) = account(&[JMAP_VACATION_RESPONSE_CAPABILITY]);
        let response = vacation(json!({
            "id": "singleton",
            "isEnabled": true,
            "fromDate": "2026-12-24T12:00:00+02:00",
            "toDate": "after the holidays",
            "subject": "Away",
        }));
        let (got, written) = hand(
            &[response],
            config.vacation_get(IO, &mut state, &PimVacationGetParams),
        );
        assert!(written.contains("VacationResponse/get"));
        let got = got.unwrap();
        assert!(got.enabled);
        assert_eq!(Some("2026-12-24T10:00:00Z"), got.start.as_deref());
        assert_eq!(Some("after the holidays"), got.end.as_deref());
        assert_eq!(Some("Away"), got.subject.as_deref());

        let run = config.vacation_get(IO, &mut state, &PimVacationGetParams);
        let (got, _) = hand(&[vacation(Value::Null)], run);
        let got = got.unwrap();
        assert!(!got.enabled && got.start.is_none() && got.subject.is_none());
    }

    #[test]
    fn vacation_without_the_capability_is_refused_before_any_request() {
        let (config, mut state) = account(&[]);
        let (got, written) = hand(
            &[],
            config.vacation_get(IO, &mut state, &PimVacationGetParams),
        );
        assert!(written.is_empty());
        let err = refusal(got);
        assert_eq!("unsupported", err.code.name());
        let text = "Cannot `vacation` over jmap: the server does not advertise \
            `urn:ietf:params:jmap:vacationresponse`";
        assert_eq!(text, err.text);
    }

    /// The answer to a session resource read.
    fn resource() -> Vec<u8> {
        let session = json!({
            "username": "user",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
            "capabilities": { "urn:ietf:params:jmap:core": {} },
            "apiUrl": "http://jmap.x/api",
            "downloadUrl": "http://jmap.x/download/{accountId}/{blobId}/{name}",
            "uploadUrl": "http://jmap.x/upload/{accountId}",
            "eventSourceUrl": "http://jmap.x/events",
            "state": "s",
        });
        http("200 OK", &session.to_string())
    }

    /// Opens a session of `config` with `secret` over `reads`: the session
    /// and what it wrote.
    fn open(
        config: &JmapPimConfig,
        secret: &str,
        reads: &[Vec<u8>],
    ) -> (Result<JmapClientState>, String) {
        let secret = Some(SecretString::from(secret));
        hand(reads, config.session_open(IO, secret))
    }

    /// Whether `written` holds the `Authorization` header `value`, the
    /// case of the whole line ignored.
    fn authorizes(written: &str, value: &str) -> bool {
        let header = alloc::format!("authorization: {value}\r\n").to_ascii_lowercase();
        written.to_ascii_lowercase().contains(&header)
    }

    /// The header kind sends the secret given in clear as is.
    #[test]
    fn a_session_opens_with_the_secret_sent_as_is() {
        let (mut config, _) = account(&[]);
        config.auth = JmapPimAuth::Header;
        let (opened, written) = open(&config, "Token t", &[resource()]);
        assert!(opened.is_ok());
        assert!(authorizes(&written, "Token t"), "{written}");
    }

    /// The bearer kind sends the secret given in clear as an OAuth 2.0
    /// bearer token.
    #[test]
    fn a_session_opens_with_the_secret_as_a_bearer_token() {
        let (config, _) = account(&[]);
        let (opened, written) = open(&config, "t", &[resource()]);
        assert!(opened.is_ok());
        assert!(authorizes(&written, "Bearer t"), "{written}");
    }

    /// The basic kind sends HTTP Basic as standard padded base64, and the
    /// session offers the configured ALPN protocols alone.
    #[test]
    fn a_session_opens_with_basic_padded_and_the_configured_alpn() {
        let (mut config, _) = account(&[]);
        config.alpn = vec![String::from("h2")];
        config.auth = JmapPimAuth::Basic {
            username: String::from("user"),
        };
        let (opened, written) = open(&config, SECRET, &[resource()]);
        assert_eq!(["h2"], opened.unwrap().http.alpn.as_slice());
        assert!(authorizes(&written, "Basic dXNlcjpwYcOpc3M="), "{written}");
    }

    /// The session read and every exchange on the session opened connect
    /// with the profile of the configuration.
    #[test]
    fn a_session_connects_with_the_profile_of_the_configuration() {
        let (mut config, _) = account(&[]);
        config.profile = NetProfile(7);
        let session = json!({
            "username": "user",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
            "capabilities": {
                "urn:ietf:params:jmap:core": {},
                "urn:ietf:params:jmap:mail": {},
            },
            "apiUrl": "http://api.jmap.x/api",
            "downloadUrl": "http://api.jmap.x/download/{accountId}/{blobId}/{name}",
            "uploadUrl": "http://api.jmap.x/upload/{accountId}",
            "eventSourceUrl": "http://api.jmap.x/events",
            "state": "s",
        });
        let secret = Some(SecretString::from("t"));
        let reads = [http("200 OK", &session.to_string())];
        let (opened, _, connects) = hand_connects(&reads, config.session_open(IO, secret));
        let mut state = opened.unwrap();
        assert_eq!([NetProfile(7)], connects.as_slice());

        let params = PimMailboxListParams {
            counts: false,
            aliases: &[],
        };
        let run = config.mailbox_list(IO, &mut state, &params);
        let (listed, _, connects) = hand_connects(&[ok(&[mailboxes()])], run);
        assert_eq!(3, listed.unwrap().mailboxes.len());
        assert_eq!([NetProfile(7)], connects.as_slice());
    }

    /// A credential refused with HTTP 401 fails coded `secret`, the
    /// connection closed.
    #[test]
    fn a_session_refused_with_401_fails_coded_secret() {
        let (config, _) = account(&[]);
        let (opened, written) = open(&config, SECRET, &[http("401 Unauthorized", "")]);
        assert_eq!("secret", refusal(opened).code.name());
        assert!(written.ends_with("<close>\r\n"), "{written}");
    }

    /// Any other failure keeps its code, the connection closed.
    #[test]
    fn a_session_failing_otherwise_keeps_its_code() {
        let status = |status: &str| {
            let (config, _) = account(&[]);
            let (opened, written) = open(&config, SECRET, &[http(status, "")]);
            assert!(written.ends_with("<close>\r\n"), "{written}");
            refusal(opened).code.name()
        };
        assert_eq!("permission-denied", status("403 Forbidden"));
        assert_eq!("rate-limited", status("429 Too Many Requests"));
        assert_eq!("quota-exceeded", status("507 Insufficient Storage"));
        assert_eq!("backend", status("500 Internal Server Error"));
    }

    /// Closing a session closes the connections its HTTP layer holds.
    #[test]
    fn a_session_closes_its_connections() {
        let (config, _) = account(&[]);
        let (opened, _) = open(&config, SECRET, &[resource()]);
        let state = opened.unwrap();
        assert_eq!(vec![Handle(0)], state.handles());
        let (closed, written) = hand(&[], config.session_close(IO, state));
        assert!(closed.is_ok());
        assert_eq!("<close>\r\n", written);
    }

    #[test]
    fn a_refused_request_is_coded_by_its_http_status() {
        let status = |status: &str| {
            let (config, mut state) = account(&[JMAP_VACATION_RESPONSE_CAPABILITY]);
            let run = config.vacation_get(IO, &mut state, &PimVacationGetParams);
            let (got, _) = hand(&[http(status, "")], run);
            refusal(got).code.name()
        };
        assert_eq!("permission-denied", status("403 Forbidden"));
        assert_eq!("rate-limited", status("429 Too Many Requests"));
        assert_eq!("quota-exceeded", status("507 Insufficient Storage"));
        assert_eq!("backend", status("500 Internal Server Error"));
    }

    #[test]
    fn a_mailbox_resolves_by_id_name_or_role_else_is_not_found() {
        let list = |mailbox: &str| {
            let (config, mut state) = account(&[]);
            let params = PimEnvelopeListParams {
                mailbox,
                page: 1,
                size: Some(10),
                attachment: false,
            };
            let run = config.envelope_list(IO, &mut state, &params);
            let (listed, _) = hand(&[ok(&[mailboxes()])], run);
            listed.err().map(|err| (err.code.name(), err.text))
        };
        let text = String::from("Mailbox `Nope` not found");
        assert_eq!(Some(("mailbox-not-found", text)), list("Nope"));
    }

    /// Resolves `mailbox` on `state`, the server answering `reads`: the
    /// mailbox id, else the code of the refusal.
    fn resolved(
        state: &mut JmapClientState,
        reads: &[Vec<u8>],
        mailbox: &str,
    ) -> core::result::Result<String, &'static str> {
        let (config, _) = account(&[]);
        let (id, _) = hand(reads, config.mailbox_resolve(IO, state, mailbox));
        id.map_err(|err| err.code.name())
    }

    /// The mailboxes are listed once for every name a session resolves,
    /// the trash included, a name the list lacks refused without listing
    /// again.
    #[test]
    fn a_session_lists_its_mailboxes_once() {
        let (config, mut state) = account(&[]);
        let work = Ok(String::from("m3"));
        assert_eq!(work, resolved(&mut state, &[ok(&[mailboxes()])], "Work"));
        assert_eq!(work, resolved(&mut state, &[], "m3"));
        assert_eq!(Err("mailbox-not-found"), resolved(&mut state, &[], "New"));
        let (trash, _) = hand(&[], config.mailbox_trash(IO, &mut state));
        assert_eq!(Some("m2"), trash.unwrap().as_deref());
    }

    /// A mailbox created, renamed or deleted on the session, or refused to
    /// be, has the mailboxes listed again at the next name.
    #[test]
    fn a_mailbox_write_forgets_the_mailboxes_listed() {
        let (config, mut state) = account(&[]);
        let set = |key: &str, value: Value| {
            let mut args = json!({ "accountId": "A", "newState": "s" });
            args[key] = value;
            ok(&[("Mailbox/set", args)])
        };
        let work = Ok(String::from("m3"));
        assert_eq!(work, resolved(&mut state, &[ok(&[mailboxes()])], "Work"));

        let create = PimMailboxCreateParams {
            name: "New",
            parent: Some("Work"),
        };
        let created = set("created", json!({ "new": { "id": "m4" } }));
        let run = config.mailbox_create(IO, &mut state, &create);
        assert!(hand(&[created], run).0.is_ok());
        assert_eq!(work, resolved(&mut state, &[ok(&[mailboxes()])], "Work"));

        let rename = PimMailboxRenameParams {
            mailbox: "Work",
            name: "Job",
        };
        let refused = set("notUpdated", json!({ "m3": { "type": "forbidden" } }));
        let run = config.mailbox_rename(IO, &mut state, &rename);
        assert!(hand(&[refused], run).0.is_err());
        assert_eq!(work, resolved(&mut state, &[ok(&[mailboxes()])], "Work"));

        let delete = PimMailboxDeleteParams { mailbox: "Work" };
        let destroyed = set("destroyed", json!(["m3"]));
        let run = config.mailbox_delete(IO, &mut state, &delete);
        assert!(hand(&[destroyed], run).0.is_ok());
        assert_eq!(work, resolved(&mut state, &[ok(&[mailboxes()])], "Work"));
    }

    /// Page 0 reads as page 1, as io-imap reads it.
    #[test]
    fn an_envelope_list_reads_page_zero_as_the_first() {
        let position = |page: u32| {
            let (config, mut state) = account(&[]);
            let params = PimEnvelopeListParams {
                mailbox: "INBOX",
                page,
                size: Some(10),
                attachment: false,
            };
            let run = config.envelope_list(IO, &mut state, &params);
            let (_, written) = hand(&[ok(&[mailboxes()])], run);
            let query = written.split("\"position\":").nth(1).unwrap_or_default();
            query
                .split([',', '}'])
                .next()
                .map(String::from)
                .unwrap_or_default()
        };
        assert_eq!("0", position(0));
        assert_eq!("0", position(1));
        assert_eq!("20", position(3));
    }

    fn get(responses: &[Vec<u8>], mailbox: &str) -> (Result<PimMessage>, String) {
        let (config, mut state) = account(&[]);
        let params = PimMessageGetParams {
            mailbox,
            id: "e1",
            seen: false,
        };
        hand(responses, config.message_get(IO, &mut state, &params))
    }

    fn email_get(list: Value, not_found: Value) -> Vec<u8> {
        let args = json!({ "accountId": "A", "state": "s", "list": list, "notFound": not_found });
        ok(&[("Email/get", args)])
    }

    #[test]
    fn a_message_unknown_or_held_elsewhere_is_not_found() {
        let (got, _) = get(&[email_get(json!([]), json!(["e1"]))], "INBOX");
        let err = refusal(got);
        assert_eq!("message-not-found", err.code.name());
        assert_eq!("Message `e1` not found", err.text);

        let held = json!([{ "id": "e1", "blobId": "b1", "mailboxIds": { "m3": true } }]);
        let responses = [email_get(held, json!([])), ok(&[mailboxes()])];
        let (got, _) = get(&responses, "INBOX");
        let err = refusal(got);
        assert_eq!("message-not-found", err.code.name());
        assert_eq!("Message `e1` not found in `INBOX`", err.text);
    }

    /// A SetError coded by its type, `notFound` as not found.
    #[test]
    fn a_flag_write_refused_per_email_is_an_item_error() {
        let (config, mut state) = account(&[]);
        let held = json!([
            { "id": "e1", "mailboxIds": { "m1": true } },
            { "id": "e2", "mailboxIds": { "m1": true } },
            { "id": "e3", "mailboxIds": { "m1": true } },
        ]);
        let not_updated = json!({
            "e2": { "type": "notFound" },
            "e3": { "type": "forbidden", "description": "read only" },
        });
        let set = json!({
            "accountId": "A",
            "newState": "s",
            "updated": { "e1": null },
            "notUpdated": not_updated,
        });
        let responses = [
            ok(&[mailboxes()]),
            email_get(held, json!(["e4"])),
            ok(&[("Email/set", set)]),
        ];
        let flags = [PimFlag::from_iana(PimFlagIana::Junk)];
        let ids = ["e1", "e2", "e3", "e4"];
        let params = PimFlagWriteParams {
            mailbox: "inbox",
            ids: &ids,
            flags: &flags,
            op: PimFlagOp::Add,
        };
        let run = config.flag_write(IO, &mut state, &params);
        let (written, sent) = hand(&responses, run);
        assert!(sent.contains("\"keywords/$junk\":true"), "{sent}");

        let written = written.unwrap();
        assert_eq!(1, written.count);
        let errors = Vec::from_iter(written.errors.iter().map(|(id, err)| {
            let id = String::from(id.as_deref().unwrap_or_default());
            (id, err.code.name(), err.text.clone())
        }));
        let item = |id: &str, code, text: &str| (String::from(id), code, String::from(text));
        let expected = vec![
            item(
                "e4",
                "message-not-found",
                "Message not found in the mailbox",
            ),
            item(
                "e2",
                "message-not-found",
                "JMAP server refused the write: notFound",
            ),
            item(
                "e3",
                "permission-denied",
                "JMAP server refused the write: forbidden: read only",
            ),
        ];
        assert_eq!(expected, errors);
    }

    /// Each flag spelled as the keyword written, an IANA one lowercased
    /// with `$` first, whatever its raw form.
    #[test]
    fn a_flag_write_spells_each_flag_as_its_keyword() {
        let (config, mut state) = account(&[]);
        let held = json!([{ "id": "e1", "mailboxIds": { "m1": true } }]);
        let set = json!({ "accountId": "A", "newState": "s", "updated": { "e1": null } });
        let responses = [
            ok(&[mailboxes()]),
            email_get(held, json!([])),
            ok(&[("Email/set", set)]),
        ];
        let flags = ["\\Seen", "$Junk", "Work"].map(PimFlag::from_raw);
        let params = PimFlagWriteParams {
            mailbox: "inbox",
            ids: &["e1"],
            flags: &flags,
            op: PimFlagOp::Remove,
        };
        let run = config.flag_write(IO, &mut state, &params);
        let (written, sent) = hand(&responses, run);
        assert!(sent.contains("\"keywords/$seen\":null"), "{sent}");
        let written = written.unwrap();
        assert_eq!(1, written.count);
        assert_eq!(["$seen", "$junk", "Work"].as_slice(), written.spellings);
    }

    /// v3 bug kept: a copy onto the mailbox holding the message sends the
    /// write anyway and counts what the server says it updated, where a
    /// move there writes nothing.
    #[test]
    fn a_copy_onto_its_own_mailbox_writes_a_move_does_not() {
        let held = || {
            email_get(
                json!([{ "id": "e1", "mailboxIds": { "m1": true } }]),
                json!([]),
            )
        };
        let set = json!({ "accountId": "A", "newState": "s", "updated": { "e1": null } });
        let responses = [ok(&[mailboxes()]), held(), ok(&[("Email/set", set)])];
        let (config, mut state) = account(&[]);
        let params = PimMessageCopyParams {
            from: "INBOX",
            to: "inbox",
            ids: &["e1"],
        };
        let run = config.message_copy(IO, &mut state, &params);
        let (copied, sent) = hand(&responses, run);
        assert!(sent.contains("\"mailboxIds/m1\":true"), "{sent}");
        assert_eq!(1, copied.unwrap().count);

        let params = PimMessageCopyParams {
            from: "INBOX",
            to: "m1",
            ids: &["e1", "e2"],
        };
        let run = config.message_move(IO, &mut state, &params);
        let (moved, sent) = hand(&[held()], run);
        assert!(!sent.contains("Email/set"));
        let moved = moved.unwrap();
        assert_eq!((1, 1), (moved.count, moved.errors.len()));
    }

    fn filter(filter: &PimSearchFilter, root: bool) -> (Value, usize) {
        let mut checks = Vec::new();
        let lowered = email_filter(filter, root.then_some(&mut checks));
        (serde_json::to_value(lowered).unwrap(), checks.len())
    }

    fn word(text: &str) -> PimSearchText {
        let text = String::from(text);
        PimSearchText {
            text,
            phrase: false,
            prefix: false,
        }
    }

    fn day() -> PimSearchDay {
        let day = NaiveDate::from_ymd_opt(2026, 11, 24).unwrap();
        PimSearchDay {
            day,
            start: 0,
            end: 0,
        }
    }

    /// JMAP dates read the `receivedAt`: on the chain of `and` from the
    /// root a day widens to its earliest instant in any offset, rechecked
    /// on the `sentAt`; under `or` or `not` it reads the UTC day.
    #[test]
    fn a_date_widens_on_the_root_chain_and_reads_utc_elsewhere() {
        use PimSearchFilter as Q;

        let on = Q::Date(day());
        let after = json!({ "after": "2026-11-23T10:00:00Z" });
        assert_eq!((after, 1), filter(&on, true));
        let utc = json!({ "after": "2026-11-24T00:00:00Z", "before": "2026-11-25T00:00:00Z" });
        assert_eq!((utc, 0), filter(&on, false));

        let before = Q::BeforeDate(day());
        assert_eq!((json!({}), 1), filter(&before, true));
        let since = json!({ "after": "2026-11-24T10:00:00Z" });
        assert_eq!((since, 1), filter(&Q::AfterDate(day()), true));

        let at = DateTime::parse_from_rfc3339("2026-11-24T12:00:00+02:00").unwrap();
        let instant = json!({ "after": "2026-11-24T10:00:00Z" });
        assert_eq!((instant, 1), filter(&Q::AfterInstant(at), true));
        let either = Q::Or(Box::new(Q::AfterInstant(at)), Box::new(Q::Attachment));
        let either_json = json!({
            "operator": "OR",
            "conditions": [{ "after": "2026-11-24T10:00:00Z" }, { "hasAttachment": true }],
        });
        assert_eq!((either_json, 0), filter(&either, true));
    }

    #[test]
    fn addresses_flags_and_texts_lower_to_their_conditions() {
        use PimSearchFilter as Q;

        let address = json!({
            "operator": "OR",
            "conditions": [{ "from": "bob" }, { "to": "bob" }, { "cc": "bob" }, { "bcc": "bob" }],
        });
        assert_eq!((address, 0), filter(&Q::Address(word("bob")), true));
        let junk = Q::Flag(PimFlag::from_raw("Junk"));
        assert_eq!((json!({ "hasKeyword": "$junk" }), 0), filter(&junk, true));
        let negated = Q::Not(Box::new(Q::Body(word("hi"))));
        let negated_json = json!({ "operator": "NOT", "conditions": [{ "body": "hi" }] });
        assert_eq!((negated_json, 0), filter(&negated, true));
    }

    /// v3 bug kept: `mid:` lowers to `NOT` of an empty condition, which
    /// matches nothing.
    #[test]
    fn a_message_id_matches_nothing() {
        let mid = PimSearchFilter::MessageId(String::from("a@b"));
        let nothing = json!({ "operator": "NOT", "conditions": [{}] });
        assert_eq!((nothing, 0), filter(&mid, true));
    }

    #[test]
    fn a_keyword_is_lowercase_with_a_dollar_unless_custom() {
        let keyword = |raw: &str| jmap_keyword(&PimFlag::from_raw(raw));
        assert_eq!("$seen", keyword("\\Seen"));
        assert_eq!("$draft", keyword("draft"));
        assert_eq!("$mdnsent", keyword("$MDNSent"));
        assert_eq!("$notjunk", keyword("NotJunk"));
        assert_eq!("Work", keyword("Work"));
        assert_eq!(NaiveDate::MAX, next_day(NaiveDate::MAX));
    }

    #[test]
    fn an_envelope_reads_the_sent_at_and_the_keywords_set() {
        let email = json!({
            "id": "e1",
            "keywords": { "$seen": true, "$flagged": false, "work": true },
            "messageId": ["", "<m@x>"],
            "inReplyTo": ["a@x"],
            "sentAt": " 2026-11-24T12:00:00+02:00 ",
            "receivedAt": "2026-11-25T00:00:00Z",
            "from": [{ "name": "Bob", "email": "bob@x" }],
        });
        let envelope = jmap_pim_envelope(serde_json::from_value(email).unwrap());
        assert_eq!("e1", envelope.id);
        assert_eq!(Some("m@x"), envelope.message_id.as_deref());
        assert_eq!(vec!["a@x"], envelope.in_reply_to);
        let flags = Vec::from_iter(envelope.flags.iter().map(|flag| flag.raw.as_str()));
        assert_eq!(vec!["$seen", "work"], flags);
        let date = envelope.date.unwrap().to_rfc3339();
        assert_eq!("2026-11-24T12:00:00+02:00", date);
        assert_eq!(Some("Bob"), envelope.from[0].name.as_deref());
    }

    /// The keywords come sorted by their bytes; of one spelled twice, the
    /// last is kept.
    #[test]
    fn a_keyword_spelled_twice_keeps_its_last_spelling() {
        let email = json!({
            "id": "e1",
            "keywords": { "$Seen": true, "$seen": true, "Work": true, "work": true },
        });
        let envelope = jmap_pim_envelope(serde_json::from_value(email).unwrap());
        let flags = Vec::from_iter(envelope.flags.iter().map(|flag| flag.raw.as_str()));
        assert_eq!(vec!["$seen", "work"], flags);
    }
}
