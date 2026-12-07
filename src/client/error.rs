//! # JMAP client error
//!
//! [`JmapClientError`], the error of every client surface, and the network
//! failure it may come from.

use core::{error::Error, fmt};

use alloc::boxed::Box;

use io_http::coroutine::{HttpSendError, http_send_error};

use crate::{
    calendars::{
        calendar::{changes::*, get::*, set::*},
        calendar_event::{changes::*, get::*, query::*, set::*},
    },
    rfc8620::{
        blob_download::*,
        blob_upload::*,
        changes::JmapChangesError,
        event_source::subscribe::*,
        get::JmapGetError,
        push_subscription::{get::*, set::*},
        query::JmapQueryError,
        query_changes::JmapQueryChangesError,
        send::*,
        session_get::*,
        set::JmapSetError,
    },
    rfc8621::{
        email::{changes::*, copy::*, get::*, import::*, parse::*, query::*, set::*},
        email_submission::{cancel::*, get::*, query::*, set::*},
        identity::{get::*, set::*},
        mailbox::{changes::*, get::*, query::*, set::*},
        thread::{changes::*, get::*},
        vacation_response::{get::*, set::*},
    },
    rfc9610::{
        address_book::{changes::*, get::*, set::*},
        contact_card::{changes::*, copy::*, get::*, query::*, set::*},
    },
};

/// Errors returned by the client surfaces.
#[derive(Debug)]
pub enum JmapClientError {
    /// The raw send coroutine failed.
    Send(JmapSendError),
    /// The generic `Foo/get` coroutine failed.
    Get(JmapGetError),
    /// The generic `Foo/set` coroutine failed.
    Set(JmapSetError),
    /// The generic `Foo/changes` coroutine failed.
    Changes(JmapChangesError),
    /// The generic `Foo/query` coroutine failed.
    Query(JmapQueryError),
    /// The generic `Foo/queryChanges` coroutine failed.
    QueryChanges(JmapQueryChangesError),
    /// The session fetch coroutine failed.
    SessionGet(JmapSessionGetError),
    /// The blob upload coroutine failed.
    BlobUpload(JmapBlobUploadError),
    /// The blob download coroutine failed.
    BlobDownload(JmapBlobDownloadError),
    /// The Event Source coroutines failed.
    EventSource(JmapEventSourceError),
    /// The `PushSubscription/get` coroutine failed.
    PushSubscriptionGet(JmapPushSubscriptionGetError),
    /// The `PushSubscription/set` coroutine failed.
    PushSubscriptionSet(JmapPushSubscriptionSetError),
    /// The `Mailbox/get` coroutine failed.
    MailboxGet(JmapMailboxGetError),
    /// The `Mailbox/query` coroutine failed.
    MailboxQuery(JmapMailboxQueryError),
    /// The `Mailbox/set` coroutine failed.
    MailboxSet(JmapMailboxSetError),
    /// The `Mailbox/changes` coroutine failed.
    MailboxChanges(JmapMailboxChangesError),
    /// The `Email/get` coroutine failed.
    EmailGet(JmapEmailGetError),
    /// The `Email/query` coroutine failed.
    EmailQuery(JmapEmailQueryError),
    /// The `Email/set` coroutine failed.
    EmailSet(JmapEmailSetError),
    /// The `Email/changes` coroutine failed.
    EmailChanges(JmapEmailChangesError),
    /// The `Email/copy` coroutine failed.
    EmailCopy(JmapEmailCopyError),
    /// The `Email/import` coroutine failed.
    EmailImport(JmapEmailImportError),
    /// The `Email/parse` coroutine failed.
    EmailParse(JmapEmailParseError),
    /// The `Thread/get` coroutine failed.
    ThreadGet(JmapThreadGetError),
    /// The `Thread/changes` coroutine failed.
    ThreadChanges(JmapThreadChangesError),
    /// The `Identity/get` coroutine failed.
    IdentityGet(JmapIdentityGetError),
    /// The `Identity/set` coroutine failed.
    IdentitySet(JmapIdentitySetError),
    /// The `EmailSubmission/get` coroutine failed.
    EmailSubmissionGet(JmapEmailSubmissionGetError),
    /// The `EmailSubmission/query` coroutine failed.
    EmailSubmissionQuery(JmapEmailSubmissionQueryError),
    /// The `EmailSubmission/set` coroutine failed.
    EmailSubmissionSet(JmapEmailSubmissionSetError),
    /// The `EmailSubmission/set` cancel coroutine failed.
    EmailSubmissionCancel(JmapEmailSubmissionCancelError),
    /// The `VacationResponse/get` coroutine failed.
    VacationResponseGet(JmapVacationResponseGetError),
    /// The `VacationResponse/set` coroutine failed.
    VacationResponseSet(JmapVacationResponseSetError),
    /// The `AddressBook/get` coroutine failed.
    AddressBookGet(JmapAddressBookGetError),
    /// The `AddressBook/set` coroutine failed.
    AddressBookSet(JmapAddressBookSetError),
    /// The `AddressBook/changes` coroutine failed.
    AddressBookChanges(JmapAddressBookChangesError),
    /// The `ContactCard/get` coroutine failed.
    ContactCardGet(JmapContactCardGetError),
    /// The `ContactCard/query` coroutine failed.
    ContactCardQuery(JmapContactCardQueryError),
    /// The `ContactCard/set` coroutine failed.
    ContactCardSet(JmapContactCardSetError),
    /// The `ContactCard/changes` coroutine failed.
    ContactCardChanges(JmapContactCardChangesError),
    /// The `ContactCard/copy` coroutine failed.
    ContactCardCopy(JmapContactCardCopyError),
    /// The `Calendar/get` coroutine failed.
    CalendarGet(JmapCalendarGetError),
    /// The `Calendar/set` coroutine failed.
    CalendarSet(JmapCalendarSetError),
    /// The `Calendar/changes` coroutine failed.
    CalendarChanges(JmapCalendarChangesError),
    /// The `CalendarEvent/get` coroutine failed.
    CalendarEventGet(JmapCalendarEventGetError),
    /// The `CalendarEvent/query` coroutine failed.
    CalendarEventQuery(JmapCalendarEventQueryError),
    /// The `CalendarEvent/changes` coroutine failed.
    CalendarEventChanges(JmapCalendarEventChangesError),
    /// The `CalendarEvent/set` coroutine failed.
    CalendarEventSet(JmapCalendarEventSetError),
    /// A method needing the session ran before `session_get`.
    MissingSession,
    /// The implementor's own transport failed.
    ///
    /// The std client answers its network failures to the coroutine, so
    /// they come back in its error; this variant is for failures outside
    /// any coroutine, such as a JNI upcall or a runtime socket error.
    Transport(Box<dyn Error + Send + Sync>),
}

