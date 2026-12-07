//! # JMAP client surfaces
//!
//! Two traits and one implementation of them. [`JmapClient`] and
//! [`JmapClientAsync`] carry the method surface (`client` feature, no
//! std): implement `run`, which pumps a coroutine over io-http's [`Http`]
//! vocabulary against a transport, and the accessors to the session and
//! the credential, and inherit every method. [`JmapClientStd`] (`std`
//! feature) is the opinionated blocking implementation: io-http's
//! [`HttpClientStd`], an [`HttpLayer`] keeping one connection per origin
//! over pimalaya-stream's [`NetHost`].
//!
//! Run [`JmapClient::session_get`] once (or build the client with
//! [`JmapClientStd::connect`]) to read the session: the methods take the
//! account and the API URL from it. An upload or download URL on another
//! host than the API goes over a connection of its own, which the layer
//! keeps for the next request there.
//!
//! The crate picks no TLS provider: the application enables one on
//! pimalaya-stream (`rustls-ring`, `rustls-aws` or `native-tls`), and
//! feature unification hands it to the host. Without one, an `https`
//! request fails at its connection.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::client::{JmapClient, JmapClientStd};
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/jmap/session/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//!
//! let opts = Default::default();
//! let client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let session = client.session().unwrap();
//!
//! println!("logged in as {}", session.username);
//! ```
//!
//! [`NetHost`]: pimalaya_stream::net::NetHost
//! [`HttpLayer`]: io_http::layer::HttpLayer
//! [`HttpClientStd`]: io_http::client::HttpClientStd

#[cfg(feature = "std")]
use core::time::Duration;
use core::{error::Error, fmt, future::Future};

use alloc::{boxed::Box, collections::BTreeMap, string::String, sync::Arc, vec::Vec};

use io_free::io::Io;
#[cfg(feature = "std")]
use io_http::{
    client::{HTTP_READ_TIMEOUT, HttpClient, HttpClientError, HttpClientStd},
    coroutine::http_stream_close,
};
use io_http::{
    coroutine::{Http, HttpSendError, http_send_error},
    rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN,
};
#[cfg(feature = "std")]
use log::debug;
#[cfg(feature = "std")]
use pimalaya_stream::{net::NetHost, proxy::Proxy, tls::Tls};
use secrecy::SecretString;
use url::Url;

use crate::{
    calendars::{
        calendar::{changes::*, get::*, set::*},
        calendar_event::{changes::*, get::*, query::*, set::*},
    },
    rfc8620::{
        blob_download::*,
        blob_upload::*,
        changes::{JmapChangesError, JmapChangesOutput},
        event_source::{JmapCloseAfter, subscribe::*},
        get::JmapGetError,
        push_subscription::{get::*, set::*},
        query::JmapQueryError,
        query_changes::JmapQueryChangesError,
        request::{JmapRequest, JmapResponse},
        send::*,
        session::JmapSession,
        session_get::*,
        set::JmapSetError,
    },
    rfc8621::{
        email::{changes::*, copy::*, get::*, import::*, parse::*, query::*, set::*},
        email_submission::{cancel::*, get::*, query::*, set::*},
        identity::{get::*, set::*},
        mailbox::{changes::*, get::*, query::*, set::*},
        thread::{changes::*, get::*},
        vacation_response::{JmapVacationResponse, get::*, set::*},
    },
    rfc9610::{
        address_book::{changes::*, get::*, set::*},
        contact_card::{changes::*, copy::*, get::*, query::*, set::*},
    },
};

/// The vocabulary token every client method runs with.
pub const IO: Io<Http> = Io::new();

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
    /// A method needing the session ran before [`JmapClient::session_get`].
    MissingSession,
    /// The implementor's own transport failed.
    ///
    /// [`JmapClientStd`] answers its network failures to the coroutine,
    /// so they come back in its error; this variant is for failures
    /// outside any coroutine, such as a JNI upcall or a runtime-specific
    /// socket error.
    Transport(Box<dyn core::error::Error + Send + Sync>),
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

/// Maps the output of `coroutine` with `map`.
async fn jmap_map<F, T, E, U>(coroutine: F, map: impl FnOnce(T) -> U) -> Result<U, E>
where
    F: Future<Output = Result<T, E>>,
{
    coroutine.await.map(map)
}

