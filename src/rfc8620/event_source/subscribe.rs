//! # Event Source subscription
//!
//! The JMAP Event Source push channel (RFC 8620 §7.3), read one
//! [`JmapStateChange`] at a time.
//!
//! [`jmap_event_source_open`] sends the subscription and keeps its response
//! body open as a stream ([`HttpStreamOpen`], unbounded);
//! [`jmap_event_source_next`] reads the pieces of the body
//! ([`HttpStreamRead`]) into io-http's [`SseFrameParser`] until the next
//! StateChange or ping, `None` once the server ended the stream;
//! [`jmap_event_source_close`] ends it early ([`HttpStreamClose`]).
//!
//! [`HttpStreamRead`]: io_http::coroutine::HttpStreamRead
//!
//! The caller decides when to stop: each ping hands control back, at the
//! pace the subscription asked, and between two events it closes the
//! stream. A host wanting to stop a read in flight interrupts it, the read
//! failing with `Send(Net(Interrupted))`, the stream then gone.
//!
//! # Example
//!
//! ```rust,no_run
//! use std::sync::{
//!     Arc,
//!     atomic::{AtomicBool, Ordering},
//! };
//!
//! use io_free::app;
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8620::event_source::{
//!         JmapCloseAfter,
//!         subscribe::{JmapEventSourceEvent, JmapEventSourceOptions},
//!     },
//! };
//! use io_net_std::view::NetView;
//! use secrecy::SecretString;
//! use url::Url;
//!
//! app! {
//!     net: io_net_std;
//!     env: io_env_std;
//! }
//!
//! static STOP: AtomicBool = AtomicBool::new(false);
//!
//! /// The application's configuration, sharing its net view.
//! struct Config(Arc<NetView>);
//!
//! impl AsRef<Arc<NetView>> for Config {
//!     fn as_ref(&self) -> &Arc<NetView> {
//!         &self.0
//!     }
//! }
//!
//! let config = Config(Arc::new(NetView::default()));
//! let mut app = App::new(&config);
//! let mut state = JmapClientState::new(SecretString::from("Bearer xyz"));
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! app.jmap_session_get(&mut state, &url).unwrap();
//!
//! let opts = JmapEventSourceOptions::default();
//! let close_after = JmapCloseAfter::No;
//! let mut source = app
//!     .jmap_event_source_open(&mut state, &["Email"], 30, close_after, opts)
//!     .unwrap();
//!
//! while let Some(event) = app
//!     .jmap_event_source_next(&mut state, &mut source)
//!     .unwrap()
//! {
//!     if let JmapEventSourceEvent::Change(frame) = event {
//!         println!("{:?}", frame.change);
//!     }
//!
//!     if STOP.load(Ordering::Relaxed) {
//!         break;
//!     }
//! }
//!
//! app.jmap_event_source_close(&mut state, source).unwrap();
//! ```

use core::{
    error::Error,
    fmt,
    sync::atomic::{AtomicBool, Ordering},
};

use alloc::{format, string::String, sync::Arc, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::{
    coroutine::{
        HttpSendError, HttpSendParams, HttpStream, HttpStreamClose, HttpStreamIo, HttpStreamOpen,
        http_stream_close, http_stream_open, http_stream_read,
    },
    rfc3986::redact::HttpUrlLog,
    rfc9110::request::HttpRequest,
    rfc9112::{chunk::Http11ChunksReadError, send::Http11SendError},
    sse::frame::{SseFrameParser, SseFrameParserError},
};
use log::{debug, trace};
use secrecy::{ExposeSecret, SecretString};
use url::Url;

use crate::rfc8620::{
    event_source::{JmapCloseAfter, JmapStateChange, JmapStateChangeParseError},
    session::JmapSession,
};

/// Default value of [`JmapEventSourceOptions::max_frame_len`]: 64 KiB.
pub const JMAP_DEFAULT_MAX_FRAME_LEN: usize = 64 * 1024;

/// Failure causes during the JMAP event-source flow.
pub enum JmapEventSourceError {
    /// The server answered the subscription with a non-2xx status.
    HttpStatus(u16),
    /// The subscription URL built from the session could not be parsed.
    InvalidUrl(String),
    /// The last event id holds a CR, LF or NUL (RFC 9110 §5.5).
    InvalidLastEventId,
    /// The HTTP exchange failed, opening the stream or reading it.
    Send(HttpSendError),
    /// A line of an SSE frame, or the data of one, exceeds
    /// [`JmapEventSourceOptions::max_frame_len`].
    FrameTooLarge(usize),
    /// An SSE frame could not be decoded as a StateChange.
    DecodeFrame(JmapStateChangeParseError),
}

impl fmt::Display for JmapEventSourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => write!(f, "JMAP event-source failed: HTTP {status}"),
            Self::InvalidUrl(value) => write!(
                f,
                "JMAP event-source failed: invalid URL {}",
                HttpUrlLog(value.as_str())
            ),
            Self::InvalidLastEventId => {
                f.write_str("JMAP event-source failed: invalid last event id")
            }
            Self::Send(..) => f.write_str("JMAP event-source failed"),
            Self::FrameTooLarge(n) => {
                write!(f, "JMAP event-source failed: frame exceeds {n} bytes")
            }
            Self::DecodeFrame(..) => f.write_str("JMAP event-source failed"),
        }
    }
}