impl JmapClientError {
    /// The HTTP exchange failure this error comes from, if any, whatever
    /// the method: the connection could not be opened
    /// ([`HttpSendError::Connect`], no byte of the request written), was
    /// lost or interrupted once the exchange started
    /// ([`HttpSendError::Net`]), or the response could not be read
    /// ([`HttpSendError::Send`]).
    ///
    /// `None` for a failure of JMAP's own: a status, a method error, a
    /// response that does not parse, a missing session; and `None` for a
    /// request refused before any byte of it was sent
    /// ([`HttpSendError::is_refused`]: a URL scheme other than `http` and
    /// `https`, a URL with no host, a head that cannot be serialised),
    /// which fails the same way when sent again.
    ///
    /// It walks the source chain with io-http's [`http_send_error`], so
    /// that a caller tells a network failure from a refusal without
    /// matching every method's error.
    pub fn http_send_error(&self) -> Option<&HttpSendError> {
        match self {
            Self::Transport(err) => http_send_error(err.as_ref()),
            err => http_send_error(err),
        }
    }
}

impl fmt::Display for JmapClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Send(err) => fmt::Display::fmt(err, f),
            Self::Get(err) => fmt::Display::fmt(err, f),
            Self::Set(err) => fmt::Display::fmt(err, f),
            Self::Changes(err) => fmt::Display::fmt(err, f),
            Self::Query(err) => fmt::Display::fmt(err, f),
            Self::QueryChanges(err) => fmt::Display::fmt(err, f),
            Self::SessionGet(err) => fmt::Display::fmt(err, f),
            Self::BlobUpload(err) => fmt::Display::fmt(err, f),
            Self::BlobDownload(err) => fmt::Display::fmt(err, f),
            Self::EventSource(err) => fmt::Display::fmt(err, f),
            Self::PushSubscriptionGet(err) => fmt::Display::fmt(err, f),
            Self::PushSubscriptionSet(err) => fmt::Display::fmt(err, f),
            Self::MailboxGet(err) => fmt::Display::fmt(err, f),
            Self::MailboxQuery(err) => fmt::Display::fmt(err, f),
            Self::MailboxSet(err) => fmt::Display::fmt(err, f),
            Self::MailboxChanges(err) => fmt::Display::fmt(err, f),
            Self::EmailGet(err) => fmt::Display::fmt(err, f),
            Self::EmailQuery(err) => fmt::Display::fmt(err, f),
            Self::EmailSet(err) => fmt::Display::fmt(err, f),
            Self::EmailChanges(err) => fmt::Display::fmt(err, f),
            Self::EmailCopy(err) => fmt::Display::fmt(err, f),
            Self::EmailImport(err) => fmt::Display::fmt(err, f),
            Self::EmailParse(err) => fmt::Display::fmt(err, f),
            Self::ThreadGet(err) => fmt::Display::fmt(err, f),
            Self::ThreadChanges(err) => fmt::Display::fmt(err, f),
            Self::IdentityGet(err) => fmt::Display::fmt(err, f),
            Self::IdentitySet(err) => fmt::Display::fmt(err, f),
            Self::EmailSubmissionGet(err) => fmt::Display::fmt(err, f),
            Self::EmailSubmissionQuery(err) => fmt::Display::fmt(err, f),
            Self::EmailSubmissionSet(err) => fmt::Display::fmt(err, f),
            Self::EmailSubmissionCancel(err) => fmt::Display::fmt(err, f),
            Self::VacationResponseGet(err) => fmt::Display::fmt(err, f),
            Self::VacationResponseSet(err) => fmt::Display::fmt(err, f),
            Self::AddressBookGet(err) => fmt::Display::fmt(err, f),
            Self::AddressBookSet(err) => fmt::Display::fmt(err, f),
            Self::AddressBookChanges(err) => fmt::Display::fmt(err, f),
            Self::ContactCardGet(err) => fmt::Display::fmt(err, f),
            Self::ContactCardQuery(err) => fmt::Display::fmt(err, f),
            Self::ContactCardSet(err) => fmt::Display::fmt(err, f),
            Self::ContactCardChanges(err) => fmt::Display::fmt(err, f),
            Self::ContactCardCopy(err) => fmt::Display::fmt(err, f),
            Self::CalendarGet(err) => fmt::Display::fmt(err, f),
            Self::CalendarSet(err) => fmt::Display::fmt(err, f),
            Self::CalendarChanges(err) => fmt::Display::fmt(err, f),
            Self::CalendarEventGet(err) => fmt::Display::fmt(err, f),
            Self::CalendarEventQuery(err) => fmt::Display::fmt(err, f),
            Self::CalendarEventChanges(err) => fmt::Display::fmt(err, f),
            Self::CalendarEventSet(err) => fmt::Display::fmt(err, f),
            Self::MissingSession => {
                f.write_str("JMAP client missing session; call `session_get` first")
            }
            Self::Transport(err) => fmt::Display::fmt(err, f),
        }
    }
}

