//! # Log tests
//!
//! Checks what the library logs of the URLs it requests.
//!
//! Alone in its test binary, the capturing logger being global.

mod scripted;

use std::sync::Mutex;

use io_free::io::Io;
use io_http::coroutine::Http;
use io_jmap::rfc8620::{
    blob_download::jmap_blob_download,
    blob_upload::jmap_blob_upload,
    event_source::{
        JmapCloseAfter,
        subscribe::{JmapEventSourceOptions, jmap_event_source_open},
    },
    request::JmapBatch,
    send::jmap_send,
    session::JmapSession,
    session_get::jmap_session_get,
};
use log::{LevelFilter, Log, Metadata, Record};
use secrecy::SecretString;
use url::Url;

use crate::scripted::request;

const IO: Io<Http> = Io::new();

static RECORDS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Logger keeping what this library logs, not what its dependencies do.
struct Capture;

impl Log for Capture {
    fn enabled(&self, _: &Metadata) -> bool {
        true
    }

    fn log(&self, record: &Record) {
        if record.target().starts_with("io_jmap") {
            RECORDS.lock().unwrap().push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

#[test]
fn logged_urls_carry_no_userinfo_nor_query() {
    log::set_logger(&Capture).unwrap();
    log::set_max_level(LevelFilter::Trace);

    let secret = "https://user:hunter2@api.example.com/jmap/x?token=s3cr3t";
    let url: Url = secret.parse().unwrap();
    let auth = SecretString::from("Bearer t");
    let session: JmapSession = serde_json::from_value(serde_json::json!({
        "username": "",
        "accounts": {},
        "primaryAccounts": {},
        "capabilities": {},
        "apiUrl": secret,
        "downloadUrl": "",
        "uploadUrl": "",
        "eventSourceUrl": secret,
        "state": "",
    }))
    .unwrap();
    let batch = JmapBatch::new().into_request(Vec::new());
    let opts = JmapEventSourceOptions::default();

    request(jmap_session_get(IO, &auth, &url));
    request(jmap_blob_download(IO, &auth, &url, 1024));
    request(jmap_blob_upload(IO, &auth, &url, "text/plain", Vec::new()));
    request(jmap_send(IO, &auth, &url, &batch));
    request(jmap_event_source_open(
        IO,
        &session,
        &auth,
        &[],
        30,
        JmapCloseAfter::No,
        opts,
    ));

    let records = RECORDS.lock().unwrap();
    let urls: Vec<_> = records
        .iter()
        .filter(|record| {
            record.contains("https://[REDACTED]@api.example.com/jmap/x?token=[REDACTED]")
        })
        .collect();

    assert_eq!(urls.len(), 5, "{records:?}");

    for record in records.iter() {
        assert!(!record.contains("hunter2"), "{record}");
        assert!(!record.contains("s3cr3t"), "{record}");
    }
}