impl Error for JmapEventSourceError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Send(err) => Some(err),
            Self::DecodeFrame(err) => Some(err),
            _ => None,
        }
    }
}

impl From<HttpSendError> for JmapEventSourceError {
    fn from(err: HttpSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapStateChangeParseError> for JmapEventSourceError {
    fn from(err: JmapStateChangeParseError) -> Self {
        Self::DecodeFrame(err)
    }
}

impl fmt::Debug for JmapEventSourceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpStatus(status) => f.debug_tuple("HttpStatus").field(status).finish(),
            Self::InvalidUrl(url) => f
                .debug_tuple("InvalidUrl")
                .field(&HttpUrlLog(url.as_str()))
                .finish(),
            Self::InvalidLastEventId => f.write_str("InvalidLastEventId"),
            Self::Send(err) => f.debug_tuple("Send").field(err).finish(),
            Self::FrameTooLarge(len) => f.debug_tuple("FrameTooLarge").field(len).finish(),
            Self::DecodeFrame(err) => f.debug_tuple("DecodeFrame").field(err).finish(),
        }
    }
}

/// Options for [`jmap_event_source_open`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JmapEventSourceOptions {
    /// The id of the last event seen on a previous connection, sent as
    /// `Last-Event-ID` for the server to push what changed since.
    pub last_event_id: Option<String>,
    /// Maximum size in bytes of one line of an SSE frame, and of the data
    /// of one frame, past which the stream fails with
    /// [`JmapEventSourceError::FrameTooLarge`]. Defaults to
    /// [`JMAP_DEFAULT_MAX_FRAME_LEN`].
    pub max_frame_len: usize,
}

impl Default for JmapEventSourceOptions {
    fn default() -> Self {
        Self {
            last_event_id: None,
            max_frame_len: JMAP_DEFAULT_MAX_FRAME_LEN,
        }
    }
}

/// One push notification, from a frame naming the `state` event or none.
///
/// A frame with no data reads as the default [`JmapStateChange`], its
/// `changed` map empty: a keep-alive.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct JmapEventSourceFrame {
    /// The decoded StateChange.
    pub change: JmapStateChange,
    /// The last event id the server set, to hand back as
    /// [`JmapEventSourceOptions::last_event_id`] when reconnecting.
    pub id: Option<String>,
}

/// What [`jmap_event_source_next`] read: a StateChange, or a ping.
///
/// A ping hands control back to the caller between two StateChanges, at
/// the pace the subscription asked (`ping_seconds`), so that it checks
/// its own stop condition, as a shutdown flag, without waiting for the
/// next change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JmapEventSourceEvent {
    /// A frame naming the `state` event or none.
    Change(JmapEventSourceFrame),
    /// A frame naming the `ping` event (RFC 8620 §7.3), its data unread.
    Ping,
}

