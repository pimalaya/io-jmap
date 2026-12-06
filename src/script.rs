//! A scripted host for tests: each HTTP request the coroutine asks is
//! answered with the next canned reply, of the same kind, and kept for the
//! test to look at.

use core::{future::Future, pin::pin};

use alloc::{format, string::String, vec::Vec};

use io_free::{
    buffer::{HostBuffers, ReadBuffer, ReadBuffers},
    io::Io,
    net::{Handle, Net, NetOutput, NetYield},
    pump::{Pump, PumpState},
};
use io_http::{
    coroutine::{Http, HttpOutput, HttpSendError, HttpStream, HttpStreamHead, HttpYield},
    layer::{HttpLayer, http_layer},
    rfc9110::{request::HttpRequest, response::HttpResponse, status::HttpStatusCode},
};

/// What a scripted run gave.
pub(crate) struct Run<T> {
    /// The output of the coroutine.
    pub output: T,
    /// The requests the coroutine asked, in order.
    pub asked: Vec<HttpYield>,
}

impl<T> Run<T> {
    /// The requests sent with `HttpSend` or `HttpStreamOpen`, in order.
    pub fn requests(&self) -> Vec<&HttpRequest> {
        self.asked
            .iter()
            .filter_map(|ask| match ask {
                HttpYield::Send(params) | HttpYield::StreamOpen(params) => Some(&params.request),
                _ => None,
            })
            .collect()
    }

    /// The wire bytes of the one request sent, as HTTP/1.1 writes them.
    pub fn wire(&self) -> String {
        let requests = self.requests();
        assert_eq!(requests.len(), 1, "expected one request");
        let bytes = requests[0].to_http_11_vec().expect("serialisable request");
        String::from_utf8(bytes).expect("UTF-8 request")
    }
}

/// Runs `coroutine` against `replies`, then checks every reply was asked.
pub(crate) fn script<F: Future>(coroutine: F, replies: Vec<HttpOutput<'static>>) -> Run<F::Output> {
    let coroutine = pin!(coroutine);
    let mut pump = Pump::<Http, _, _>::new(coroutine, ReadBuffer::new(1, 1));
    let mut replies = replies.into_iter();
    let mut asked = Vec::new();

    let output = loop {
        match pump.resume() {
            PumpState::Yielded { request, answer } => {
                let reply = replies.next();

                let reply = match (&request, reply) {
                    (HttpYield::Send(_), Some(reply @ HttpOutput::Send(_)))
                    | (HttpYield::StreamOpen(_), Some(reply @ HttpOutput::StreamOpen(_)))
                    | (HttpYield::StreamRead(_), Some(reply @ HttpOutput::StreamRead(_)))
                    | (HttpYield::StreamClose(_), Some(reply @ HttpOutput::StreamClose(_))) => {
                        reply
                    }
                    (ask, reply) => panic!("expected {}, got {}", kind(reply.as_ref()), name(ask)),
                };

                asked.push(request);
                answer.reply(reply);
            }
            PumpState::Complete(output) => break output,
        }
    };

    let left = replies.count();
    assert_eq!(left, 0, "{left} replies never asked");

    Run { output, asked }
}

/// A reply to `HttpSend`: a response of `status` carrying `body`.
pub(crate) fn send(status: u16, body: &[u8]) -> HttpOutput<'static> {
    HttpOutput::Send(Ok(response(status, &[], body)))
}

/// A reply to `HttpSend`: a 200 carrying `body`.
pub(crate) fn ok(body: &[u8]) -> HttpOutput<'static> {
    send(200, body)
}

/// A reply to `HttpSend`: a response of `status` carrying `headers` and no
/// body.
pub(crate) fn send_with(status: u16, headers: &[(&str, &str)]) -> HttpOutput<'static> {
    HttpOutput::Send(Ok(response(status, headers, b"")))
}

/// A reply to `HttpSend`: the host failed it.
pub(crate) fn fail(err: HttpSendError) -> HttpOutput<'static> {
    HttpOutput::Send(Err(err))
}

/// A reply to `HttpStreamOpen`: stream 0, its head of `status` with
/// `headers`.
pub(crate) fn open(status: u16, headers: &[(&str, &str)]) -> HttpOutput<'static> {
    let head = HttpStreamHead {
        stream: HttpStream(0),
        response: response(status, headers, b""),
    };

    HttpOutput::StreamOpen(Ok(head))
}

/// A reply to `HttpStreamRead`: the next piece of the body, `None` once it
/// ended.
pub(crate) fn piece(bytes: Option<&[u8]>) -> HttpOutput<'static> {
    HttpOutput::StreamRead(Ok(bytes.map(<[u8]>::to_vec)))
}

