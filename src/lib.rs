#![no_std]
#![deny(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]

//! # io-jmap
//!
//! I/O-free JMAP client coroutines on [io-free](io_free): every method is
//! a plain `async fn` asking io-http's HTTP requests of its host instead
//! of performing I/O itself. A method call asks one `HttpSend` (the
//! request and the network profile it connects with go up, an owned
//! response comes back); the Event Source asks the streaming requests
//! (`HttpStreamOpen`, `HttpStreamRead`, `HttpStreamClose`). Who answers
//! them is the application's choice: io-http's layer over io-net's
//! network requests, one connection per origin, or an HTTP stack of its
//! own. [`JmapRun`] runs every method on an application's `app!`
//! catalogue through that layer, as one command each.
//!
//! A host answering `HttpSend` itself matches it in its own loop:
//!
//! ```rust
//! # #[cfg(feature = "client")]
//! # {
//! use std::pin::pin;
//!
//! use io_free::{
//!     buffer::ReadBufferNone,
//!     io::Io,
//!     pump::{Pump, PumpState},
//! };
//! use io_http::{
//!     coroutine::{Http, HttpOutput, HttpYield},
//!     rfc9110::{response::HttpResponse, status::HttpStatusCode},
//! };
//! use io_jmap::rfc8620::session_get::jmap_session_get;
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let body = br#"{
//!     "username": "alice", "accounts": {}, "primaryAccounts": {},
//!     "capabilities": {}, "apiUrl": "https://example.com/jmap/",
//!     "downloadUrl": "", "uploadUrl": "", "eventSourceUrl": "", "state": "s1"
//! }"#;
//!
//! let url = Url::parse("https://example.com/").unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let coroutine = pin!(jmap_session_get(Io::<Http>::new(), &auth, &url));
//! let mut pump =
//!     Pump::<Http, _, _>::new(coroutine, ReadBufferNone::default());
//!
//! let session = loop {
//!     match pump.resume() {
//!         PumpState::Yielded {
//!             request: HttpYield::Send(params),
//!             answer,
//!         } => {
//!             assert_eq!(params.request.url.path(), "/.well-known/jmap");
//!
//!             let response = HttpResponse {
//!                 status: HttpStatusCode(200),
//!                 version: "HTTP/1.1".into(),
//!                 headers: Vec::new(),
//!                 body: body.to_vec(),
//!             };
//!
//!             answer.reply(HttpOutput::Send(Ok(response)));
//!         }
//!         PumpState::Yielded { .. } => unreachable!("no stream asked"),
//!         PumpState::Complete(session) => break session.unwrap(),
//!     }
//! };
//!
//! assert_eq!(session.username, "alice");
//! # }
//! ```
//!
//! Every request goes up with the default network profile: a host serving
//! several backends, each with its own network settings, sets the profile
//! of the backend whose coroutine it runs on each request it answers. A
//! redirect comes back as its 3xx response: the session discovery follows
//! one that stays on its origin, every other coroutine fails on it.
//!
//! ## Features
//!
//! The vocabulary (capabilities, the session, request and error objects
//! and the data types) is always compiled, with io-http's no_std core for
//! the URLs it shows redacted, and so are the `ical` and `vcard`
//! conversions under their own feature. `client`, on by default, adds the
//! coroutines, the `Foo/set` patches built from a conversion, the
//! extension traits and their state, and io-free, io-net, io-http's
//! `client` feature, log and secrecy. The crate builds no host and picks
//! no TLS provider: the application's catalogue does. `pim` adds the
//! [`pim`] module, the client bound to io-pim's contract for the mail, for
//! the contacts too with `vcard` and for the calendars with `ical`.
//!
//! ## Layout: one folder per RFC
//!
//! The source tree mirrors how the JMAP specification itself is
//! split, one module per RFC, plus [`calendars`], the one domain
//! still in the working group and therefore named for itself until
//! its number exists. [`rfc8620`] implements the core
//! protocol: the session, request and response objects, the generic
//! `Foo/get`, `Foo/set`, `Foo/query`, `Foo/changes` and
//! `Foo/queryChanges` coroutines every data type builds on, the blob
//! upload and download coroutines, plus the two push channels
//! (PushSubscription and the SSE-based Event Source). [`rfc8621`]
//! covers JMAP for Mail: Mailbox, Thread, Email, Identity,
//! EmailSubmission and VacationResponse, each folder wrapping the
//! generic core coroutines with the mail capability and its own data
//! types. [`rfc9610`] covers JMAP for Contacts: AddressBook and
//! ContactCard, its JSContact payload kept as raw JSON. [`calendars`]
//! covers JMAP for Calendars: Calendar and CalendarEvent, read and
//! written, its JSCalendar payload kept the same way.
//!
//! Two optional features convert those payloads, the way the vendor
//! crates convert theirs: `vcard` converts a ContactCard to and from
//! vCard (RFC 9555), and `ical` an iCalendar object to a CalendarEvent,
//! taking it already parsed so the caller bounds untrusted input.
//!
//! The optional [`client`] module (`client` feature) spans the RFC
//! modules and therefore lives at the crate root: [`JmapRun`] and
//! [`JmapRunAsync`], io-free's runners extended with one command per
//! method by `run_traits!`, each running its coroutine inside io-http's
//! layer on the application's `App`, and [`JmapClientState`], the
//! connections, the credential and the session kept from command to
//! command.
//!
//! [`JmapRun`]: client::JmapRun
//! [`JmapRunAsync`]: client::JmapRunAsync
//! [`JmapClientState`]: client::JmapClientState
//!
//! ## The coroutines
//!
//! Every coroutine is an `async fn` bounded by the requests it asks
//! (`Yields<HttpSend>` for a method call, io-http's `HttpStreamIo` for the
//! Event Source), so it runs over any vocabulary holding them: io-http's
//! `Http` for a host speaking HTTP only, or an application's own. Every
//! method call goes through [`jmap_send`], which posts the request and
//! reads the response; the generic `Foo/get`, `Foo/set`, `Foo/changes`,
//! `Foo/query` and `Foo/queryChanges` coroutines decode it, and the
//! per-type coroutines of [`rfc8621`], [`rfc9610`] and [`calendars`] wrap
//! them with their capability and their own types.
//!
//! [`jmap_send`]: rfc8620::send::jmap_send
//!
//! ## Conventions
//!
//! The crate is no_std with alloc, whatever its features. Every public
//! item carries the bare `Jmap` prefix, the
//! protocol not being version-scoped. Logging follows the library
//! rules: state changes at debug level, in-process steps and data
//! dumps at trace level.

extern crate alloc;

pub mod calendars;
#[cfg(feature = "client")]
#[cfg_attr(docsrs, doc(cfg(feature = "client")))]
pub mod client;
#[cfg(feature = "pim")]
#[cfg_attr(docsrs, doc(cfg(feature = "pim")))]
pub mod pim;
pub mod rfc8620;
pub mod rfc8621;
pub mod rfc9610;