/// Emits the [`JmapClient`] and [`JmapClientAsync`] method surfaces from a
/// single list of delegations.
///
/// Both traits carry the same one-line bodies, differing only in whether
/// they hand back a value or a future. Writing them twice is how two
/// implementations of one thing drift apart, so the list is written once
/// and expanded twice.
///
/// The invocation opens with `|session, auth|`, the names its coroutine
/// expressions give the session and the credential: each generated body
/// takes them out of the client first (see [`JmapClient::context`]), the
/// session shared and the credential copied, so that the coroutine
/// borrows nothing of the client `run` takes mutably.
/// A body may open with statements in `@{ .. }`, run before.
macro_rules! jmap_client_methods {
    (
        |$s:ident, $a:ident|
        $(
            $(#[$meta:meta])*
            fn $name:ident($($arg:ident: $ty:ty),* $(,)?) -> $out:ty {
                $(@{ $($prep:tt)* })?
                $coroutine:expr
            }
        )*
    ) => {
        /// Blocking JMAP method surface: implement [`run`], the session and
        /// credential accessors, and inherit every method.
        ///
        /// [`JmapClientStd`] (`std` feature) implements it over io-http's
        /// `HttpClientStd`; a caller whose transport is its own (a platform
        /// HTTP stack, a JNI upcall bridge, an in-memory test double)
        /// implements the same few methods, answering [`HttpSend`], the
        /// streaming requests and [`HttpRedirectDecide`], and gets the
        /// rest.
        ///
        /// [`run`] takes any future, as io-free pumps them: a coroutine of
        /// another vocabulary, or a future that is no coroutine at all,
        /// compiles and panics at its first resume. The methods below run
        /// over [`Http`].
        ///
        /// The host stamps the network profile: a method asks with the
        /// default [`NetProfile`], and a host serving several backends sets
        /// the profile of the one whose coroutine it runs on each request
        /// before answering it ([`HttpYield::set_profile`]).
        ///
        /// The coroutines read with no deadline of their own: [`run`]
        /// bounds each read, as [`JmapClientStd`] does with the
        /// `read_timeout` of its `HttpClientStd`, or a server gone silent
        /// blocks the run for ever.
        ///
        /// A host hands a 3xx response back unchanged and never follows it
        /// itself: every request carries the `Authorization` of
        /// [`Self::http_auth`], which following would send to an origin
        /// the coroutine never chose. A platform stack following redirects
        /// by default must have that turned off. The session discovery and
        /// the blob download alone follow redirects, the protocol putting
        /// them there: each asks [`HttpRedirectDecide`] first, proposing to
        /// follow with the credential on the same origin and to stop on
        /// another, and the host answers it to decide, or leaves it to
        /// io-http's layer, which replies the proposal
        /// ([`Self::session_get`], [`Self::blob_download`]). Any other
        /// method reads a 3xx as an unexpected redirect.
        ///
        /// A host may resend a safe request: io-http's layer, which
        /// [`JmapClientStd`] runs, sends a GET (the session, a blob
        /// download, the event source) once more on a new connection when
        /// a reused one fails before any byte of the response. It never
        /// sends a write again: every method call and every blob upload is
        /// a POST, which, lost that way, is written once and fails with the
        /// network error that lost it, which
        /// [`JmapClientError::http_send_error`] finds. Its first attempt
        /// may have landed, so read the state again before sending it
        /// again: sent again, a landed `Email/set` creation files the
        /// message twice, and a landed update guarded by `ifInState` reads
        /// as a `stateMismatch`.
        ///
        /// The trait is not dyn-compatible, because [`run`] is generic.
        ///
        /// [`run`]: Self::run
        /// [`HttpSend`]: io_http::coroutine::HttpSend
        /// [`HttpRedirectDecide`]: io_http::coroutine::HttpRedirectDecide
        /// [`HttpYield::set_profile`]: io_http::coroutine::HttpYield::set_profile
        /// [`NetProfile`]: io_free::net::NetProfile
        pub trait JmapClient {
            /// Runs a coroutine over [`Http`] to completion, answering its
            /// requests against the transport.
            fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, JmapClientError>
            where
                F: Future<Output = Result<T, E>>,
                JmapClientError: From<E>;

            /// The session the methods address, once read, shared with
            /// the coroutine of each method.
            fn session(&self) -> Option<&Arc<JmapSession>>;

            /// Keeps the session [`Self::session_get`] read.
            fn set_session(&mut self, session: Arc<JmapSession>);

            /// The `Authorization` header value every request carries.
            fn http_auth(&self) -> &SecretString;

            /// Maximum size in bytes of a blob read by
            /// [`Self::blob_download`]: [`HTTP_DEFAULT_MAX_BODY_LEN`] unless
            /// the implementation sets its own.
            fn max_blob_len(&self) -> usize {
                HTTP_DEFAULT_MAX_BODY_LEN
            }

            /// The session, shared, and a copy of the credential, for a
            /// coroutine to borrow while [`Self::run`] borrows the client.
            fn context(&self) -> Result<(Arc<JmapSession>, SecretString), JmapClientError> {
                let session = self.session().ok_or(JmapClientError::MissingSession)?;
                Ok((Arc::clone(session), self.http_auth().clone()))
            }

            /// Runs [`jmap_session_get`] and keeps the discovered session.
            ///
            /// `url` is either a base URL for `/.well-known/jmap` discovery
            /// or a direct session endpoint. A redirect asks the host to
            /// decide (`HttpRedirectDecide`), proposing to follow it with the
            /// credential when it keeps the origin and to stop otherwise, and
            /// is followed as decided, five times at most; one not followed
            /// fails with `SessionGet(UnexpectedRedirect)`.
            fn session_get(&mut self, url: &Url) -> Result<&JmapSession, JmapClientError> {
                let auth = self.http_auth().clone();
                let session = self.run(jmap_session_get(IO, &auth, url))?;
                self.set_session(Arc::new(session));

                let session = self.session().map(Arc::as_ref);
                session.ok_or(JmapClientError::MissingSession)
            }

            /// Uploads a blob to `upload_url` (RFC 8620 §6.1). The caller
            /// resolves the session's `uploadUrl` template
            /// ([`JmapSession::resolve_upload_url`]).
            fn blob_upload(
                &mut self,
                upload_url: &Url,
                content_type: &str,
                data: Vec<u8>,
            ) -> Result<JmapBlobUploadOutput, JmapClientError> {
                let auth = self.http_auth().clone();
                self.run(jmap_blob_upload(IO, &auth, upload_url, content_type, data))
            }

            /// Downloads a blob from `download_url` (RFC 8620 §6.2), bounded
            /// by [`Self::max_blob_len`]. The caller resolves the session's
            /// `downloadUrl` template ([`JmapSession::resolve_download_url`]).
            ///
            /// A redirect asks the host to decide (`HttpRedirectDecide`),
            /// proposing to follow it with the credential when it keeps the
            /// origin and to stop otherwise, and is followed as decided, five
            /// times at most; one leaving https, one not followed, or a sixth
            /// one, fails with `BlobDownload(UnexpectedRedirect)`.
            fn blob_download(&mut self, download_url: &Url) -> Result<Vec<u8>, JmapClientError> {
                let auth = self.http_auth().clone();
                let max_len = self.max_blob_len();
                self.run(jmap_blob_download(IO, &auth, download_url, max_len))
            }

            /// Reads `source` until its next StateChange or ping, `None` once
            /// the server ended the stream ([`jmap_event_source_next`]): a ping
            /// hands control back for the caller to stop or read on.
            fn event_source_next(
                &mut self,
                source: &mut JmapEventSource,
            ) -> Result<Option<JmapEventSourceEvent>, JmapClientError> {
                self.run(jmap_event_source_next(IO, source))
            }

            /// Ends `source` before the server did
            /// ([`jmap_event_source_close`]).
            fn event_source_close(&mut self, source: JmapEventSource) -> Result<(), JmapClientError> {
                self.run(jmap_event_source_close(IO, source))
            }

            $(
                $(#[$meta])*
                fn $name(&mut self, $($arg: $ty),*) -> Result<$out, JmapClientError> {
                    $($($prep)*)?
                    let (session, auth) = self.context()?;
                    self.run(async move {
                        let $s: &JmapSession = &session;
                        let $a = &auth;
                        $coroutine.await
                    })
                }
            )*
        }

        /// Async JMAP method surface, the [`JmapClient`] twin for callers
        /// whose transport is a future.
        ///
        /// The coroutines know nothing of the runtime: [`run`] answers their
        /// requests with the transport's own futures between two resumes.
        /// The `Send` bounds keep every method spawnable: a plain `async fn`
        /// in a trait cannot promise that the future it returns is `Send`,
        /// so the return types are spelled out as `impl Future<..> + Send`,
        /// with `Send` as a supertrait so `&mut Self` carries through, as
        /// io-http's `HttpClientAsync`. [`JmapClient`] carries no such bound:
        /// a blocking call returns a value, and requiring `Send` there would
        /// exclude a client built on a thread-affine handle.
        ///
        /// What [`JmapClient`] says of the profile, of the read deadline, of
        /// redirects and of resends holds here: a host stamps the profile
        /// ([`HttpYield::set_profile`]), bounds each read, hands a 3xx
        /// response back unchanged, never following it, answering
        /// [`HttpRedirectDecide`] to decide a redirect of the session
        /// discovery or of a blob download, and never sends a method call
        /// or an upload twice.
        ///
        /// [`run`]: Self::run
        /// [`HttpRedirectDecide`]: io_http::coroutine::HttpRedirectDecide
        /// [`HttpYield::set_profile`]: io_http::coroutine::HttpYield::set_profile
        pub trait JmapClientAsync: Send {
            /// Runs a coroutine over [`Http`] to completion, answering its
            /// requests against the transport.
            fn run<F, T, E>(
                &mut self,
                coroutine: F,
            ) -> impl Future<Output = Result<T, JmapClientError>> + Send
            where
                F: Future<Output = Result<T, E>> + Send,
                T: Send,
                E: Send,
                JmapClientError: From<E>;

            /// The session the methods address, once read, shared with
            /// the coroutine of each method.
            fn session(&self) -> Option<&Arc<JmapSession>>;

            /// Keeps the session [`Self::session_get`] read.
            fn set_session(&mut self, session: Arc<JmapSession>);

            /// The `Authorization` header value every request carries.
            fn http_auth(&self) -> &SecretString;

            /// Maximum size in bytes of a blob read by
            /// [`Self::blob_download`]: [`HTTP_DEFAULT_MAX_BODY_LEN`] unless
            /// the implementation sets its own.
            fn max_blob_len(&self) -> usize {
                HTTP_DEFAULT_MAX_BODY_LEN
            }

            /// The session, shared, and a copy of the credential, for a
            /// coroutine to borrow while [`Self::run`] borrows the client.
            fn context(&self) -> Result<(Arc<JmapSession>, SecretString), JmapClientError> {
                let session = self.session().ok_or(JmapClientError::MissingSession)?;
                Ok((Arc::clone(session), self.http_auth().clone()))
            }

            /// Runs [`jmap_session_get`] and keeps the discovered session.
            fn session_get(
                &mut self,
                url: &Url,
            ) -> impl Future<Output = Result<&JmapSession, JmapClientError>> + Send {
                let auth = self.http_auth().clone();

                async move {
                    let session = self.run(jmap_session_get(IO, &auth, url)).await?;
                    self.set_session(Arc::new(session));

                    let session = self.session().map(Arc::as_ref);
                    session.ok_or(JmapClientError::MissingSession)
                }
            }

            /// Uploads a blob to `upload_url` (RFC 8620 §6.1).
            fn blob_upload(
                &mut self,
                upload_url: &Url,
                content_type: &str,
                data: Vec<u8>,
            ) -> impl Future<Output = Result<JmapBlobUploadOutput, JmapClientError>> + Send {
                let auth = self.http_auth().clone();

                async move {
                    let upload = jmap_blob_upload(IO, &auth, upload_url, content_type, data);
                    self.run(upload).await
                }
            }

            /// Downloads a blob from `download_url` (RFC 8620 §6.2), bounded
            /// by [`Self::max_blob_len`].
            fn blob_download(
                &mut self,
                download_url: &Url,
            ) -> impl Future<Output = Result<Vec<u8>, JmapClientError>> + Send {
                let auth = self.http_auth().clone();
                let max_len = self.max_blob_len();

                async move {
                    let download = jmap_blob_download(IO, &auth, download_url, max_len);
                    self.run(download).await
                }
            }

            /// Reads `source` until its next StateChange or ping, `None` once
            /// the server ended the stream.
            fn event_source_next(
                &mut self,
                source: &mut JmapEventSource,
            ) -> impl Future<Output = Result<Option<JmapEventSourceEvent>, JmapClientError>> + Send
            {
                async move { self.run(jmap_event_source_next(IO, source)).await }
            }

            /// Ends `source` before the server did.
            fn event_source_close(
                &mut self,
                source: JmapEventSource,
            ) -> impl Future<Output = Result<(), JmapClientError>> + Send {
                async move { self.run(jmap_event_source_close(IO, source)).await }
            }

            $(
                $(#[$meta])*
                fn $name(
                    &mut self,
                    $($arg: $ty),*
                ) -> impl Future<Output = Result<$out, JmapClientError>> + Send {
                    $($($prep)*)?
                    let context = self.context();

                    async move {
                        let (session, auth) = context?;
                        let coroutine = async move {
                            let $s: &JmapSession = &session;
                            let $a = &auth;
                            $coroutine.await
                        };

                        self.run(coroutine).await
                    }
                }
            )*
        }
    };
}

jmap_client_methods! {
    |session, auth|

    /// Sends a raw JMAP request to the session's API URL and returns the
    /// raw [`JmapResponse`]. Useful for passthrough CLIs and ad-hoc
    /// requests with custom `using` capabilities.
    fn raw(request: JmapRequest) -> JmapResponse {
        jmap_send(IO, auth, &session.api_url, &request)
    }

    /// Subscribes to the session's Event Source
    /// ([`jmap_event_source_open`]); read it with
    /// [`Self::event_source_next`].
    fn event_source_open(
        types: &[&str],
        ping_seconds: u64,
        close_after: JmapCloseAfter,
        opts: JmapEventSourceOptions,
    ) -> JmapEventSource {
        jmap_event_source_open(IO, session, auth, types, ping_seconds, close_after, opts)
    }

    /// `PushSubscription/get` ([`jmap_push_subscription_get`]).
    fn push_subscription_get(
        opts: JmapPushSubscriptionGetOptions,
    ) -> JmapPushSubscriptionGetOutput {
        jmap_push_subscription_get(IO, session, auth, opts)
    }

    /// `PushSubscription/set` ([`jmap_push_subscription_set`]).
    fn push_subscription_set(
        args: JmapPushSubscriptionSetArgs,
    ) -> JmapPushSubscriptionSetOutput {
        jmap_push_subscription_set(IO, session, auth, args)
    }

    /// `Mailbox/get` ([`jmap_mailbox_get`]).
    fn mailbox_get(opts: JmapMailboxGetOptions) -> JmapMailboxGetOutput {
        jmap_mailbox_get(IO, session, auth, opts)
    }

    /// Batched `Mailbox/query` + `Mailbox/get` ([`jmap_mailbox_query`]).
    fn mailbox_query(opts: JmapMailboxQueryOptions) -> JmapMailboxQueryOutput {
        jmap_mailbox_query(IO, session, auth, opts)
    }

    /// `Mailbox/set` ([`jmap_mailbox_set`]).
    fn mailbox_set(args: JmapMailboxSetArgs) -> JmapMailboxSetOutput {
        jmap_mailbox_set(IO, session, auth, args)
    }

    /// `Mailbox/changes` ([`jmap_mailbox_changes`]).
    fn mailbox_changes(
        since_state: impl Into<String>,
        opts: JmapMailboxChangesOptions,
    ) -> JmapChangesOutput {
        @{ let since_state: String = since_state.into(); }
        jmap_mailbox_changes(IO, session, auth, since_state, opts)
    }

    /// `Email/get` ([`jmap_email_get`]).
    fn email_get(ids: Vec<String>, opts: JmapEmailGetOptions) -> JmapEmailGetOutput {
        jmap_email_get(IO, session, auth, ids, opts)
    }

    /// Batched `Email/query` + `Email/get` ([`jmap_email_query`]).
    fn email_query(opts: JmapEmailQueryOptions) -> JmapEmailQueryOutput {
        jmap_email_query(IO, session, auth, opts)
    }

    /// `Email/set` ([`jmap_email_set`]).
    fn email_set(args: JmapEmailSetArgs) -> JmapEmailSetOutput {
        jmap_email_set(IO, session, auth, args)
    }

    /// `Email/changes` ([`jmap_email_changes`]).
    fn email_changes(
        since_state: impl Into<String>,
        opts: JmapEmailChangesOptions,
    ) -> JmapChangesOutput {
        @{ let since_state: String = since_state.into(); }
        jmap_email_changes(IO, session, auth, since_state, opts)
    }

    /// `Email/copy` ([`jmap_email_copy`]).
    fn email_copy(
        from_account_id: impl Into<String>,
        emails: BTreeMap<String, JmapEmailCopyArgs>,
    ) -> JmapEmailCopyOutput {
        @{ let from_account_id: String = from_account_id.into(); }
        jmap_email_copy(IO, session, auth, from_account_id, emails)
    }

    /// `Email/import` ([`jmap_email_import`]).
    fn email_import(emails: BTreeMap<String, JmapEmailImportArgs>) -> JmapEmailImportOutput {
        jmap_email_import(IO, session, auth, emails)
    }

    /// `Email/parse` ([`jmap_email_parse`]).
    fn email_parse(blob_ids: Vec<String>, opts: JmapEmailParseOptions) -> JmapEmailParseOutput {
        jmap_email_parse(IO, session, auth, blob_ids, opts)
    }

    /// `Thread/get` ([`jmap_thread_get`]).
    fn thread_get(ids: Vec<String>) -> JmapThreadGetOutput {
        jmap_thread_get(IO, session, auth, ids)
    }

    /// `Thread/changes` ([`jmap_thread_changes`]).
    fn thread_changes(
        since_state: impl Into<String>,
        opts: JmapThreadChangesOptions,
    ) -> JmapChangesOutput {
        @{ let since_state: String = since_state.into(); }
        jmap_thread_changes(IO, session, auth, since_state, opts)
    }

    /// `Identity/get` ([`jmap_identity_get`]).
    fn identity_get(opts: JmapIdentityGetOptions) -> JmapIdentityGetOutput {
        jmap_identity_get(IO, session, auth, opts)
    }

    /// `Identity/set` ([`jmap_identity_set`]).
    fn identity_set(args: JmapIdentitySetArgs) -> JmapIdentitySetOutput {
        jmap_identity_set(IO, session, auth, args)
    }

    /// `EmailSubmission/get` ([`jmap_email_submission_get`]).
    fn email_submission_get(
        opts: JmapEmailSubmissionGetOptions,
    ) -> JmapEmailSubmissionGetOutput {
        jmap_email_submission_get(IO, session, auth, opts)
    }

    /// Batched `EmailSubmission/query` + `EmailSubmission/get`
    /// ([`jmap_email_submission_query`]).
    fn email_submission_query(
        opts: JmapEmailSubmissionQueryOptions,
    ) -> JmapEmailSubmissionQueryOutput {
        jmap_email_submission_query(IO, session, auth, opts)
    }

    /// `EmailSubmission/set` ([`jmap_email_submission_set`]).
    fn email_submission_set(
        args: impl Into<JmapEmailSubmissionSetArgs>,
    ) -> JmapEmailSubmissionSetOutput {
        @{ let args: JmapEmailSubmissionSetArgs = args.into(); }
        jmap_email_submission_set(IO, session, auth, args)
    }

    /// `EmailSubmission/set` with `undoStatus: "canceled"`
    /// ([`jmap_email_submission_cancel`]).
    fn email_submission_cancel(ids: Vec<String>) -> JmapEmailSubmissionCancelOutput {
        jmap_email_submission_cancel(IO, session, auth, ids)
    }

    /// `VacationResponse/get` ([`jmap_vacation_response_get`]); returns
    /// the singleton, if any.
    fn vacation_response_get() -> Option<JmapVacationResponse> {
        jmap_map(jmap_vacation_response_get(IO, session, auth), |out| {
            out.vacation_response
        })
    }

    /// `VacationResponse/set` ([`jmap_vacation_response_set`]); returns
    /// the updated singleton if the server echoed it back.
    fn vacation_response_set(
        patch: JmapVacationResponseUpdate,
    ) -> Option<JmapVacationResponse> {
        jmap_map(jmap_vacation_response_set(IO, session, auth, patch), |out| {
            out.updated
        })
    }

    /// `AddressBook/get` ([`jmap_address_book_get`]).
    fn address_book_get(opts: JmapAddressBookGetOptions) -> JmapAddressBookGetOutput {
        jmap_address_book_get(IO, session, auth, opts)
    }

    /// `AddressBook/set` ([`jmap_address_book_set`]).
    fn address_book_set(args: JmapAddressBookSetArgs) -> JmapAddressBookSetOutput {
        jmap_address_book_set(IO, session, auth, args)
    }

    /// `AddressBook/changes` ([`jmap_address_book_changes`]).
    fn address_book_changes(
        since_state: impl Into<String>,
        opts: JmapAddressBookChangesOptions,
    ) -> JmapChangesOutput {
        @{ let since_state: String = since_state.into(); }
        jmap_address_book_changes(IO, session, auth, since_state, opts)
    }

    /// `ContactCard/get` ([`jmap_contact_card_get`]).
    fn contact_card_get(opts: JmapContactCardGetOptions) -> JmapContactCardGetOutput {
        jmap_contact_card_get(IO, session, auth, opts)
    }

    /// Batched `ContactCard/query` + `ContactCard/get`
    /// ([`jmap_contact_card_query`]).
    fn contact_card_query(opts: JmapContactCardQueryOptions) -> JmapContactCardQueryOutput {
        jmap_contact_card_query(IO, session, auth, opts)
    }

    /// `ContactCard/set` ([`jmap_contact_card_set`]).
    fn contact_card_set(args: JmapContactCardSetArgs) -> JmapContactCardSetOutput {
        jmap_contact_card_set(IO, session, auth, args)
    }

    /// `ContactCard/changes` ([`jmap_contact_card_changes`]).
    fn contact_card_changes(
        since_state: impl Into<String>,
        opts: JmapContactCardChangesOptions,
    ) -> JmapChangesOutput {
        @{ let since_state: String = since_state.into(); }
        jmap_contact_card_changes(IO, session, auth, since_state, opts)
    }

    /// `ContactCard/copy` ([`jmap_contact_card_copy`]).
    fn contact_card_copy(
        from_account_id: impl Into<String>,
        cards: BTreeMap<String, JmapContactCardCopyArgs>,
    ) -> JmapContactCardCopyOutput {
        @{ let from_account_id: String = from_account_id.into(); }
        jmap_contact_card_copy(IO, session, auth, from_account_id, cards)
    }

    /// `Calendar/get` ([`jmap_calendar_get`]).
    fn calendar_get(opts: JmapCalendarGetOptions) -> JmapCalendarGetOutput {
        jmap_calendar_get(IO, session, auth, opts)
    }

    /// `Calendar/set` ([`jmap_calendar_set`]).
    fn calendar_set(args: JmapCalendarSetArgs) -> JmapCalendarSetOutput {
        jmap_calendar_set(IO, session, auth, args)
    }

    /// `Calendar/changes` ([`jmap_calendar_changes`]).
    fn calendar_changes(
        since_state: impl Into<String>,
        opts: JmapCalendarChangesOptions,
    ) -> JmapChangesOutput {
        @{ let since_state: String = since_state.into(); }
        jmap_calendar_changes(IO, session, auth, since_state, opts)
    }

    /// `CalendarEvent/get` ([`jmap_calendar_event_get`]).
    fn calendar_event_get(opts: JmapCalendarEventGetOptions) -> JmapCalendarEventGetOutput {
        jmap_calendar_event_get(IO, session, auth, opts)
    }

    /// Batched `CalendarEvent/query` + `CalendarEvent/get`
    /// ([`jmap_calendar_event_query`]).
    fn calendar_event_query(
        opts: JmapCalendarEventQueryOptions,
    ) -> JmapCalendarEventQueryOutput {
        jmap_calendar_event_query(IO, session, auth, opts)
    }

    /// `CalendarEvent/changes` ([`jmap_calendar_event_changes`]).
    fn calendar_event_changes(
        since_state: impl Into<String>,
        opts: JmapCalendarEventChangesOptions,
    ) -> JmapChangesOutput {
        @{ let since_state: String = since_state.into(); }
        jmap_calendar_event_changes(IO, session, auth, since_state, opts)
    }

    /// `CalendarEvent/set` ([`jmap_calendar_event_set`]).
    fn calendar_event_set(args: JmapCalendarEventSetArgs) -> JmapCalendarEventSetOutput {
        jmap_calendar_event_set(IO, session, auth, args)
    }
}

#[cfg(feature = "std")]
/// Optional settings for [`JmapClientStd`].
///
/// Named after [`JmapClientStd::connect`], which reads the session as it
/// builds the client.
///
/// The default uses the TLS backend default, resolves the proxy from the
/// environment and waits [`HTTP_READ_TIMEOUT`] for a read.
#[derive(Clone, Debug)]
pub struct JmapClientStdConnectOptions {
    /// How `https` connections are secured. A non-empty `tls.rustls.alpn`
    /// replaces the ALPN protocols offered; empty, the default, offers
    /// [`JmapClientStd::default_alpn`] (`http/1.1`).
    pub tls: Tls,
    /// How the connections reach the server: [`Proxy::System`] resolves it
    /// from the environment, [`Proxy::None`] connects directly.
    pub proxy: Proxy,
    /// How long a read waits for the server, `None` waiting for ever.
    ///
    /// Defaults to [`HTTP_READ_TIMEOUT`] (60 s): a server gone silent fails
    /// the request as lost rather than blocking it. An Event Source
    /// subscription asks a `ping` under it.
    pub read_timeout: Option<Duration>,
}

#[cfg(feature = "std")]
impl Default for JmapClientStdConnectOptions {
    fn default() -> Self {
        Self {
            tls: Tls::default(),
            proxy: Proxy::default(),
            read_timeout: Some(HTTP_READ_TIMEOUT),
        }
    }
}

#[cfg(feature = "std")]
/// Std-blocking JMAP client: io-http's [`HttpClientStd`], keeping one
/// connection per origin, plus the credential and the session.
///
/// It keeps a watch on every [`JmapEventSource`] its
/// [`JmapClient::event_source_open`] gave: one dropped unclosed (a caller
/// bailing out with `?` or `break`) has its stream closed before the next
/// request runs, its connection with it. A source opened by running
/// [`jmap_event_source_open`] through [`JmapClient::run`] has no such
/// watch, and keeps its connection until closed or the client is dropped.
pub struct JmapClientStd {
    http: HttpClientStd,
    /// The `Authorization` header value every request carries.
    pub http_auth: SecretString,
    /// The session read by [`JmapClient::session_get`], if any, shared
    /// with the coroutine of each method.
    pub session: Option<Arc<JmapSession>>,
    /// Maximum size in bytes of a blob read by
    /// [`JmapClient::blob_download`]. Defaults to
    /// [`HTTP_DEFAULT_MAX_BODY_LEN`].
    pub max_blob_len: usize,
    /// The Event Sources opened and not known to have ended.
    sources: Vec<JmapEventSourceLease>,
}

#[cfg(feature = "std")]
impl JmapClient for JmapClientStd {
    fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, JmapClientError>
    where
        F: Future<Output = Result<T, E>>,
        JmapClientError: From<E>,
    {
        self.close_dropped_sources();

        let coroutine = async { Ok::<_, HttpClientError>(coroutine.await) };

        match self.http.run(coroutine) {
            Ok(output) => Ok(output?),
            Err(err) => Err(JmapClientError::Transport(Box::new(err))),
        }
    }

    fn session(&self) -> Option<&Arc<JmapSession>> {
        self.session.as_ref()
    }

    fn set_session(&mut self, session: Arc<JmapSession>) {
        self.session = Some(session);
    }

    fn http_auth(&self) -> &SecretString {
        &self.http_auth
    }

    fn max_blob_len(&self) -> usize {
        self.max_blob_len
    }

    /// Subscribes to the session's Event Source
    /// ([`jmap_event_source_open`]), keeping a watch on the source to
    /// close its stream at the next request once dropped unclosed.
    fn event_source_open(
        &mut self,
        types: &[&str],
        ping_seconds: u64,
        close_after: JmapCloseAfter,
        opts: JmapEventSourceOptions,
    ) -> Result<JmapEventSource, JmapClientError> {
        let (session, auth) = self.context()?;
        let open =
            jmap_event_source_open(IO, &session, &auth, types, ping_seconds, close_after, opts);

        let source = self.run(open)?;
        self.sources.push(source.lease());
        Ok(source)
    }
}

#[cfg(feature = "std")]
impl JmapClientStd {
    /// Builds a client sending `http_auth` with every request, its
    /// connections opened with the TLS and the proxy of `opts` as the
    /// requests need them. Nothing is sent: run
    /// [`JmapClient::session_get`] next, or use [`Self::connect`].
    pub fn new(http_auth: SecretString, opts: JmapClientStdConnectOptions) -> Self {
        let JmapClientStdConnectOptions {
            tls,
            proxy,
            read_timeout,
        } = opts;

        let alpn = tls.rustls.alpn.clone();
        let mut http = HttpClientStd::new(NetHost::new(tls, proxy));
        http.read_timeout = read_timeout;

        if !alpn.is_empty() {
            http.layer().alpn = alpn;
        }

        Self {
            http,
            http_auth,
            session: None,
            max_blob_len: HTTP_DEFAULT_MAX_BODY_LEN,
            sources: Vec::new(),
        }
    }

    /// Builds a client around an already-discovered [`JmapSession`],
    /// skipping [`JmapClient::session_get`].
    pub fn from_parts(
        http_auth: SecretString,
        session: Arc<JmapSession>,
        opts: JmapClientStdConnectOptions,
    ) -> Self {
        let mut client = Self::new(http_auth, opts);
        client.session = Some(session);
        client
    }

    /// Builds a client and reads the session at `url`, a base URL for
    /// `/.well-known/jmap` discovery or a direct session endpoint, `http`
    /// or `https`.
    pub fn connect(
        url: &Url,
        http_auth: SecretString,
        opts: JmapClientStdConnectOptions,
    ) -> Result<Self, JmapClientError> {
        let mut client = Self::new(http_auth, opts);
        client.session_get(url)?;
        Ok(client)
    }

    /// Default ALPN list for JMAP TLS handshakes: `["http/1.1"]` (JMAP rides
    /// on HTTP/1.1). Exposed so config-based callers can share one source of
    /// truth.
    pub fn default_alpn() -> Vec<String> {
        HttpClientStd::default_alpn()
    }

    /// The HTTP client answering the requests: its layer (ALPN, head limit,
    /// probe) and its read timeout are the JMAP client's.
    pub fn http(&mut self) -> &mut HttpClientStd {
        &mut self.http
    }

    /// Closes the stream of every source dropped before its end, and
    /// forgets the sources that ended.
    ///
    /// A close failing is dropped: io-http's layer forgets the stream and
    /// closes its connection either way.
    fn close_dropped_sources(&mut self) {
        let mut i = 0;

        while let Some(source) = self.sources.get(i) {
            if source.is_done() {
                self.sources.swap_remove(i);
                continue;
            }

            if !source.is_dropped() {
                i += 1;
                continue;
            }

            let stream = self.sources.swap_remove(i).stream;
            debug!("close the stream of a dropped JMAP event source");
            let _ = self.http.run(http_stream_close(IO, stream));
        }
    }
}

#[cfg(feature = "std")]
impl fmt::Debug for JmapClientStd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JmapClientStd")
            .field("http_auth", &self.http_auth)
            .field("session", &self.session)
            .field("max_blob_len", &self.max_blob_len)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use core::{future::Future, mem};

    use alloc::{borrow::ToOwned, boxed::Box, string::String, sync::Arc, vec, vec::Vec};

    use io_free::net::NetError;
    use io_http::{
        client::HttpClientError,
        coroutine::{HttpOutput, HttpSendError},
        rfc9112::send::Http11SendError,
    };
    use secrecy::SecretString;
    use url::Url;

    use crate::{
        client::{JmapClient, JmapClientAsync, JmapClientError},
        rfc8620::{
            event_source::{JmapCloseAfter, subscribe::JmapEventSourceOptions},
            session::JmapSession,
            session_get::JmapSessionGetError,
        },
        script::*,
    };

    /// A client answering each request with the next canned reply, and
    /// keeping the request lines it was asked.
    struct Scripted {
        replies: Vec<HttpOutput<'static>>,
        lines: Vec<String>,
        session: Option<Arc<JmapSession>>,
        /// How many hold the session as each run starts, the client
        /// included.
        holders: Vec<usize>,
        http_auth: SecretString,
    }

    impl JmapClient for Scripted {
        fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, JmapClientError>
        where
            F: Future<Output = Result<T, E>>,
            JmapClientError: From<E>,
        {
            let holders = self.session.as_ref().map(Arc::strong_count);
            self.holders.extend(holders);

            let run = script(coroutine, mem::take(&mut self.replies));

            for request in run.requests() {
                let wire = wire(request);
                self.lines.extend(wire.lines().next().map(str::to_owned));
            }

            Ok(run.output?)
        }

        fn session(&self) -> Option<&Arc<JmapSession>> {
            self.session.as_ref()
        }

        fn set_session(&mut self, session: Arc<JmapSession>) {
            self.session = Some(session);
        }

        fn http_auth(&self) -> &SecretString {
            &self.http_auth
        }
    }

    /// Runs a session discovery on `https://mail.example.com` against
    /// `replies`, returning its result and the request lines written.
    fn session_get(
        replies: Vec<HttpOutput<'static>>,
    ) -> (Result<String, JmapClientError>, Vec<String>) {
        let mut client = Scripted {
            replies,
            lines: Vec::new(),
            session: None,
            holders: Vec::new(),
            http_auth: SecretString::from("Bearer t"),
        };
        let url: Url = "https://mail.example.com".parse().unwrap();

        let username = client
            .session_get(&url)
            .map(|session| session.username.clone());

        (username, client.lines)
    }

    fn redirect(location: &str, extra: &[(&str, &str)]) -> HttpOutput<'static> {
        let mut headers = vec![("Location", location)];
        headers.extend_from_slice(extra);
        send_with(301, &headers)
    }

    fn session() -> HttpOutput<'static> {
        let body = br#"{
            "capabilities": {}, "accounts": {}, "primaryAccounts": {}, "username": "alice",
            "apiUrl": "https://mail.example.com/jmap/", "downloadUrl": "", "uploadUrl": "",
            "eventSourceUrl": "", "state": "s"
        }"#;

        ok(body)
    }

    #[test]
    fn session_get_follows_a_same_origin_redirect() {
        let (username, requests) = session_get(vec![redirect("/jmap/session", &[]), session()]);

        assert_eq!(username.unwrap(), "alice");
        assert_eq!(
            requests,
            [
                "GET /.well-known/jmap HTTP/1.1",
                "GET /jmap/session HTTP/1.1"
            ]
        );
    }

    #[test]
    fn session_get_refuses_a_cross_origin_redirect() {
        let location = "https://other.example.com/jmap/session";
        let (username, requests) = session_get(vec![redirect(location, &[])]);

        assert!(matches!(
            username,
            Err(JmapClientError::SessionGet(JmapSessionGetError::UnexpectedRedirect(url)))
                if url.as_str() == location
        ));
        assert_eq!(requests.len(), 1);
    }

    /// The connection is the host's: a redirect closing it is followed
    /// on a new one, which the layer opens.
    #[test]
    fn session_get_follows_a_redirect_closing_the_connection() {
        let reply = redirect("/jmap/session", &[("Connection", "close")]);
        let (username, requests) = session_get(vec![reply, session()]);

        assert_eq!(username.unwrap(), "alice");
        assert_eq!(requests.len(), 2);
    }

    #[test]
    fn session_get_stops_after_five_redirects() {
        let replies = (0..6).map(|_| redirect("/jmap/session", &[])).collect();
        let (username, requests) = session_get(replies);

        assert!(matches!(
            username,
            Err(JmapClientError::SessionGet(
                JmapSessionGetError::UnexpectedRedirect(_)
            ))
        ));
        assert_eq!(requests.len(), 6);
    }

    /// An async client whose transport is never reached.
    struct Detached {
        http_auth: SecretString,
    }

    impl JmapClientAsync for Detached {
        async fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, JmapClientError>
        where
            F: Future<Output = Result<T, E>> + Send,
            T: Send,
            E: Send,
            JmapClientError: From<E>,
        {
            drop(coroutine);
            Err(JmapClientError::MissingSession)
        }

        fn session(&self) -> Option<&Arc<JmapSession>> {
            None
        }

        fn set_session(&mut self, _session: Arc<JmapSession>) {}

        fn http_auth(&self) -> &SecretString {
            &self.http_auth
        }
    }

    fn assert_send<T: Send>(_: T) {}

    /// The futures of the async twin move onto a spawned task.
    #[test]
    fn async_methods_are_send() {
        let mut client = Detached {
            http_auth: SecretString::from("Bearer t"),
        };
        let url: Url = "https://mail.example.com".parse().unwrap();
        let opts = JmapEventSourceOptions::default();

        assert_send(client.session_get(&url));
        assert_send(client.mailbox_get(Default::default()));
        assert_send(client.email_changes("s1", Default::default()));
        assert_send(client.event_source_open(&["Email"], 30, JmapCloseAfter::State, opts));
        assert_send(client.blob_download(&url));
    }

    #[test]
    fn a_method_before_the_session_fails_without_a_request() {
        let mut client = Scripted {
            replies: Vec::new(),
            lines: Vec::new(),
            session: None,
            holders: Vec::new(),
            http_auth: SecretString::from("Bearer t"),
        };

        let err = client.mailbox_get(Default::default()).unwrap_err();

        assert!(matches!(err, JmapClientError::MissingSession));
        assert!(client.lines.is_empty());
    }

    /// A client whose session names the mail account `A`, answering with
    /// `replies`.
    fn with_session(replies: Vec<HttpOutput<'static>>) -> Scripted {
        let session = serde_json::json!({
            "username": "alice",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
            "capabilities": {},
            "apiUrl": "https://mail.example.com/jmap/",
            "downloadUrl": "",
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": "s",
        });

        Scripted {
            replies,
            lines: Vec::new(),
            session: Some(Arc::new(serde_json::from_value(session).unwrap())),
            holders: Vec::new(),
            http_auth: SecretString::from("Bearer t"),
        }
    }

    /// A method hands its coroutine the session the client holds, not a
    /// copy of it: each run starts with the coroutine holding it beside
    /// the client, which keeps the one allocation.
    #[test]
    fn a_method_shares_the_session_with_its_coroutine() {
        let mut client = with_session(vec![send(403, b"")]);
        let session = client.session.as_ref().map(Arc::as_ptr);

        client.mailbox_get(Default::default()).unwrap_err();
        client.replies = vec![send(403, b"")];
        client
            .email_get(Vec::new(), Default::default())
            .unwrap_err();

        assert_eq!(client.holders, [2, 2]);
        assert_eq!(client.session.as_ref().map(Arc::as_ptr), session);
        assert_eq!(client.session.as_ref().map(Arc::strong_count), Some(1));
    }

    /// The same network failure reads the same whatever the method, and a
    /// failure of JMAP's own reads as none.
    #[test]
    fn http_send_error_tells_the_network_from_a_refusal() {
        let connect = fail(HttpSendError::Connect(NetError::TimedOut));
        let mut client = with_session(vec![connect]);
        let err = client.mailbox_set(Default::default()).unwrap_err();
        assert!(
            matches!(err.http_send_error(), Some(HttpSendError::Connect(_))),
            "{err:?}"
        );

        let lost = fail(HttpSendError::Net(NetError::Eof));
        let mut client = with_session(vec![lost]);
        let err = client
            .email_get(Vec::new(), Default::default())
            .unwrap_err();
        assert!(
            matches!(err.http_send_error(), Some(HttpSendError::Net(_))),
            "{err:?}"
        );

        let cut = fail(HttpSendError::Send(Http11SendError::Eof));
        let mut client = with_session(vec![cut]);
        let url: Url = "https://mail.example.com/blob".parse().unwrap();
        let err = client.blob_download(&url).unwrap_err();
        assert!(
            matches!(err.http_send_error(), Some(HttpSendError::Send(_))),
            "{err:?}"
        );

        let mut client = with_session(vec![send(403, b"")]);
        let err = client.mailbox_get(Default::default()).unwrap_err();
        assert!(err.http_send_error().is_none(), "{err:?}");

        let transport = HttpClientError::Send(HttpSendError::Net(NetError::Interrupted));
        let err = JmapClientError::Transport(Box::new(transport));
        assert!(matches!(
            err.http_send_error(),
            Some(HttpSendError::Net(NetError::Interrupted))
        ));

        assert!(JmapClientError::MissingSession.http_send_error().is_none());
    }

    /// A request refused before any byte of it was sent (a scheme the
    /// layer does not speak, a credential breaking the head, a URL with no
    /// host) is no failure of the exchange, whoever refused it.
    #[test]
    fn http_send_error_is_none_for_a_refusal() {
        use io_free::io::Io;
        use io_http::{coroutine::Http, rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN};

        use crate::rfc8620::blob_download::jmap_blob_download;

        let max = HTTP_DEFAULT_MAX_BODY_LEN;
        let auth = SecretString::from("Bearer t");
        let ftp: Url = "ftp://mail.example.com/blob".parse().unwrap();
        let download = jmap_blob_download(Io::<Http>::new(), &auth, &ftp, max);
        let err = JmapClientError::from(layered(download, &[]).0.unwrap_err());
        assert!(err.http_send_error().is_none(), "{err:?}");

        let injected = SecretString::from("Bearer t\r\nX-Injected: 1");
        let url: Url = "https://mail.example.com/blob".parse().unwrap();
        let download = jmap_blob_download(Io::<Http>::new(), &injected, &url, max);
        let err = JmapClientError::from(layered(download, &[]).0.unwrap_err());
        assert!(err.http_send_error().is_none(), "{err:?}");

        let transport = HttpClientError::Send(HttpSendError::UrlMissingHost);
        let err = JmapClientError::Transport(Box::new(transport));
        assert!(err.http_send_error().is_none(), "{err:?}");
    }

    /// The std client offers `http/1.1` through ALPN unless the options
    /// name protocols of their own, which replace it.
    #[cfg(feature = "std")]
    #[test]
    fn std_client_offers_http11_unless_the_options_name_protocols() {
        use alloc::string::ToString;

        use crate::client::{JmapClientStd, JmapClientStdConnectOptions};

        let auth = SecretString::from("Bearer t");
        let mut client = JmapClientStd::new(auth.clone(), Default::default());
        assert_eq!(client.http().layer().alpn, ["http/1.1"]);

        let mut opts = JmapClientStdConnectOptions::default();
        opts.tls.rustls.alpn = vec!["h2".to_string()];
        let mut client = JmapClientStd::new(auth, opts);
        assert_eq!(client.http().layer().alpn, ["h2"]);
    }

    /// Each message of a chain says its own level once: none repeats the
    /// message of the error its `source` returns (GUIDELINES crate-009).
    #[test]
    fn no_error_message_repeats_its_source() {
        use core::error::Error;

        use alloc::string::ToString;

        use crate::{
            rfc8620::{
                blob_download::JmapBlobDownloadError, blob_upload::JmapBlobUploadError,
                error::JmapMethodError, event_source::JmapStateChangeParseError,
                event_source::subscribe::JmapEventSourceError, get::JmapGetError,
                send::JmapSendError, session::JmapSessionAccountError, set::JmapSetError,
            },
            rfc8621::{
                email::set::JmapEmailSetError,
                mailbox::{get::JmapMailboxGetError, query::JmapMailboxQueryError},
                vacation_response::set::JmapVacationResponseSetError,
            },
        };

        let lost = || HttpSendError::Connect(NetError::Eof);
        let send = || JmapSendError::Send(lost());
        let forbidden = || JmapMethodError::Forbidden { description: None };
        let parse = || serde_json::from_str::<u8>("x").unwrap_err();

        let errors: Vec<Box<dyn Error>> = vec![
            Box::new(send()),
            Box::new(JmapSendError::ParseResponse(parse())),
            Box::new(JmapGetError::Send(send())),
            Box::new(JmapGetError::Method(forbidden())),
            Box::new(JmapSetError::Send(send())),
            Box::new(JmapMailboxGetError::Get(JmapGetError::Send(send()))),
            Box::new(JmapMailboxGetError::Account(JmapSessionAccountError(
                "urn:ietf:params:jmap:mail".into(),
            ))),
            Box::new(JmapMailboxQueryError::Send(send())),
            Box::new(JmapMailboxQueryError::QueryMethod(forbidden())),
            Box::new(JmapEmailSetError::Set(JmapSetError::Method(forbidden()))),
            Box::new(JmapVacationResponseSetError::Send(send())),
            Box::new(JmapSessionGetError::Send(lost())),
            Box::new(JmapSessionGetError::ParseSession(parse())),
            Box::new(JmapEventSourceError::Send(lost())),
            Box::new(JmapEventSourceError::DecodeFrame(
                JmapStateChangeParseError::InvalidJson(parse()),
            )),
            Box::new(JmapBlobDownloadError::Send(lost())),
            Box::new(JmapBlobUploadError::Send(lost())),
            Box::new(JmapClientError::MailboxGet(JmapMailboxGetError::Get(
                JmapGetError::Send(send()),
            ))),
        ];

        for err in errors {
            let mut cur: Option<&dyn Error> = Some(err.as_ref());
            let mut chain = Vec::new();

            while let Some(err) = cur {
                chain.push(err.to_string());
                cur = err.source();
            }

            for pair in chain.windows(2) {
                assert!(!pair[0].contains(&pair[1]), "{chain:#?}");
            }
        }
    }
}