/// A reply to `HttpStreamClose`.
pub(crate) fn close() -> HttpOutput<'static> {
    HttpOutput::StreamClose(Ok(()))
}

/// A response of `status` carrying `headers` and `body`.
pub(crate) fn response(status: u16, headers: &[(&str, &str)], body: &[u8]) -> HttpResponse {
    HttpResponse {
        status: HttpStatusCode(status),
        version: "HTTP/1.1".into(),
        headers: headers
            .iter()
            .map(|(name, value)| (name.to_lowercase(), String::from(*value)))
            .collect(),
        body: body.to_vec(),
    }
}

fn name(ask: &HttpYield) -> String {
    match ask {
        HttpYield::Send(params) => format!("Send({:?})", params.request),
        HttpYield::StreamOpen(params) => format!("StreamOpen({:?})", params.request),
        HttpYield::StreamRead(stream) => format!("StreamRead({stream:?})"),
        HttpYield::StreamClose(stream) => format!("StreamClose({stream:?})"),
    }
}

fn kind(reply: Option<&HttpOutput<'static>>) -> &'static str {
    match reply {
        Some(HttpOutput::Send(_)) => "Send",
        Some(HttpOutput::StreamOpen(_)) => "StreamOpen",
        Some(HttpOutput::StreamRead(_)) => "StreamRead",
        Some(HttpOutput::StreamClose(_)) => "StreamClose",
        _ => "nothing",
    }
}

/// Runs `coroutine` inside io-http's layer, over a network host handing
/// the canned `reads` in order, then the end of the stream; gives the
/// output and the bytes written.
///
/// Every connection gets the same handle, and the layer probes no idle
/// connection, so the reads go to whichever exchange asks next.
pub(crate) fn layered<F: Future>(coroutine: F, reads: &[&[u8]]) -> (F::Output, Vec<u8>) {
    let inner = pin!(coroutine);
    let mut layer = HttpLayer::default();
    layer.probe = false;
    let outer = pin!(http_layer(Io::<Net>::new(), inner, &mut layer));
    let mut buffers = ReadBuffers::new(64, 64 * 1024 * 1024);
    let mut pump = Pump::<Net, _, _>::new(outer, &mut buffers);
    let mut reads = reads.iter();
    let mut written = Vec::new();

    let output = loop {
        let (request, mut answer) = match pump.resume() {
            PumpState::Yielded { request, answer } => (request, answer),
            PumpState::Complete(output) => break output,
        };

        match request {
            NetYield::Connect(_) => answer.reply(NetOutput::Connect(Ok(HANDLE))),
            NetYield::TlsUpgrade(_) => answer.reply(NetOutput::TlsUpgrade(Ok(()))),
            NetYield::Write((_, bytes)) => {
                written.extend_from_slice(&bytes);
                answer.reply(NetOutput::Write(Ok(())));
            }
            NetYield::Close(handle) => {
                answer.buffers().remove(handle);
                answer.reply(NetOutput::Close(Ok(())));
            }
            NetYield::Read((handle, _)) => {
                let mut rest = reads.next().copied().unwrap_or_default();

                loop {
                    let spare = answer.spare(handle).expect("read buffer full");
                    let n = spare.len().min(rest.len());
                    spare[..n].copy_from_slice(&rest[..n]);
                    rest = &rest[n..];

                    if rest.is_empty() {
                        answer.filled(handle, n);
                        break;
                    }

                    answer.buffers().filled(handle, n);
                }
            }
        }
    };

    (output, written)
}

/// The handle every connection of [`layered`] gets.
const HANDLE: Handle = Handle(0);

/// The request `coroutine` sends first, the coroutine dropped there.
pub(crate) fn request<F: Future>(coroutine: F) -> HttpRequest {
    let coroutine = pin!(coroutine);
    let mut pump = Pump::<Http, _, _>::new(coroutine, ReadBuffer::new(1, 1));

    match pump.resume() {
        PumpState::Yielded {
            request: HttpYield::Send(params) | HttpYield::StreamOpen(params),
            ..
        } => params.request,
        PumpState::Yielded { request, .. } => panic!("expected a request, got {}", name(&request)),
        PumpState::Complete(_) => panic!("expected a request, got the output"),
    }
}

/// The wire bytes of `request`, as HTTP/1.1 writes them.
pub(crate) fn wire(request: &HttpRequest) -> String {
    let bytes = request.to_http_11_vec().expect("serialisable request");
    String::from_utf8(bytes).expect("UTF-8 request")
}
