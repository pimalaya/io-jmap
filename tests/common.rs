//! # Live test flow
//!
//! Shared helpers for provider integration tests.
//!
//! Each test runs the commands on a catalogue over the net module of
//! io-net-std against a live JMAP server. Call [`run_jmap`] for plain HTTP
//! (e.g. a local Stalwart instance) or [`run_jmaps`] for HTTPS (e.g.
//! Fastmail).
//!
//! The full test flow exercises:
//!
//! ```text
//! SESSION GET           (Stalwart from the base URL, through
//!                          /.well-known/jmap; Fastmail from the session URL)
//!   → MAILBOX QUERY       (baseline: at least one mailbox exists)
//!   → MAILBOX SET create  (create test mailbox)
//!   → MAILBOX GET         (verify creation)
//!   → MAILBOX SET update  (rename)
//!   → MAILBOX CHANGES     (the rename is listed as updated)
//!   → MAILBOX GET         (verify rename)
//!   → RAW Mailbox/get     (one raw call)
//!   → BLOB UPLOAD         (upload raw RFC 5322 message)
//!   → EMAIL PARSE         (parse the uploaded blob)
//!   → EMAIL IMPORT        (import blob into test mailbox)
//!   → BLOB DOWNLOAD       (the uploaded bytes come back)
//!   → EMAIL QUERY         (verify exactly one email in mailbox)
//!   → EMAIL GET           (fetch by id)
//!   → EMAIL SET           (add $seen keyword)
//!   → EMAIL CHANGES       (the keyword is listed as updated)
//!   → EMAIL SET           (remove $seen keyword)
//!   → THREAD GET          (verify thread references the email)
//!   → EMAIL SET destroy   (cleanup)
//!   → MAILBOX SET destroy (cleanup)
//! ```
//!
//! The state keeps one connection per origin: the requests after the
//! session reuse it, an upload URL on another host gets its own.

#![allow(dead_code)]