impl Error for JmapClientError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Send(err) => err.source(),
            Self::Get(err) => err.source(),
            Self::Set(err) => err.source(),
            Self::Changes(err) => err.source(),
            Self::Query(err) => err.source(),
            Self::QueryChanges(err) => err.source(),
            Self::SessionGet(err) => err.source(),
            Self::BlobUpload(err) => err.source(),
            Self::BlobDownload(err) => err.source(),
            Self::EventSource(err) => err.source(),
            Self::PushSubscriptionGet(err) => err.source(),
            Self::PushSubscriptionSet(err) => err.source(),
            Self::MailboxGet(err) => err.source(),
            Self::MailboxQuery(err) => err.source(),
            Self::MailboxSet(err) => err.source(),
            Self::MailboxChanges(err) => err.source(),
            Self::EmailGet(err) => err.source(),
            Self::EmailQuery(err) => err.source(),
            Self::EmailSet(err) => err.source(),
            Self::EmailChanges(err) => err.source(),
            Self::EmailCopy(err) => err.source(),
            Self::EmailImport(err) => err.source(),
            Self::EmailParse(err) => err.source(),
            Self::ThreadGet(err) => err.source(),
            Self::ThreadChanges(err) => err.source(),
            Self::IdentityGet(err) => err.source(),
            Self::IdentitySet(err) => err.source(),
            Self::EmailSubmissionGet(err) => err.source(),
            Self::EmailSubmissionQuery(err) => err.source(),
            Self::EmailSubmissionSet(err) => err.source(),
            Self::EmailSubmissionCancel(err) => err.source(),
            Self::VacationResponseGet(err) => err.source(),
            Self::VacationResponseSet(err) => err.source(),
            Self::AddressBookGet(err) => err.source(),
            Self::AddressBookSet(err) => err.source(),
            Self::AddressBookChanges(err) => err.source(),
            Self::ContactCardGet(err) => err.source(),
            Self::ContactCardQuery(err) => err.source(),
            Self::ContactCardSet(err) => err.source(),
            Self::ContactCardChanges(err) => err.source(),
            Self::ContactCardCopy(err) => err.source(),
            Self::CalendarGet(err) => err.source(),
            Self::CalendarSet(err) => err.source(),
            Self::CalendarChanges(err) => err.source(),
            Self::CalendarEventGet(err) => err.source(),
            Self::CalendarEventQuery(err) => err.source(),
            Self::CalendarEventChanges(err) => err.source(),
            Self::CalendarEventSet(err) => err.source(),
            Self::Transport(err) => err.source(),
            _ => None,
        }
    }
}

