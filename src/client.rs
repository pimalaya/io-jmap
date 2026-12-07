//! # JMAP client surfaces
//!
//! [`JmapClient`] and [`JmapClientAsync`] carry the method surface (`client`
//! feature, no std): implement `run`, which pumps a coroutine over io-http's
//! [`Http`] vocabulary against a transport, and the accessors to the session
//! and the credential, and inherit every method.
//!
//! The error lives in [`error`], the options of a connect in [`connect`] and
//! the blocking client in [`std`] (both `std` feature), room being left for
//! an async client beside it.
//!
//! Run [`JmapClient::session_get`] once (or build the client with
//! [`JmapClientStd::connect`]) to read the session: the methods take the
//! account and the API URL from it. The crate picks no TLS provider: the
//! application enables one on pimalaya-stream, or `https` requests fail.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::client::{JmapClient, std::JmapClientStd};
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
//! [`JmapClientStd`]: crate::client::std::JmapClientStd
//! [`JmapClientStd::connect`]: crate::client::std::JmapClientStd::connect

#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod connect;
pub mod error;
#[cfg(feature = "std")]
#[cfg_attr(docsrs, doc(cfg(feature = "std")))]
pub mod std;

use core::future::Future;

use alloc::{collections::BTreeMap, string::String, sync::Arc, vec::Vec};

use io_free::io::Io;
use io_http::{coroutine::Http, rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN};
use secrecy::SecretString;
use url::Url;

use crate::{
    calendars::{
        calendar::{changes::*, get::*, set::*},
        calendar_event::{changes::*, get::*, query::*, set::*},
    },
    client::error::JmapClientError,
    rfc8620::{
        blob_download::*,
        blob_upload::*,
        changes::JmapChangesOutput,
        event_source::{JmapCloseAfter, subscribe::*},
        push_subscription::{get::*, set::*},
        request::{JmapRequest, JmapResponse},
        send::*,
        session::JmapSession,
        session_get::*,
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
        /// [`JmapClientStd`]: crate::client::std::JmapClientStd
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