use std::{
    collections::BTreeMap,
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use io_free::app;
use io_jmap::{
    client::{JmapClientState, JmapRun},
    rfc8620::request::JmapBatch,
    rfc8621::{
        email::{changes::*, get::*, import::*, parse::*, query::*, set::*},
        mailbox::{changes::*, get::*, query::*, set::*},
        thread::get::*,
    },
};
use io_net_std::view::NetView;
use secrecy::SecretString;
use url::Url;

app! {
    net: io_net_std;
    env: io_env_std;
}

/// The application's configuration: the net view alone, shared with the
/// net module.
struct Config(Arc<NetView>);

impl AsRef<Arc<NetView>> for Config {
    fn as_ref(&self) -> &Arc<NetView> {
        &self.0
    }
}

/// A shared end-to-end JMAP test flow over plain HTTP.
pub fn run_jmap(host: &str, port: u16, http_auth: &str, email: &str) {
    let _ = env_logger::try_init();
    let base_url = format!("http://{host}:{port}/");
    run(&base_url, http_auth, email)
}

/// A shared end-to-end JMAP test flow over HTTPS (TLS).
pub fn run_jmaps(host: &str, _port: u16, http_auth: &str, email: &str) {
    let _ = env_logger::try_init();
    let session_url = format!("https://{host}/jmap/session");
    run(&session_url, http_auth, email)
}

/// The flow, its session read from `session_url`: a session URL, or a base
/// URL read through `/.well-known/jmap`.
fn run(session_url: &str, http_auth: &str, email: &str) {
    let token = SecretString::from(http_auth.to_owned());

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let mbox_name = format!("io-jmap-test-{ts}");
    let session_url = Url::parse(session_url).expect("parse session URL");

    let view = NetView {
        read_timeout: Some(Duration::from_secs(60)),
        ..NetView::default()
    };

    let mut app = App::new(&Config(Arc::new(view)));
    let mut state = JmapClientState::new(token);
    let session = app
        .jmap_session_get(&mut state, &session_url)
        .unwrap_or_else(|err| panic!("SESSION GET: {err}"));

    let account_id = session.primary_account_id_for("urn:ietf:params:jmap:mail");
    assert!(
        !account_id.is_empty(),
        "primary mail account id should not be empty"
    );

    {
        let JmapMailboxQueryOutput { mailboxes, .. } = app
            .jmap_mailbox_query(&mut state, JmapMailboxQueryOptions::default())
            .unwrap_or_else(|err| panic!("MAILBOX QUERY: {err}"));

        assert!(
            !mailboxes.is_empty(),
            "mailbox query should return at least one mailbox"
        );
    }

    let mbox_id = {
        let mut create = BTreeMap::new();
        create.insert(
            "new-mbox".to_owned(),
            JmapMailboxCreate {
                name: Some(mbox_name.clone()),
                is_subscribed: Some(true),
                ..Default::default()
            },
        );
        let args = JmapMailboxSetArgs {
            create: Some(create),
            ..Default::default()
        };

        let JmapMailboxSetOutput {
            created,
            not_created,
            ..
        } = app
            .jmap_mailbox_set(&mut state, args)
            .unwrap_or_else(|err| panic!("MAILBOX SET create: {err}"));

        assert!(
            not_created.is_empty(),
            "MAILBOX SET create: not_created = {not_created:?}"
        );

        created
            .get("new-mbox")
            .expect("created mailbox missing from MAILBOX SET response")
            .id
            .clone()
            .expect("created mailbox has no id")
    };

    let mailbox_state = {
        let opts = JmapMailboxGetOptions {
            ids: Some(vec![mbox_id.clone()]),
            ..Default::default()
        };

        let JmapMailboxGetOutput {
            mailboxes,
            not_found,
            new_state,
            ..
        } = app
            .jmap_mailbox_get(&mut state, opts)
            .unwrap_or_else(|err| panic!("MAILBOX GET: {err}"));

        assert!(
            not_found.is_empty(),
            "MAILBOX GET: not_found = {not_found:?}"
        );
        assert_eq!(
            mailboxes[0].id.as_deref(),
            Some(mbox_id.as_str()),
            "MAILBOX GET: id mismatch"
        );
        assert_eq!(
            mailboxes[0].name.as_deref(),
            Some(mbox_name.as_str()),
            "MAILBOX GET: name mismatch"
        );

        new_state
    };

    let mbox_name_2 = format!("{mbox_name}-renamed");

    {
        let mut update = BTreeMap::new();
        update.insert(
            mbox_id.clone(),
            JmapMailboxUpdate {
                name: Some(mbox_name_2.clone()),
                ..Default::default()
            },
        );
        let args = JmapMailboxSetArgs {
            update: Some(update),
            ..Default::default()
        };

        let JmapMailboxSetOutput { not_updated, .. } = app
            .jmap_mailbox_set(&mut state, args)
            .unwrap_or_else(|err| panic!("MAILBOX SET rename: {err}"));

        assert!(
            not_updated.is_empty(),
            "MAILBOX SET rename: not_updated = {not_updated:?}"
        );
    }

    {
        let opts = JmapMailboxChangesOptions::default();
        let changes = app
            .jmap_mailbox_changes(&mut state, mailbox_state, opts)
            .unwrap_or_else(|err| panic!("MAILBOX CHANGES: {err}"));

        assert!(
            changes.updated.contains(&mbox_id),
            "MAILBOX CHANGES: rename not listed: {changes:?}"
        );
    }

    {
        let opts = JmapMailboxGetOptions {
            ids: Some(vec![mbox_id.clone()]),
            ..Default::default()
        };

        let JmapMailboxGetOutput { mailboxes, .. } = app
            .jmap_mailbox_get(&mut state, opts)
            .unwrap_or_else(|err| panic!("MAILBOX GET after rename: {err}"));

        assert_eq!(
            mailboxes[0].name.as_deref(),
            Some(mbox_name_2.as_str()),
            "MAILBOX GET: rename not reflected"
        );
    }

    {
        let mut batch = JmapBatch::new();
        let args = serde_json::json!({ "accountId": account_id, "ids": [mbox_id] });
        let call_id = batch.add("Mailbox/get", args);
        let using = ["urn:ietf:params:jmap:core", "urn:ietf:params:jmap:mail"];
        let request = batch.into_request(using.map(String::from).to_vec());

        let response = app
            .jmap_raw(&mut state, request)
            .unwrap_or_else(|err| panic!("RAW Mailbox/get: {err}"));

        let (name, args, id) = &response.method_responses[0];
        assert_eq!(
            (name.as_str(), id.as_str()),
            ("Mailbox/get", call_id.as_str())
        );
        assert!(args.get().contains(&mbox_name_2), "RAW Mailbox/get: {args}");
    }

    let eml = build_eml(email).into_bytes();

    let blob_id = {
        let upload_url = session
            .resolve_upload_url(&account_id)
            .expect("parse upload URL");

        app.jmap_blob_upload(&mut state, &upload_url, "message/rfc822", eml.clone())
            .unwrap_or_else(|err| panic!("BLOB UPLOAD: {err}"))
            .blob_id
    };

    {
        let blob_ids = vec![blob_id.clone()];
        let opts = JmapEmailParseOptions::default();

        let JmapEmailParseOutput { parsed, .. } = app
            .jmap_email_parse(&mut state, blob_ids, opts)
            .unwrap_or_else(|err| panic!("EMAIL PARSE: {err}"));

        let parsed = parsed.get(&blob_id).expect("EMAIL PARSE: blob not parsed");
        assert_eq!(
            parsed.subject.as_deref(),
            Some("io-jmap integration test"),
            "EMAIL PARSE: subject mismatch"
        );
    }

    {
        let mut mailbox_ids = BTreeMap::new();
        mailbox_ids.insert(mbox_id.clone(), true);
        let mut emails = BTreeMap::new();
        emails.insert(
            "e1".to_owned(),
            JmapEmailImportArgs {
                blob_id: blob_id.clone(),
                mailbox_ids,
                keywords: None,
                received_at: None,
            },
        );

        let JmapEmailImportOutput { not_created, .. } = app
            .jmap_email_import(&mut state, emails)
            .unwrap_or_else(|err| panic!("EMAIL IMPORT: {err}"));

        assert!(
            not_created.is_empty(),
            "EMAIL IMPORT: not_created = {not_created:?}"
        );
    }

    {
        let download_url = session
            .resolve_download_url(&account_id, &blob_id, "test.eml", "message/rfc822")
            .expect("parse download URL");

        let data = app
            .jmap_blob_download(&mut state, &download_url)
            .unwrap_or_else(|err| panic!("BLOB DOWNLOAD: {err}"));

        assert_eq!(data, eml, "BLOB DOWNLOAD: bytes differ from the upload");
    }

    let (email_id, thread_id) = {
        let filter = JmapEmailFilter {
            in_mailbox: Some(mbox_id.clone()),
            ..Default::default()
        };
        let opts = JmapEmailQueryOptions {
            filter: Some(filter.into()),
            ..Default::default()
        };

        let JmapEmailQueryOutput { emails, .. } = app
            .jmap_email_query(&mut state, opts)
            .unwrap_or_else(|err| panic!("EMAIL QUERY: {err}"));

        assert_eq!(emails.len(), 1, "expected exactly one email after import");
        let id = emails[0].id.clone().expect("email id");
        let tid = emails[0].thread_id.clone().expect("thread id");
        (id, tid)
    };

    let email_state = {
        let ids = vec![email_id.clone()];

        let JmapEmailGetOutput {
            emails,
            not_found,
            new_state,
            ..
        } = app
            .jmap_email_get(&mut state, ids, JmapEmailGetOptions::default())
            .unwrap_or_else(|err| panic!("EMAIL GET: {err}"));

        assert!(not_found.is_empty(), "EMAIL GET: not_found = {not_found:?}");
        assert_eq!(
            emails[0].id.as_deref(),
            Some(email_id.as_str()),
            "EMAIL GET: id mismatch"
        );

        new_state
    };

    {
        let mut args = JmapEmailSetArgs::default();
        args.set_keyword(&email_id, "$seen");

        let JmapEmailSetOutput { not_updated, .. } = app
            .jmap_email_set(&mut state, args)
            .unwrap_or_else(|err| panic!("EMAIL SET $seen: {err}"));

        assert!(
            not_updated.is_empty(),
            "EMAIL SET $seen: not_updated = {not_updated:?}"
        );
    }

    {
        let opts = JmapEmailChangesOptions::default();
        let changes = app
            .jmap_email_changes(&mut state, email_state, opts)
            .unwrap_or_else(|err| panic!("EMAIL CHANGES: {err}"));

        assert!(
            changes.updated.contains(&email_id),
            "EMAIL CHANGES: keyword not listed: {changes:?}"
        );
    }

    {
        let mut args = JmapEmailSetArgs::default();
        args.unset_keyword(&email_id, "$seen");

        let JmapEmailSetOutput { not_updated, .. } = app
            .jmap_email_set(&mut state, args)
            .unwrap_or_else(|err| panic!("EMAIL SET remove $seen: {err}"));

        assert!(
            not_updated.is_empty(),
            "EMAIL SET remove $seen: not_updated = {not_updated:?}"
        );
    }

    {
        let JmapThreadGetOutput {
            threads, not_found, ..
        } = app
            .jmap_thread_get(&mut state, vec![thread_id.clone()])
            .unwrap_or_else(|err| panic!("THREAD GET: {err}"));

        assert!(
            not_found.is_empty(),
            "THREAD GET: not_found = {not_found:?}"
        );
        assert_eq!(threads[0].id, thread_id, "THREAD GET: id mismatch");
        assert!(
            threads[0].email_ids.contains(&email_id),
            "THREAD GET: email not referenced in thread"
        );
    }

    {
        let mut args = JmapEmailSetArgs::default();
        args.destroy(&email_id);

        let JmapEmailSetOutput { not_destroyed, .. } = app
            .jmap_email_set(&mut state, args)
            .unwrap_or_else(|err| panic!("EMAIL destroy: {err}"));

        assert!(
            not_destroyed.is_empty(),
            "EMAIL destroy: not_destroyed = {not_destroyed:?}"
        );
    }

    {
        let args = JmapMailboxSetArgs {
            destroy: Some(vec![mbox_id.clone()]),
            ..Default::default()
        };

        let JmapMailboxSetOutput { not_destroyed, .. } = app
            .jmap_mailbox_set(&mut state, args)
            .unwrap_or_else(|err| panic!("MAILBOX destroy: {err}"));

        assert!(
            not_destroyed.is_empty(),
            "MAILBOX destroy: not_destroyed = {not_destroyed:?}"
        );
    }
}

fn build_eml(email: &str) -> String {
    [
        &format!("From: io-jmap test <{email}>"),
        &format!("To: io-jmap test <{email}>"),
        "Subject: io-jmap integration test",
        "Date: Thu, 01 Jan 2026 00:00:00 +0000",
        "MIME-Version: 1.0",
        "Content-Type: text/plain; charset=utf-8",
        "",
        "This is an automated test email from io-jmap integration tests.",
    ]
    .join("\r\n")
}