impl From<JmapSendError> for JmapClientError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapGetError> for JmapClientError {
    fn from(err: JmapGetError) -> Self {
        Self::Get(err)
    }
}

impl From<JmapSetError> for JmapClientError {
    fn from(err: JmapSetError) -> Self {
        Self::Set(err)
    }
}

impl From<JmapChangesError> for JmapClientError {
    fn from(err: JmapChangesError) -> Self {
        Self::Changes(err)
    }
}

impl From<JmapQueryError> for JmapClientError {
    fn from(err: JmapQueryError) -> Self {
        Self::Query(err)
    }
}

impl From<JmapQueryChangesError> for JmapClientError {
    fn from(err: JmapQueryChangesError) -> Self {
        Self::QueryChanges(err)
    }
}

impl From<JmapSessionGetError> for JmapClientError {
    fn from(err: JmapSessionGetError) -> Self {
        Self::SessionGet(err)
    }
}

impl From<JmapBlobUploadError> for JmapClientError {
    fn from(err: JmapBlobUploadError) -> Self {
        Self::BlobUpload(err)
    }
}

impl From<JmapBlobDownloadError> for JmapClientError {
    fn from(err: JmapBlobDownloadError) -> Self {
        Self::BlobDownload(err)
    }
}

impl From<JmapEventSourceError> for JmapClientError {
    fn from(err: JmapEventSourceError) -> Self {
        Self::EventSource(err)
    }
}

impl From<JmapPushSubscriptionGetError> for JmapClientError {
    fn from(err: JmapPushSubscriptionGetError) -> Self {
        Self::PushSubscriptionGet(err)
    }
}

impl From<JmapPushSubscriptionSetError> for JmapClientError {
    fn from(err: JmapPushSubscriptionSetError) -> Self {
        Self::PushSubscriptionSet(err)
    }
}

impl From<JmapMailboxGetError> for JmapClientError {
    fn from(err: JmapMailboxGetError) -> Self {
        Self::MailboxGet(err)
    }
}

impl From<JmapMailboxQueryError> for JmapClientError {
    fn from(err: JmapMailboxQueryError) -> Self {
        Self::MailboxQuery(err)
    }
}

impl From<JmapMailboxSetError> for JmapClientError {
    fn from(err: JmapMailboxSetError) -> Self {
        Self::MailboxSet(err)
    }
}

impl From<JmapMailboxChangesError> for JmapClientError {
    fn from(err: JmapMailboxChangesError) -> Self {
        Self::MailboxChanges(err)
    }
}

impl From<JmapEmailGetError> for JmapClientError {
    fn from(err: JmapEmailGetError) -> Self {
        Self::EmailGet(err)
    }
}

impl From<JmapEmailQueryError> for JmapClientError {
    fn from(err: JmapEmailQueryError) -> Self {
        Self::EmailQuery(err)
    }
}

impl From<JmapEmailSetError> for JmapClientError {
    fn from(err: JmapEmailSetError) -> Self {
        Self::EmailSet(err)
    }
}

impl From<JmapEmailChangesError> for JmapClientError {
    fn from(err: JmapEmailChangesError) -> Self {
        Self::EmailChanges(err)
    }
}

impl From<JmapEmailCopyError> for JmapClientError {
    fn from(err: JmapEmailCopyError) -> Self {
        Self::EmailCopy(err)
    }
}

impl From<JmapEmailImportError> for JmapClientError {
    fn from(err: JmapEmailImportError) -> Self {
        Self::EmailImport(err)
    }
}

impl From<JmapEmailParseError> for JmapClientError {
    fn from(err: JmapEmailParseError) -> Self {
        Self::EmailParse(err)
    }
}

