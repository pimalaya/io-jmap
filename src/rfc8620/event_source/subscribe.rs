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
//! use std::sync::atomic::{AtomicBool, Ordering};
//!
//! use io_jmap::{
//!     client::{JmapClient, JmapClientStd},
//!     rfc8620::event_source::{
//!         JmapCloseAfter,
//!         subscribe::{JmapEventSourceEvent, JmapEventSourceOptions},
//!     },
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! static STOP: AtomicBool = AtomicBool::new(false);
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let opts = JmapEventSourceOptions::default();
//! let mut source = client
//!     .event_source_open(&["Email"], 30, JmapCloseAfter::No, opts)
//!     .unwrap();
//!
//! while let Some(event) = client.event_source_next(&mut source).unwrap() {
//!     if let JmapEventSourceEvent::Change(frame) = event {
//!         println!("{:?}", frame.change);
//!     }
//!
//!     if STOP.load(Ordering::Relaxed) {
//!         break;
//!     }
//! }
//!
//! client.event_source_close(source).unwrap();
//! ```

use core::{
    error::Error,
    fmt,
    sync::atomic::{AtomicBool, Ordering},
};

use alloc::{format, string::String, sync::Arc};

use io_free::{io::Io, vocab::Yields};
use io_http::rfc3986::redact::HttpUrlLog;
use io_http::{
    coroutine::{
        HttpSendError, HttpSendParams, HttpStream, HttpStreamClose, HttpStreamIo, HttpStreamOpen,
        http_stream_close, http_stream_open, http_stream_read,
    },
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
/// the server ends the stream, or the client is dropped: a source dropped
/// unclosed leaves it open, but on [`JmapClientStd`], which closes the
/// stream of such a source before its next request.
///
/// [`JmapClientStd`]: crate::client::JmapClientStd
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

    /// A watch on this source, for the client that opened it to find it
    /// dropped before its end.
    #[cfg(feature = "std")]
    pub(crate) fn lease(&self) -> JmapEventSourceLease {
        JmapEventSourceLease {
            stream: self.stream,
            done: self.done.clone(),
        }
    }
}

/// What a client keeps of a [`JmapEventSource`] it opened: its stream, and
/// whether it ended, shared with the source.
#[cfg(feature = "std")]
#[derive(Debug)]
pub(crate) struct JmapEventSourceLease {
    /// The stream the source reads.
    pub(crate) stream: HttpStream,
    done: Arc<AtomicBool>,
}

#[cfg(feature = "std")]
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