/// An open Event Source subscription: the stream its body comes on, and
/// the frames parsed so far.
///
/// Its connection stays busy until [`jmap_event_source_close`] closes it,
/// the server ends the stream, or the layer is dropped: a source dropped
/// unclosed leaves it open, but when opened by [`JmapRun`], whose
/// [`JmapClientState`] closes the stream of such a source before its next
/// command.
///
/// [`JmapRun`]: crate::client::JmapRun
/// [`JmapClientState`]: crate::client::JmapClientState
#[derive(Debug)]
#[must_use = "close a source with `jmap_event_source_close`, or its connection stays open"]
pub struct JmapEventSource {
    stream: HttpStream,
    parser: SseFrameParser,
    done: Arc<AtomicBool>,
}

impl JmapEventSource {
    /// Builds the JMAP push subscription URL from `event_source_url`, with
    /// `types` (comma-separated, `*` when empty), `closeafter` (see
    /// [`JmapCloseAfter`]) and `ping` (seconds).
    ///
    /// RFC 8620 §7.3 makes `event_source_url` a URI template naming the
    /// three variables, which servers send as
    /// `…?types={types}&closeafter={closeafter}&ping={ping}`, so they are
    /// expanded in place. A URL naming none of them gets them appended.
    pub fn subscribe_url(
        session: &JmapSession,
        types: &[&str],
        ping_seconds: u64,
        close_after: JmapCloseAfter,
    ) -> String {
        let base = &session.event_source_url;
        let types = match types {
            [] => "*".into(),
            types => types.join(","),
        };
        let close_after = close_after.as_str();
        let ping = format!("{ping_seconds}");

        let templated = ["{types}", "{closeafter}", "{ping}"]
            .iter()
            .any(|variable| base.contains(variable));

        if templated {
            return base
                .replace("{types}", &types)
                .replace("{closeafter}", close_after)
                .replace("{ping}", &ping);
        }

        let sep = if base.contains('?') { '&' } else { '?' };
        format!("{base}{sep}types={types}&closeafter={close_after}&ping={ping}")
    }

    /// Whether the stream ended, or was closed.
    pub fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    /// The last event id the server set so far.
    pub fn last_event_id(&self) -> Option<&str> {
        self.parser.last_event_id()
    }

    /// Marks the stream ended or closed.
    fn end(&mut self) {
        self.done.store(true, Ordering::Release);
    }

    /// A watch on this source, for the client state that opened it to find
    /// it dropped before its end.
    pub(crate) fn lease(&self) -> JmapEventSourceLease {
        JmapEventSourceLease {
            stream: self.stream,
            done: self.done.clone(),
        }
    }
}

/// What a client state keeps of a [`JmapEventSource`] it opened: its
/// stream, and whether it ended, shared with the source.
#[derive(Debug)]
pub(crate) struct JmapEventSourceLease {
    /// The stream the source reads.
    pub(crate) stream: HttpStream,
    done: Arc<AtomicBool>,
}

