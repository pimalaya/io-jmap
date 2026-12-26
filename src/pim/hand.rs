//! # Binding run by hand
//!
//! The harness of the unit tests of the binding: a capability resumed in
//! the test's thread over a server that answers written responses, one per
//! read.

use core::{future::Future, pin::pin};

use alloc::{
    collections::VecDeque,
    format,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};

use io_free::{
    buffer::{Handle, ReadBuffer},
    io::Io,
    pump::{Pump, PumpState},
    vocab,
};
use io_net::{NetAnswer, NetOutput, NetYield, connect::NetProfile};
use io_pim::error::{PimError, Result};
use secrecy::SecretString;
use serde_json::{Value, json};
use url::Url;

use crate::{
    client::JmapClientState,
    pim::{JmapPimAuth, JmapPimConfig},
    rfc8620::session::JmapSession,
};

vocab! {
    Hand, HandYield, HandOutput {
        Net(group io_net::net_group),
    }
}

pub(crate) const IO: Io<Hand> = Io::new();

/// Runs `coroutine` over [`Hand`], each connect answered `Handle(0)`,
/// each read the next of `reads`: its output and what it wrote, with a
/// line in angle brackets for each closing.
pub(crate) fn hand<F: Future>(reads: &[Vec<u8>], coroutine: F) -> (F::Output, String) {
    let (output, written, _) = hand_connects(reads, coroutine);
    (output, written)
}

/// Runs `coroutine` as [`hand`] does: its output, what it wrote and
/// the profile of each connect it asked.
pub(crate) fn hand_connects<F: Future>(
    reads: &[Vec<u8>],
    coroutine: F,
) -> (F::Output, String, Vec<NetProfile>) {
    let coroutine = pin!(coroutine);
    let mut buffer = ReadBuffer::new(1024, 64 * 1024);
    let mut pump = Pump::<Hand, _, _>::new(coroutine, &mut buffer);
    let mut reads = VecDeque::from_iter(reads.iter());
    let mut written = Vec::new();
    let mut connects = Vec::new();

    let output = loop {
        let (request, mut answer) = match pump.resume() {
            PumpState::Yielded { request, answer } => (request, answer),
            PumpState::Complete(output) => break output,
        };

        match request {
            HandYield::Net(NetYield::Connect(to)) => {
                connects.push(to.profile);
                answer.reply(HandOutput::Net(NetOutput::Connect(Ok(Handle(0)))));
            }
            HandYield::Net(NetYield::Write(params)) => {
                written.extend_from_slice(&params.bytes);
                answer.reply(HandOutput::Net(NetOutput::Write(Ok(()))));
            }
            HandYield::Net(NetYield::Read(params)) => {
                let chunk = reads.pop_front().map(Vec::as_slice).unwrap_or_default();
                let spare = answer.spare(params.handle).expect("read buffer full");
                spare[..chunk.len()].copy_from_slice(chunk);
                answer.filled(params.handle, chunk.len());
            }
            HandYield::Net(NetYield::Close(_)) => {
                written.extend_from_slice(b"<close>\r\n");
                answer.reply(HandOutput::Net(NetOutput::Close(Ok(()))));
            }
            _ => panic!("a binding asks no other request"),
        }
    };

    assert!(reads.is_empty(), "{} reads never asked", reads.len());
    (output, String::from_utf8(written).unwrap(), connects)
}

/// The error of a capability expected to fail.
pub(crate) fn refusal<T>(result: Result<T>) -> PimError {
    match result {
        Ok(_) => panic!("expected a refusal"),
        Err(err) => err,
    }
}

/// An HTTP response of `status` carrying `body`.
pub(crate) fn http(status: &str, body: &str) -> Vec<u8> {
    let len = body.len();
    format!("HTTP/1.1 {status}\r\nContent-Length: {len}\r\n\r\n{body}").into_bytes()
}

/// A 200 answering the method calls with `responses`, each a name and
/// its arguments, named `c0`, `c1` and so on.
pub(crate) fn ok(responses: &[(&str, Value)]) -> Vec<u8> {
    let responses = responses.iter().enumerate();
    let responses = responses.map(|(i, (name, args))| json!([name, args, format!("c{i}")]));
    let body = json!({
        "methodResponses": Vec::from_iter(responses),
        "sessionState": "s",
    });
    http("200 OK", &body.to_string())
}

/// A configuration, and a session lent to it advertising
/// `capabilities` beside mail.
pub(crate) fn account(capabilities: &[&str]) -> (JmapPimConfig, JmapClientState) {
    let mut advertised = json!({
        "urn:ietf:params:jmap:core": {},
        "urn:ietf:params:jmap:mail": {},
    });
    let mut primary = json!({ "urn:ietf:params:jmap:mail": "A" });
    for capability in capabilities {
        advertised[capability] = json!({});
        primary[capability] = json!("A");
    }
    let session = json!({
        "username": "alice",
        "accounts": {},
        "primaryAccounts": primary,
        "capabilities": advertised,
        "apiUrl": "http://jmap.x/api",
        "downloadUrl": "http://jmap.x/download/{accountId}/{blobId}/{name}",
        "uploadUrl": "http://jmap.x/upload/{accountId}",
        "eventSourceUrl": "http://jmap.x/events",
        "state": "s",
    });
    let session: JmapSession = serde_json::from_value(session).unwrap();
    let mut state = JmapClientState::new(SecretString::from("Bearer t"));
    state.session = Some(Arc::new(session));
    state.http.probe = false;
    let config = JmapPimConfig {
        server: Url::parse("http://jmap.x/session").unwrap(),
        alpn: Vec::new(),
        auth: JmapPimAuth::Bearer,
        identity_id: None,
        drafts_mailbox_id: None,
        sent_mailbox_id: None,
        profile: NetProfile::default(),
    };
    (config, state)
}