/// Subscribes to the Event Source of `session`.
///
/// `types` filters JMAP data types (empty = all). `ping_seconds` sets the
/// server heartbeat cadence, each ping handing control back
/// ([`JmapEventSourceEvent::Ping`]): keep it under the read timeout of the
/// host, 60 s for the std client. `close_after` picks the lifecycle (see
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
    use alloc::{
        collections::BTreeMap,
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };

    use io_http::coroutine::{Http, HttpOutput, HttpYield};

    use crate::{
        rfc8620::{event_source::subscribe::*, event_source::*, session::JmapSession},
        script::*,
    };

    const IO: Io<Http> = Io::new();

    type Frames = Result<Vec<JmapEventSourceFrame>, JmapEventSourceError>;

    fn synthetic_session() -> JmapSession {
        JmapSession {
            username: String::new(),
            accounts: BTreeMap::new(),
            primary_accounts: BTreeMap::new(),
            capabilities: BTreeMap::new(),
            api_url: "https://example.org/api".parse().unwrap(),
            download_url: String::new(),
            upload_url: String::new(),
            event_source_url: String::new(),
            state: String::new(),
        }
    }

    fn sse_session() -> JmapSession {
        JmapSession {
            event_source_url: "https://example.org/sse".into(),
            ..synthetic_session()
        }
    }

    /// Opens a subscription with `opts`, then reads its StateChanges until
    /// the stream ends or fails, the pings left out.
    async fn frames(opts: JmapEventSourceOptions) -> Frames {
        let session = sse_session();
        let auth = SecretString::from("Bearer t");
        let close_after = JmapCloseAfter::No;
        let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
        let mut source = open.await?;
        let mut frames = Vec::new();

        while let Some(event) = jmap_event_source_next(IO, &mut source).await? {
            if let JmapEventSourceEvent::Change(frame) = event {
                frames.push(frame);
            }
        }

        Ok(frames)
    }

    /// Streams the body `pieces` after a chunked 200 head.
    fn streaming(
        max_frame_len: usize,
        pieces: &[&[u8]],
        end: Option<HttpOutput<'static>>,
    ) -> Run<Frames> {
        let opts = JmapEventSourceOptions {
            max_frame_len,
            ..Default::default()
        };

        let mut replies = vec![open(200, &[("Transfer-Encoding", "chunked")])];
        replies.extend(pieces.iter().map(|bytes| piece(Some(bytes))));
        replies.extend(end);
        script(frames(opts), replies)
    }

    fn closed(run: &Run<Frames>) -> bool {
        matches!(run.asked.last(), Some(HttpYield::StreamClose(_)))
    }

    #[test]
    fn subscribe_url_appends_query_params() {
        let session = JmapSession {
            event_source_url: "https://jmap.example.org/events".into(),
            ..synthetic_session()
        };
        let url = JmapEventSource::subscribe_url(
            &session,
            &["Email", "EmailDelivery"],
            30,
            JmapCloseAfter::No,
        );
        assert_eq!(
            url,
            "https://jmap.example.org/events?types=Email,EmailDelivery&closeafter=no&ping=30"
        );
    }

    /// The shape Fastmail and Stalwart send, which appending to would
    /// subscribe to the literal `{types}`.
    #[test]
    fn subscribe_url_expands_the_uri_template() {
        let session = JmapSession {
            event_source_url: "https://jmap.example.org/eventsource/?types={types}&closeafter={closeafter}&ping={ping}".into(),
            ..synthetic_session()
        };
        let url = JmapEventSource::subscribe_url(
            &session,
            &["Email", "ContactCard"],
            30,
            JmapCloseAfter::State,
        );
        assert_eq!(
            url,
            "https://jmap.example.org/eventsource/?types=Email,ContactCard&closeafter=state&ping=30"
        );
    }

    #[test]
    fn subscribe_url_preserves_existing_query() {
        let session = JmapSession {
            event_source_url: "https://jmap.example.org/events?token=abc".into(),
            ..synthetic_session()
        };
        let url = JmapEventSource::subscribe_url(&session, &[], 15, JmapCloseAfter::State);
        assert_eq!(
            url,
            "https://jmap.example.org/events?token=abc&types=*&closeafter=state&ping=15"
        );
    }

    #[test]
    fn request_host_keeps_the_port() {
        let session = JmapSession {
            event_source_url: "https://example.org:8443/sse".into(),
            ..synthetic_session()
        };
        let auth = SecretString::from("Bearer t".to_string());
        let opts = JmapEventSourceOptions::default();
        let close_after = JmapCloseAfter::No;
        let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
        let req = wire(&request(open)).to_ascii_lowercase();
        assert!(req.contains("\r\nhost: example.org:8443\r\n"), "{req}");
    }

    #[test]
    fn stream_open_asks_an_unbounded_body() {
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[], Some(piece(None)));

        match run.asked.first() {
            Some(HttpYield::StreamOpen(params)) => assert_eq!(params.max_body_len, usize::MAX),
            _ => panic!("expected a stream open first"),
        }
    }

    #[test]
    fn frame_of_another_event_is_ignored() {
        let run = streaming(
            JMAP_DEFAULT_MAX_FRAME_LEN,
            &[b"event: other\ndata: hello\n\n"],
            Some(piece(None)),
        );

        assert!(run.output.unwrap().is_empty());
        assert_eq!(run.asked.len(), 3);
    }

    /// A ping hands control back, no read asked past it, and the caller
    /// reads on.
    #[test]
    fn ping_hands_control_back() {
        let next_two = async {
            let session = sse_session();
            let auth = SecretString::from("Bearer t");
            let opts = JmapEventSourceOptions::default();
            let close_after = JmapCloseAfter::No;
            let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
            let mut source = open.await?;
            let first = jmap_event_source_next(IO, &mut source).await?;
            let second = jmap_event_source_next(IO, &mut source).await?;
            Ok::<_, JmapEventSourceError>((first, second))
        };

        let ping: &[u8] = b"event: ping\ndata: {\"interval\":30}\n\n";
        let replies = vec![open(200, &[]), piece(Some(ping)), piece(None)];
        let (first, second) = script(next_two, replies).output.unwrap();

        assert_eq!(first, Some(JmapEventSourceEvent::Ping));
        assert_eq!(second, None);
    }

    #[test]
    fn frame_yields_its_event_id() {
        let frame =
            b"id: evt-1\nevent: state\ndata: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[frame], Some(piece(None)));
        let frames = run.output.unwrap();

        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].id.as_deref(), Some("evt-1"));
    }

    #[test]
    fn last_event_id_is_sent_and_checked() {
        let session = sse_session();
        let auth = SecretString::from("Bearer t".to_string());
        let subscribe = |id: &str| {
            let opts = JmapEventSourceOptions {
                last_event_id: Some(id.into()),
                ..Default::default()
            };
            jmap_event_source_open(IO, &session, &auth, &[], 30, JmapCloseAfter::No, opts)
        };

        let req = wire(&request(subscribe("evt-1")));
        assert!(req.contains("\r\nLast-Event-ID: evt-1\r\n"), "{req}");

        for id in ["evt\r\nX-Injected: 1", "evt\n", "evt\0"] {
            let run = script(subscribe(id), vec![]);
            assert!(matches!(
                run.output,
                Err(JmapEventSourceError::InvalidLastEventId)
            ));
        }
    }

    #[test]
    fn invalid_url_error_keeps_no_userinfo_nor_query() {
        let url = "https://alice:hunter2@exa mple.org/sse?token=s3cr3t";
        let session = JmapSession {
            event_source_url: url.into(),
            ..synthetic_session()
        };
        let auth = SecretString::from("Bearer t");
        let opts = JmapEventSourceOptions::default();
        let close_after = JmapCloseAfter::No;
        let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
        let err = script(open, vec![]).output.unwrap_err();
        let message = err.to_string();

        assert!(!message.contains("hunter2"), "{message}");
        assert!(!message.contains("s3cr3t"), "{message}");

        let debug = alloc::format!("{err:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("s3cr3t"), "{debug}");
        assert!(
            matches!(&err, JmapEventSourceError::InvalidUrl(full) if full.contains("hunter2")),
            "{err:?}"
        );
    }

    /// The credential goes up unchecked: the host serialising the request
    /// refuses it, io-http's layer with `InvalidRequest`.
    #[test]
    fn authorization_with_cr_lf_returns_invalid_request() {
        let session = sse_session();
        let auth = SecretString::from("Bearer t\r\nX-Injected: 1".to_string());
        let opts = JmapEventSourceOptions::default();
        let close_after = JmapCloseAfter::No;
        let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
        let (output, written) = layered(open, &[]);

        match output {
            Err(JmapEventSourceError::Send(HttpSendError::Send(
                Http11SendError::InvalidRequest(err),
            ))) => assert_eq!(
                err,
                io_http::rfc9110::request::HttpRequestError::InvalidHeaderValue(
                    "Authorization".into()
                )
            ),
            other => panic!("expected InvalidRequest, got {other:?}"),
        }

        assert!(written.is_empty());
    }

    /// The head and the start of the chunked body come in one read: the
    /// leftover bytes go through io-http's chunk decoder, never straight to
    /// the SSE parser. The body splits `data:` across two chunks, so the
    /// broken path produces invalid JSON.
    #[test]
    fn streaming_head_leftover_is_chunk_decoded() {
        let part1 = "event: state\ndata: {\"@type\":\"StateChange\",\"changed\":{\"u1\":";
        let part2 = "{\"Email\":\"s1\"}}}\n\n";
        let chunked = format!(
            "{:x}\r\n{part1}\r\n{:x}\r\n{part2}\r\n0\r\n\r\n",
            part1.len(),
            part2.len(),
        );
        let head = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/event-stream\r\n\r\n";
        let wire = format!("{head}{chunked}");

        let (frames, _) = layered(
            frames(JmapEventSourceOptions::default()),
            &[wire.as_bytes()],
        );
        let frames = frames.unwrap();

        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].change.r#type, "StateChange");
        assert_eq!(frames[0].change.changed["u1"]["Email"], "s1");
    }

    #[test]
    fn line_that_never_ends_returns_frame_too_large() {
        let body = [b'a'; 16 * 1024];
        let pieces = [&body[..], &body, &body, &body, b"a"];
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &pieces, Some(close()));

        assert!(matches!(
            run.output,
            Err(JmapEventSourceError::FrameTooLarge(
                JMAP_DEFAULT_MAX_FRAME_LEN
            ))
        ));
        assert!(closed(&run));
    }

    #[test]
    fn data_lines_without_blank_line_return_frame_too_large() {
        let line: &[u8] = b"data: 0123456789\r\n";
        let pieces = [
            line,
            line,
            line,
            line,
            b"data: 01234567890123456789\n",
            b"data:\n",
        ];
        let run = streaming(64, &pieces, Some(close()));

        assert!(matches!(
            run.output,
            Err(JmapEventSourceError::FrameTooLarge(64))
        ));
        assert!(closed(&run));
    }

    #[test]
    fn frames_and_comments_within_limit_keep_streaming() {
        let comment: &[u8] = b": 0123456789 0123456789 0123456789\n";
        let frame: &[u8] = b": ping\ndata: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let pieces = [
            comment, comment, comment, comment, frame, frame, frame, frame,
        ];
        let run = streaming(64, &pieces, Some(piece(None)));

        assert_eq!(run.output.unwrap().len(), 4);
    }

    #[test]
    fn chunk_of_small_frames_over_max_frame_len_streams_every_frame() {
        let frame = b"data: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let body = frame.repeat(2000);
        assert!(body.len() > JMAP_DEFAULT_MAX_FRAME_LEN);

        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[&body], Some(piece(None)));

        assert_eq!(run.output.unwrap().len(), 2000);
        assert_eq!(run.asked.len(), 3);
    }

    /// A chunk is a transport unit io-http decodes: one larger than a
    /// mebibyte, in pieces, no longer fails the stream.
    #[test]
    fn chunk_over_a_mebibyte_streams_in_pieces() {
        let frame = b"data: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let body = frame.repeat(1024 * 1024 / frame.len() + 1);
        let chunked = format!("{:x}\r\n", body.len());
        let head = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{chunked}");
        let mut wire = head.into_bytes();
        wire.extend_from_slice(&body);
        wire.extend_from_slice(b"\r\n0\r\n\r\n");

        let reads: Vec<&[u8]> = wire.chunks(64 * 1024).collect();
        let (frames, _) = layered(frames(JmapEventSourceOptions::default()), &reads);

        assert_eq!(frames.unwrap().len(), body.len() / frame.len());
    }

    #[test]
    fn non_success_status_closes_the_stream() {
        let replies = vec![open(401, &[]), close()];
        let run = script(frames(JmapEventSourceOptions::default()), replies);

        assert!(matches!(
            run.output,
            Err(JmapEventSourceError::HttpStatus(401))
        ));
        assert!(closed(&run));
    }

    #[test]
    fn end_of_stream_mid_body_ends_the_frames() {
        let frame: &[u8] = b"data: {\"@type\":\"StateChange\",\"changed\":{}}\n\n";
        let eof = HttpOutput::StreamRead(Err(HttpSendError::Send(Http11SendError::ReadChunks(
            Http11ChunksReadError::Eof,
        ))));
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[frame], Some(eof));

        assert_eq!(run.output.unwrap().len(), 1);
    }

    #[test]
    fn interrupted_read_fails_and_asks_nothing_more() {
        let interrupted =
            HttpOutput::StreamRead(Err(HttpSendError::Net(io_free::net::NetError::Interrupted)));
        let run = streaming(JMAP_DEFAULT_MAX_FRAME_LEN, &[], Some(interrupted));

        assert!(matches!(
            run.output,
            Err(JmapEventSourceError::Send(HttpSendError::Net(
                io_free::net::NetError::Interrupted
            )))
        ));
        assert!(!closed(&run));
    }

    #[test]
    fn closing_an_ended_stream_asks_nothing() {
        let close_ended = async {
            let session = sse_session();
            let auth = SecretString::from("Bearer t");
            let opts = JmapEventSourceOptions::default();
            let close_after = JmapCloseAfter::State;
            let open = jmap_event_source_open(IO, &session, &auth, &[], 30, close_after, opts);
            let mut source = open.await?;
            while jmap_event_source_next(IO, &mut source).await?.is_some() {}
            assert!(source.is_done());
            jmap_event_source_close(IO, source).await
        };

        let replies = vec![open(200, &[]), piece(None)];
        script(close_ended, replies).output.unwrap();
    }
}