impl JmapEventSourceLease {
    /// Whether the source ended, its stream then closed or read whole.
    pub(crate) fn is_done(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    /// Whether the source was dropped, this lease the last to hold its
    /// state.
    pub(crate) fn is_dropped(&self) -> bool {
        Arc::strong_count(&self.done) == 1
    }
}

/// Forgets the leases of the sources that ended and takes those of the
/// sources dropped before their end, giving their streams to close; the
/// leases of the live sources stay.
pub(crate) fn jmap_event_source_take_dropped(
    leases: &mut Vec<JmapEventSourceLease>,
) -> Vec<HttpStream> {
    let mut dropped = Vec::new();
    let mut i = 0;

    while let Some(lease) = leases.get(i) {
        if lease.is_done() {
            leases.swap_remove(i);
            continue;
        }

        if !lease.is_dropped() {
            i += 1;
            continue;
        }

        dropped.push(leases.swap_remove(i).stream);
    }

    dropped
}

/// Subscribes to the Event Source of `session`.
///
/// `types` filters JMAP data types (empty = all). `ping_seconds` sets the
/// server heartbeat cadence, each ping handing control back
/// ([`JmapEventSourceEvent::Ping`]): keep it under the read timeout of the
/// host's net module. `close_after` picks the lifecycle (see
/// [`JmapCloseAfter`]).
pub async fn jmap_event_source_open<V>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    types: &[&str],
    ping_seconds: u64,
    close_after: JmapCloseAfter,
    opts: JmapEventSourceOptions,
) -> Result<JmapEventSource, JmapEventSourceError>
where
    V: Yields<HttpStreamOpen> + Yields<HttpStreamClose>,
{
    let url_str = JmapEventSource::subscribe_url(session, types, ping_seconds, close_after);
    let url = Url::parse(&url_str).map_err(|_| JmapEventSourceError::InvalidUrl(url_str))?;

    let mut request = HttpRequest::get(url)
        .header("Accept", "text/event-stream")
        .header("Authorization", http_auth.expose_secret());

    if let Some(id) = opts.last_event_id {
        if id.bytes().any(|b| matches!(b, b'\r' | b'\n' | 0)) {
            return Err(JmapEventSourceError::InvalidLastEventId);
        }

        request = request.header("Last-Event-ID", id);
    }

    debug!("subscribe to the JMAP event source");
    trace!("subscription url: {}", HttpUrlLog(request.url.as_str()));

    let params = HttpSendParams {
        max_body_len: usize::MAX,
        ..HttpSendParams::new(request)
    };

    let head = http_stream_open(io, params).await?;

    if !head.response.status.is_success() {
        let _ = http_stream_close(io, head.stream).await;
        return Err(JmapEventSourceError::HttpStatus(*head.response.status));
    }

    let mut parser = SseFrameParser::default();
    parser.max_line_len = opts.max_frame_len;
    parser.max_event_len = opts.max_frame_len;

    Ok(JmapEventSource {
        stream: head.stream,
        parser,
        done: Arc::default(),
    })
}

/// Reads `source` until its next StateChange or ping, `None` once the
/// server ended the stream.
///
/// A ping comes as [`JmapEventSourceEvent::Ping`], handing control back
/// for the caller to stop or read on. A frame naming another event is
/// skipped. A frame too large, or whose data is no StateChange, closes
/// the stream and fails.
pub async fn jmap_event_source_next<V: HttpStreamIo>(
    io: Io<V>,
    source: &mut JmapEventSource,
) -> Result<Option<JmapEventSourceEvent>, JmapEventSourceError> {
    loop {
        let frame = match source.parser.next_frame() {
            Ok(frame) => frame,
            Err(
                SseFrameParserError::LineTooLarge(max) | SseFrameParserError::EventTooLarge(max),
            ) => {
                jmap_event_source_end(io, source).await;
                return Err(JmapEventSourceError::FrameTooLarge(max));
            }
        };

        if let Some(frame) = frame {
            match frame.event.as_deref() {
                None | Some("state") => (),
                Some("ping") => return Ok(Some(JmapEventSourceEvent::Ping)),
                Some(event) => {
                    trace!("ignore event `{event}`");
                    continue;
                }
            }

            return match JmapStateChange::parse(&frame.data) {
                Ok(change) => {
                    let id = frame.id;
                    let frame = JmapEventSourceFrame { change, id };
                    Ok(Some(JmapEventSourceEvent::Change(frame)))
                }
                Err(err) => {
                    jmap_event_source_end(io, source).await;
                    Err(err.into())
                }
            };
        }

        if source.is_done() {
            return Ok(None);
        }

        match http_stream_read(io, source.stream).await {
            Ok(Some(piece)) => source.parser.feed(&piece),
            Ok(None) => source.end(),
            Err(HttpSendError::Send(
                Http11SendError::Eof | Http11SendError::ReadChunks(Http11ChunksReadError::Eof),
            )) => {
                debug!("JMAP event source ended mid-body");
                source.end();
            }
            Err(err) => {
                source.end();
                return Err(err.into());
            }
        }
    }
}

