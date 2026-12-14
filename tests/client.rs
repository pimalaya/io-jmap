//! # Async command test
//!
//! The commands of `JmapRunAsync` on an `app_async!` catalogue over a
//! scripted net module standing in for the servers: their futures are
//! `Send`. Kept until an async net host serves `ServeAsync<Net, _>`
//! (owner question, cairn/changes/two-level-tests).

mod net;

use std::{
    future::Future,
    pin::pin,
    task::{Context, Poll, Waker},
};

use io_jmap::{
    client::{JmapClientState, JmapRunAsync},
    rfc8620::event_source::{JmapCloseAfter, subscribe::JmapEventSourceOptions},
};
use secrecy::SecretString;
use url::Url;

mod futures {
    use io_free::app_async;

    app_async! {
        net: crate::net;
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());

    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut cx) {
            return output;
        }
    }
}

fn assert_send<T: Send>(_: T) {}

/// A 200 carrying the JSON `body`.
fn ok(body: &str) -> Vec<u8> {
    let len = body.len();
    format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\n\r\n{body}").into_bytes()
}

/// A session whose API, blobs and Event Source are on `base`.
fn session_json(base: &str) -> String {
    serde_json::json!({
        "username": "alice",
        "accounts": {},
        "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
        "capabilities": { "urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {} },
        "apiUrl": format!("{base}/api"),
        "downloadUrl": format!("{base}/download/{{accountId}}/{{blobId}}/{{name}}"),
        "uploadUrl": format!("{base}/upload/{{accountId}}"),
        "eventSourceUrl": format!("{base}/events?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
        "state": "s",
    })
    .to_string()
}

fn state() -> JmapClientState {
    JmapClientState::new(SecretString::from("Bearer t"))
}

/// The commands run on an asynchronous catalogue as on a blocking one,
/// their futures moving onto a spawned task.
#[test]
fn commands_run_as_send_futures() {
    let mut app = futures::App::new(&());
    let mut state = state();
    let url: Url = "https://mail.example.com".parse().unwrap();
    let session = session_json("https://mail.example.com");
    app.modules.net.reply([ok(&session).as_slice()]);

    let session = block_on(app.jmap_session_get(&mut state, &url)).unwrap();
    assert_eq!(session.username, "alice");

    let opts = JmapEventSourceOptions::default();
    assert_send(app.jmap_session_get(&mut state, &url));
    assert_send(app.jmap_mailbox_get(&mut state, Default::default()));
    assert_send(app.jmap_email_changes(&mut state, "s1", Default::default()));
    assert_send(app.jmap_event_source_open(
        &mut state,
        &["Email"],
        30,
        JmapCloseAfter::State,
        opts,
    ));
    assert_send(app.jmap_blob_download(&mut state, &url));
}
