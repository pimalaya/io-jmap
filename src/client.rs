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

use core::future::Future;
#[cfg(feature = "std")]
use core::{fmt, time::Duration};

use alloc::{boxed::Box, collections::BTreeMap, string::String, vec::Vec};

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
use thiserror::Error;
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
#[derive(Debug, Error)]
pub enum JmapClientError {
    /// The raw send coroutine failed.
    #[error(transparent)]
    Send(#[from] JmapSendError),
    /// The generic `Foo/get` coroutine failed.
    #[error(transparent)]
    Get(#[from] JmapGetError),
    /// The generic `Foo/set` coroutine failed.
    #[error(transparent)]
    Set(#[from] JmapSetError),
    /// The generic `Foo/changes` coroutine failed.
    #[error(transparent)]
    Changes(#[from] JmapChangesError),
    /// The generic `Foo/query` coroutine failed.
    #[error(transparent)]
    Query(#[from] JmapQueryError),
    /// The generic `Foo/queryChanges` coroutine failed.
    #[error(transparent)]
    QueryChanges(#[from] JmapQueryChangesError),
    /// The session fetch coroutine failed.
    #[error(transparent)]
    SessionGet(#[from] JmapSessionGetError),
    /// The blob upload coroutine failed.
    #[error(transparent)]
    BlobUpload(#[from] JmapBlobUploadError),
    /// The blob download coroutine failed.
    #[error(transparent)]
    BlobDownload(#[from] JmapBlobDownloadError),
    /// The Event Source coroutines failed.
    #[error(transparent)]
    EventSource(#[from] JmapEventSourceError),
    /// The `PushSubscription/get` coroutine failed.
    #[error(transparent)]
    PushSubscriptionGet(#[from] JmapPushSubscriptionGetError),
    /// The `PushSubscription/set` coroutine failed.
    #[error(transparent)]
    PushSubscriptionSet(#[from] JmapPushSubscriptionSetError),
    /// The `Mailbox/get` coroutine failed.
    #[error(transparent)]
    MailboxGet(#[from] JmapMailboxGetError),
    /// The `Mailbox/query` coroutine failed.
    #[error(transparent)]
    MailboxQuery(#[from] JmapMailboxQueryError),
    /// The `Mailbox/set` coroutine failed.
    #[error(transparent)]
    MailboxSet(#[from] JmapMailboxSetError),
    /// The `Mailbox/changes` coroutine failed.
    #[error(transparent)]
    MailboxChanges(#[from] JmapMailboxChangesError),
    /// The `Email/get` coroutine failed.
    #[error(transparent)]
    EmailGet(#[from] JmapEmailGetError),
    /// The `Email/query` coroutine failed.
    #[error(transparent)]
    EmailQuery(#[from] JmapEmailQueryError),
    /// The `Email/set` coroutine failed.
    #[error(transparent)]
    EmailSet(#[from] JmapEmailSetError),
    /// The `Email/changes` coroutine failed.
    #[error(transparent)]
    EmailChanges(#[from] JmapEmailChangesError),
    /// The `Email/copy` coroutine failed.
    #[error(transparent)]
    EmailCopy(#[from] JmapEmailCopyError),
    /// The `Email/import` coroutine failed.
    #[error(transparent)]
    EmailImport(#[from] JmapEmailImportError),
    /// The `Email/parse` coroutine failed.
    #[error(transparent)]
    EmailParse(#[from] JmapEmailParseError),
    /// The `Thread/get` coroutine failed.
    #[error(transparent)]
    ThreadGet(#[from] JmapThreadGetError),
    /// The `Thread/changes` coroutine failed.
    #[error(transparent)]
    ThreadChanges(#[from] JmapThreadChangesError),
    /// The `Identity/get` coroutine failed.
    #[error(transparent)]
    IdentityGet(#[from] JmapIdentityGetError),
    /// The `Identity/set` coroutine failed.
    #[error(transparent)]
    IdentitySet(#[from] JmapIdentitySetError),
    /// The `EmailSubmission/get` coroutine failed.
    #[error(transparent)]
    EmailSubmissionGet(#[from] JmapEmailSubmissionGetError),
    /// The `EmailSubmission/query` coroutine failed.
    #[error(transparent)]
    EmailSubmissionQuery(#[from] JmapEmailSubmissionQueryError),
    /// The `EmailSubmission/set` coroutine failed.
    #[error(transparent)]
    EmailSubmissionSet(#[from] JmapEmailSubmissionSetError),
    /// The `EmailSubmission/set` cancel coroutine failed.
    #[error(transparent)]
    EmailSubmissionCancel(#[from] JmapEmailSubmissionCancelError),
    /// The `VacationResponse/get` coroutine failed.
    #[error(transparent)]
    VacationResponseGet(#[from] JmapVacationResponseGetError),
    /// The `VacationResponse/set` coroutine failed.
    #[error(transparent)]
    VacationResponseSet(#[from] JmapVacationResponseSetError),
    /// The `AddressBook/get` coroutine failed.
    #[error(transparent)]
    AddressBookGet(#[from] JmapAddressBookGetError),
    /// The `AddressBook/set` coroutine failed.
    #[error(transparent)]
    AddressBookSet(#[from] JmapAddressBookSetError),
    /// The `AddressBook/changes` coroutine failed.
    #[error(transparent)]
    AddressBookChanges(#[from] JmapAddressBookChangesError),
    /// The `ContactCard/get` coroutine failed.
    #[error(transparent)]
    ContactCardGet(#[from] JmapContactCardGetError),
    /// The `ContactCard/query` coroutine failed.
    #[error(transparent)]
    ContactCardQuery(#[from] JmapContactCardQueryError),
    /// The `ContactCard/set` coroutine failed.
    #[error(transparent)]
    ContactCardSet(#[from] JmapContactCardSetError),
    /// The `ContactCard/changes` coroutine failed.
    #[error(transparent)]
    ContactCardChanges(#[from] JmapContactCardChangesError),
    /// The `ContactCard/copy` coroutine failed.
    #[error(transparent)]
    ContactCardCopy(#[from] JmapContactCardCopyError),
    /// The `Calendar/get` coroutine failed.
    #[error(transparent)]
    CalendarGet(#[from] JmapCalendarGetError),
    /// The `Calendar/set` coroutine failed.
    #[error(transparent)]
    CalendarSet(#[from] JmapCalendarSetError),
    /// The `Calendar/changes` coroutine failed.
    #[error(transparent)]
    CalendarChanges(#[from] JmapCalendarChangesError),
    /// The `CalendarEvent/get` coroutine failed.
    #[error(transparent)]
    CalendarEventGet(#[from] JmapCalendarEventGetError),
    /// The `CalendarEvent/query` coroutine failed.
    #[error(transparent)]
    CalendarEventQuery(#[from] JmapCalendarEventQueryError),
    /// The `CalendarEvent/changes` coroutine failed.
    #[error(transparent)]
    CalendarEventChanges(#[from] JmapCalendarEventChangesError),
    /// The `CalendarEvent/set` coroutine failed.
    #[error(transparent)]
    CalendarEventSet(#[from] JmapCalendarEventSetError),
    /// A method needing the session ran before [`JmapClient::session_get`].
    #[error("JMAP client missing session; call `session_get` first")]
    MissingSession,
    /// The implementor's own transport failed.
    ///
    /// [`JmapClientStd`] answers its network failures to the coroutine,
    /// so they come back in its error; this variant is for failures
    /// outside any coroutine, such as a JNI upcall or a runtime-specific
    /// socket error.
    #[error(transparent)]
    Transport(Box<dyn core::error::Error + Send + Sync>),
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
/// clones them out of the client first (see [`JmapClient::context`]), so
/// that the coroutine borrows nothing of the client `run` takes mutably.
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
        /// by default must have that turned off. The session discovery
        /// alone follows redirects, the protocol putting them there: it
        /// asks [`HttpRedirectDecide`] first, proposing to follow with the
        /// credential on the same origin and to stop on another, and the
        /// host answers it to decide, or leaves it to io-http's layer,
        /// which replies the proposal ([`Self::session_get`]). Any other
        /// method reads a 3xx as an unexpected redirect.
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

            /// The session the methods address, once read.
            fn session(&self) -> Option<&JmapSession>;

            /// Keeps the session [`Self::session_get`] read.
            fn set_session(&mut self, session: JmapSession);

            /// The `Authorization` header value every request carries.
            fn http_auth(&self) -> &SecretString;

            /// Maximum size in bytes of a blob read by
            /// [`Self::blob_download`]: [`HTTP_DEFAULT_MAX_BODY_LEN`] unless
            /// the implementation sets its own.
            fn max_blob_len(&self) -> usize {
                HTTP_DEFAULT_MAX_BODY_LEN
            }

            /// A copy of the session and of the credential, for a coroutine
            /// to borrow while [`Self::run`] borrows the client.
            fn context(&self) -> Result<(JmapSession, SecretString), JmapClientError> {
                let session = self.session().ok_or(JmapClientError::MissingSession)?;
                Ok((session.clone(), self.http_auth().clone()))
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
                self.set_session(session);
                self.session().ok_or(JmapClientError::MissingSession)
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
                        let $s = &session;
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
        /// What [`JmapClient`] says of the profile, of the read deadline and
        /// of redirects holds here: a host stamps the profile
        /// ([`HttpYield::set_profile`]), bounds each read, and hands a 3xx
        /// response back unchanged, never following it, answering
        /// [`HttpRedirectDecide`] to decide a redirect of the session
        /// discovery.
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

            /// The session the methods address, once read.
            fn session(&self) -> Option<&JmapSession>;

            /// Keeps the session [`Self::session_get`] read.
            fn set_session(&mut self, session: JmapSession);

            /// The `Authorization` header value every request carries.
            fn http_auth(&self) -> &SecretString;

            /// Maximum size in bytes of a blob read by
            /// [`Self::blob_download`]: [`HTTP_DEFAULT_MAX_BODY_LEN`] unless
            /// the implementation sets its own.
            fn max_blob_len(&self) -> usize {
                HTTP_DEFAULT_MAX_BODY_LEN
            }

            /// A copy of the session and of the credential, for a coroutine
            /// to borrow while [`Self::run`] borrows the client.
            fn context(&self) -> Result<(JmapSession, SecretString), JmapClientError> {
                let session = self.session().ok_or(JmapClientError::MissingSession)?;
                Ok((session.clone(), self.http_auth().clone()))
            }

            /// Runs [`jmap_session_get`] and keeps the discovered session.
            fn session_get(
                &mut self,
                url: &Url,
            ) -> impl Future<Output = Result<&JmapSession, JmapClientError>> + Send {
                let auth = self.http_auth().clone();

                async move {
                    let session = self.run(jmap_session_get(IO, &auth, url)).await?;
                    self.set_session(session);
                    self.session().ok_or(JmapClientError::MissingSession)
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
                            let $s = &session;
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
    /// The session read by [`JmapClient::session_get`], if any.
    pub session: Option<JmapSession>,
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

    fn session(&self) -> Option<&JmapSession> {
        self.session.as_ref()
    }

    fn set_session(&mut self, session: JmapSession) {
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
        session: JmapSession,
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

    use alloc::{borrow::ToOwned, boxed::Box, string::String, vec, vec::Vec};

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
        session: Option<JmapSession>,
        http_auth: SecretString,
    }

    impl JmapClient for Scripted {
        fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, JmapClientError>
        where
            F: Future<Output = Result<T, E>>,
            JmapClientError: From<E>,
        {
            let run = script(coroutine, mem::take(&mut self.replies));

            for request in run.requests() {
                let wire = wire(request);
                self.lines.extend(wire.lines().next().map(str::to_owned));
            }

            Ok(run.output?)
        }

        fn session(&self) -> Option<&JmapSession> {
            self.session.as_ref()
        }

        fn set_session(&mut self, session: JmapSession) {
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

        fn session(&self) -> Option<&JmapSession> {
            None
        }

        fn set_session(&mut self, _session: JmapSession) {}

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
            session: Some(serde_json::from_value(session).unwrap()),
            http_auth: SecretString::from("Bearer t"),
        }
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
}