/// Ends `source` before the server did; nothing is asked once it ended.
pub async fn jmap_event_source_close<V: Yields<HttpStreamClose>>(
    io: Io<V>,
    mut source: JmapEventSource,
) -> Result<(), JmapEventSourceError> {
    if source.is_done() {
        return Ok(());
    }

    source.end();
    http_stream_close(io, source.stream).await?;
    Ok(())
}

/// Closes `source` after a failure of its own, the failure being what the
/// caller hears of.
async fn jmap_event_source_end<V: Yields<HttpStreamClose>>(
    io: Io<V>,
    source: &mut JmapEventSource,
) {
    if !source.is_done() {
        source.end();
        let _ = http_stream_close(io, source.stream).await;
    }
}

#[cfg(test)]
mod tests {
    use core::sync::atomic::AtomicBool;

    use alloc::{collections::BTreeMap, string::String, sync::Arc, vec, vec::Vec};

    use io_http::coroutine::HttpStream;

    use crate::rfc8620::{
        event_source::{JmapCloseAfter, subscribe::*},
        session::JmapSession,
    };

    fn session(event_source_url: &str) -> JmapSession {
        JmapSession {
            username: String::new(),
            accounts: BTreeMap::new(),
            primary_accounts: BTreeMap::new(),
            capabilities: BTreeMap::new(),
            api_url: "https://example.org/api".parse().unwrap(),
            download_url: String::new(),
            upload_url: String::new(),
            event_source_url: event_source_url.into(),
            state: String::new(),
        }
    }

    #[test]
    fn subscribe_url_appends_query_params() {
        let session = session("https://jmap.example.org/events");
        let types = ["Email", "EmailDelivery"];
        let url = JmapEventSource::subscribe_url(&session, &types, 30, JmapCloseAfter::No);
        assert_eq!(
            url,
            "https://jmap.example.org/events?types=Email,EmailDelivery&closeafter=no&ping=30"
        );
    }

    /// The shape Fastmail and Stalwart send, which appending to would
    /// subscribe to the literal `{types}`.
    #[test]
    fn subscribe_url_expands_the_uri_template() {
        let session = session(
            "https://jmap.example.org/eventsource/?types={types}&closeafter={closeafter}&ping={ping}",
        );
        let types = ["Email", "ContactCard"];
        let url = JmapEventSource::subscribe_url(&session, &types, 30, JmapCloseAfter::State);
        assert_eq!(
            url,
            "https://jmap.example.org/eventsource/?types=Email,ContactCard&closeafter=state&ping=30"
        );
    }

    #[test]
    fn subscribe_url_preserves_existing_query() {
        let session = session("https://jmap.example.org/events?token=abc");
        let url = JmapEventSource::subscribe_url(&session, &[], 15, JmapCloseAfter::State);
        assert_eq!(
            url,
            "https://jmap.example.org/events?token=abc&types=*&closeafter=state&ping=15"
        );
    }

    fn lease(stream: u32, done: bool) -> (JmapEventSourceLease, Arc<AtomicBool>) {
        let done = Arc::new(AtomicBool::new(done));
        let stream = HttpStream(stream);
        let lease = JmapEventSourceLease {
            stream,
            done: Arc::clone(&done),
        };
        (lease, done)
    }

    /// A source dropped before its end has its stream taken to close, one
    /// that ended is forgotten, dropped or not, and a live one stays.
    #[test]
    fn dropped_sources_are_taken_ended_ones_forgotten() {
        let (live, _source) = lease(0, false);
        let (dropped, _) = lease(1, false);
        let (ended, _) = lease(2, true);
        let (ended_live, _ended_source) = lease(3, true);
        let mut leases = vec![live, dropped, ended, ended_live];

        let taken = jmap_event_source_take_dropped(&mut leases);

        assert_eq!(taken, [HttpStream(1)]);
        let kept: Vec<_> = leases.iter().map(|lease| lease.stream).collect();
        assert_eq!(kept, [HttpStream(0)]);
    }
}