impl From<JmapThreadGetError> for JmapClientError {
    fn from(err: JmapThreadGetError) -> Self {
        Self::ThreadGet(err)
    }
}

impl From<JmapThreadChangesError> for JmapClientError {
    fn from(err: JmapThreadChangesError) -> Self {
        Self::ThreadChanges(err)
    }
}

impl From<JmapIdentityGetError> for JmapClientError {
    fn from(err: JmapIdentityGetError) -> Self {
        Self::IdentityGet(err)
    }
}

impl From<JmapIdentitySetError> for JmapClientError {
    fn from(err: JmapIdentitySetError) -> Self {
        Self::IdentitySet(err)
    }
}

impl From<JmapEmailSubmissionGetError> for JmapClientError {
    fn from(err: JmapEmailSubmissionGetError) -> Self {
        Self::EmailSubmissionGet(err)
    }
}

impl From<JmapEmailSubmissionQueryError> for JmapClientError {
    fn from(err: JmapEmailSubmissionQueryError) -> Self {
        Self::EmailSubmissionQuery(err)
    }
}

impl From<JmapEmailSubmissionSetError> for JmapClientError {
    fn from(err: JmapEmailSubmissionSetError) -> Self {
        Self::EmailSubmissionSet(err)
    }
}

impl From<JmapEmailSubmissionCancelError> for JmapClientError {
    fn from(err: JmapEmailSubmissionCancelError) -> Self {
        Self::EmailSubmissionCancel(err)
    }
}

impl From<JmapVacationResponseGetError> for JmapClientError {
    fn from(err: JmapVacationResponseGetError) -> Self {
        Self::VacationResponseGet(err)
    }
}

impl From<JmapVacationResponseSetError> for JmapClientError {
    fn from(err: JmapVacationResponseSetError) -> Self {
        Self::VacationResponseSet(err)
    }
}

impl From<JmapAddressBookGetError> for JmapClientError {
    fn from(err: JmapAddressBookGetError) -> Self {
        Self::AddressBookGet(err)
    }
}

impl From<JmapAddressBookSetError> for JmapClientError {
    fn from(err: JmapAddressBookSetError) -> Self {
        Self::AddressBookSet(err)
    }
}

impl From<JmapAddressBookChangesError> for JmapClientError {
    fn from(err: JmapAddressBookChangesError) -> Self {
        Self::AddressBookChanges(err)
    }
}

impl From<JmapContactCardGetError> for JmapClientError {
    fn from(err: JmapContactCardGetError) -> Self {
        Self::ContactCardGet(err)
    }
}

impl From<JmapContactCardQueryError> for JmapClientError {
    fn from(err: JmapContactCardQueryError) -> Self {
        Self::ContactCardQuery(err)
    }
}

impl From<JmapContactCardSetError> for JmapClientError {
    fn from(err: JmapContactCardSetError) -> Self {
        Self::ContactCardSet(err)
    }
}

impl From<JmapContactCardChangesError> for JmapClientError {
    fn from(err: JmapContactCardChangesError) -> Self {
        Self::ContactCardChanges(err)
    }
}

impl From<JmapContactCardCopyError> for JmapClientError {
    fn from(err: JmapContactCardCopyError) -> Self {
        Self::ContactCardCopy(err)
    }
}

impl From<JmapCalendarGetError> for JmapClientError {
    fn from(err: JmapCalendarGetError) -> Self {
        Self::CalendarGet(err)
    }
}

impl From<JmapCalendarSetError> for JmapClientError {
    fn from(err: JmapCalendarSetError) -> Self {
        Self::CalendarSet(err)
    }
}

impl From<JmapCalendarChangesError> for JmapClientError {
    fn from(err: JmapCalendarChangesError) -> Self {
        Self::CalendarChanges(err)
    }
}

impl From<JmapCalendarEventGetError> for JmapClientError {
    fn from(err: JmapCalendarEventGetError) -> Self {
        Self::CalendarEventGet(err)
    }
}

impl From<JmapCalendarEventQueryError> for JmapClientError {
    fn from(err: JmapCalendarEventQueryError) -> Self {
        Self::CalendarEventQuery(err)
    }
}

impl From<JmapCalendarEventChangesError> for JmapClientError {
    fn from(err: JmapCalendarEventChangesError) -> Self {
        Self::CalendarEventChanges(err)
    }
}

impl From<JmapCalendarEventSetError> for JmapClientError {
    fn from(err: JmapCalendarEventSetError) -> Self {
        Self::CalendarEventSet(err)
    }
}
