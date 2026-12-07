//! # RFC 8621 tests
//!
//! JMAP for Mail through the public API: the coroutines on a scripted host
//! answering with canned HTTP responses, no network, and the mail types.

extern crate alloc;

mod scripted;

use std::{collections::BTreeMap, error::Error};

use io_free::io::Io;
use io_http::{
    coroutine::{Http, HttpOutput, HttpSendError},
    rfc9112::send::Http11SendError,
};
use io_jmap::{
    rfc8620::{
        error::JmapMethodError,
        get::JmapGetError,
        send::JmapSendError,
        session::{JmapSession, JmapSessionAccountError},
        set::JmapSetError,
    },
    rfc8621::{
        email::{
            copy::*,
            get::{JmapEmailGetError, JmapEmailGetOptions, JmapEmailGetOutput, jmap_email_get},
            import::*,
            parse::*,
            query::{
                JmapEmailComparator, JmapEmailQueryError, JmapEmailQueryOptions,
                JmapEmailQueryOutput, jmap_email_query,
            },
            set::*,
        },
        email_submission::{JmapEmailSubmissionSetItemError, cancel::*, set::*},
        identity::set::JmapIdentityUpdate,
        mailbox::{
            get::{
                JmapMailboxGetError, JmapMailboxGetOptions, JmapMailboxGetOutput, jmap_mailbox_get,
            },
            query::{
                JmapMailboxQueryError, JmapMailboxQueryOptions, JmapMailboxQueryOutput,
                jmap_mailbox_query,
            },
            set::{
                JmapMailboxCreate, JmapMailboxSetArgs, JmapMailboxSetError,
                JmapMailboxSetItemError, JmapMailboxSetOutput, JmapMailboxUpdate, jmap_mailbox_set,
            },
        },
        vacation_response::get::{JmapVacationResponseGetError, jmap_vacation_response_get},
    },
};
use secrecy::SecretString;
use serde_json::{Value, from_value, json};

use crate::scripted::{body, ok, request, run, script, send};

/// A minimal session object with a single mail account `acc1`.
const IO: Io<Http> = Io::new();

const SESSION_JSON: &[u8] = br#"{
  "username": "user@example.com",
  "accounts": {
    "acc1": {
      "name": "Test Account",
      "isPersonal": true,
      "isReadOnly": false,
      "accountCapabilities": {}
    }
  },
  "primaryAccounts": {
    "urn:ietf:params:jmap:core": "acc1",
    "urn:ietf:params:jmap:mail": "acc1"
  },
  "capabilities": {
    "urn:ietf:params:jmap:core": {},
    "urn:ietf:params:jmap:mail": {}
  },
  "apiUrl": "http://example.com/jmap/api/",
  "downloadUrl": "http://example.com/jmap/download/{accountId}/{blobId}/{name}?accept={type}",
  "uploadUrl": "http://example.com/jmap/upload/{accountId}/",
  "eventSourceUrl": "http://example.com/jmap/eventsource/",
  "state": "s1"
}"#;

fn make_session() -> JmapSession {
    serde_json::from_slice(SESSION_JSON).expect("parse test session")
}

fn make_token() -> SecretString {
    SecretString::from("Bearer test-token")
}

fn run_mailbox_query(
    reply: HttpOutput<'static>,
) -> Result<JmapMailboxQueryOutput, JmapMailboxQueryError> {
    let session = make_session();
    let token = make_token();
    let opts = JmapMailboxQueryOptions::default();
    run(jmap_mailbox_query(IO, &session, &token, opts), reply)
}

fn run_mailbox_get(
    reply: HttpOutput<'static>,
    ids: Option<Vec<String>>,
) -> Result<JmapMailboxGetOutput, JmapMailboxGetError> {
    let session = make_session();
    let token = make_token();
    let opts = JmapMailboxGetOptions {
        ids,
        ..Default::default()
    };
    run(jmap_mailbox_get(IO, &session, &token, opts), reply)
}

fn run_mailbox_set(
    reply: HttpOutput<'static>,
    args: JmapMailboxSetArgs,
) -> Result<JmapMailboxSetOutput, JmapMailboxSetError> {
    let session = make_session();
    let token = make_token();
    run(jmap_mailbox_set(IO, &session, &token, args), reply)
}

fn run_email_query(
    reply: HttpOutput<'static>,
) -> Result<JmapEmailQueryOutput, JmapEmailQueryError> {
    let session = make_session();
    let token = make_token();
    let opts = JmapEmailQueryOptions::default();
    run(jmap_email_query(IO, &session, &token, opts), reply)
}

fn run_email_get(
    reply: HttpOutput<'static>,
    ids: Vec<String>,
) -> Result<JmapEmailGetOutput, JmapEmailGetError> {
    let session = make_session();
    let token = make_token();
    let opts = JmapEmailGetOptions::default();
    run(jmap_email_get(IO, &session, &token, ids, opts), reply)
}

#[test]
fn mailbox_query_ok() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/query", {"queryState": "s1", "position": 0, "ids": ["mbox1", "mbox2"]}, "c0"],
        ["Mailbox/get", {
          "state": "s1",
          "list": [
            {"id": "mbox1", "name": "Inbox"},
            {"id": "mbox2", "name": "Sent"}
          ],
          "notFound": []
        }, "c1"]
      ],
      "sessionState": "s1"
    }"#;

    match run_mailbox_query(ok(body)) {
        Ok(JmapMailboxQueryOutput { mailboxes, .. }) => {
            assert_eq!(mailboxes.len(), 2, "expected 2 mailboxes");
            assert_eq!(mailboxes[0].id.as_deref(), Some("mbox1"));
            assert_eq!(mailboxes[0].name.as_deref(), Some("Inbox"));
            assert_eq!(mailboxes[1].id.as_deref(), Some("mbox2"));
            assert_eq!(mailboxes[1].name.as_deref(), Some("Sent"));
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_query_keeps_the_query_order() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/query", {"queryState": "s1", "position": 0, "ids": ["m3", "m1", "m2"]}, "c0"],
        ["Mailbox/get", {
          "state": "s1",
          "list": [{"id": "m1"}, {"id": "m2"}, {"id": "m3"}],
          "notFound": []
        }, "c1"]
      ],
      "sessionState": "s1"
    }"#;

    let Ok(out) = run_mailbox_query(ok(body)) else {
        panic!("the query did not complete");
    };
    let ids: Vec<_> = out.mailboxes.iter().map(|m| m.id.as_deref()).collect();
    assert_eq!(ids, [Some("m3"), Some("m1"), Some("m2")]);
}

#[test]
fn mailbox_query_keeps_a_mailbox_that_does_not_deserialize() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/query", {"queryState": "s1", "position": 0, "ids": ["m2", "m1"]}, "c0"],
        ["Mailbox/get", {
          "state": "s1",
          "list": [{"id": "m1", "name": "Inbox"}, {"id": 2, "name": "Sent"}],
          "notFound": []
        }, "c1"]
      ],
      "sessionState": "s1"
    }"#;

    let Ok(out) = run_mailbox_query(ok(body)) else {
        panic!("the query did not complete");
    };
    let ids: Vec<_> = out.mailboxes.iter().map(|m| m.id.as_deref()).collect();
    assert_eq!(ids, [Some("m1")]);
    assert_eq!(out.unparsed.len(), 1);
    assert_eq!(out.unparsed[0].id, None);
    assert!(!out.unparsed[0].error.is_empty());
}

#[test]
fn mailbox_query_empty() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/query", {"queryState": "s1", "position": 0, "ids": []}, "c0"],
        ["Mailbox/get", {"state": "s1", "list": [], "notFound": []}, "c1"]
      ],
      "sessionState": "s1"
    }"#;

    match run_mailbox_query(ok(body)) {
        Ok(JmapMailboxQueryOutput {
            mailboxes, total, ..
        }) => {
            assert!(mailboxes.is_empty(), "expected no mailboxes");
            assert_eq!(total, None, "no total expected");
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_query_with_total() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/query", {"queryState": "s1", "position": 0, "total": 3, "ids": ["mbox1"]}, "c0"],
        ["Mailbox/get", {
          "state": "s1",
          "list": [{"id": "mbox1", "name": "Inbox"}],
          "notFound": []
        }, "c1"]
      ],
      "sessionState": "s1"
    }"#;

    match run_mailbox_query(ok(body)) {
        Ok(JmapMailboxQueryOutput {
            mailboxes,
            total,
            position,
            ..
        }) => {
            assert_eq!(mailboxes.len(), 1);
            assert_eq!(total, Some(3), "total should be 3");
            assert_eq!(position, 0, "position should be 0");
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_query_method_error() {
    let body = br#"{
      "methodResponses": [
        ["error", {"type": "unknownMethod"}, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_mailbox_query(ok(body)) {
        Err(err) => {
            assert!(
                chain_text(&err).contains("unknownMethod"),
                "expected unknownMethod error, got: {err}"
            );
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_query_missing_get_response() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/query", {"queryState": "s1", "position": 0, "ids": ["mbox1"]}, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_mailbox_query(ok(body)) {
        Err(err) => {
            assert!(
                err.to_string().contains("missing"),
                "expected missing response error, got: {err}"
            );
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_query_http_error() {
    match run_mailbox_query(send(401, b"{}")) {
        Err(err) => {
            assert!(
                chain_text(&err).contains("401"),
                "expected 401 error, got: {err}"
            );
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_get_ok() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/get", {
          "state": "s1",
          "list": [{"id": "mbox1", "name": "Inbox", "role": "inbox"}],
          "notFound": []
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_mailbox_get(ok(body), Some(vec!["mbox1".to_owned()])) {
        Ok(JmapMailboxGetOutput {
            mailboxes,
            not_found,
            new_state,
            ..
        }) => {
            assert!(not_found.is_empty(), "expected no not_found");
            assert_eq!(new_state, "s1");
            assert_eq!(mailboxes.len(), 1);
            assert_eq!(mailboxes[0].id.as_deref(), Some("mbox1"));
            assert_eq!(mailboxes[0].name.as_deref(), Some("Inbox"));
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_get_not_found() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/get", {
          "state": "s1",
          "list": [{"id": "mbox1", "name": "Inbox"}],
          "notFound": ["mbox-missing"]
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_mailbox_get(
        ok(body),
        Some(vec!["mbox1".to_owned(), "mbox-missing".to_owned()]),
    ) {
        Ok(JmapMailboxGetOutput {
            mailboxes,
            not_found,
            ..
        }) => {
            assert_eq!(mailboxes.len(), 1, "expected 1 found mailbox");
            assert_eq!(not_found, vec!["mbox-missing"], "expected not_found");
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_get_all() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/get", {
          "state": "s2",
          "list": [
            {"id": "mbox1", "name": "Inbox"},
            {"id": "mbox2", "name": "Drafts"},
            {"id": "mbox3", "name": "Sent"}
          ],
          "notFound": []
        }, "c0"]
      ],
      "sessionState": "s2"
    }"#;

    match run_mailbox_get(ok(body), None) {
        Ok(JmapMailboxGetOutput { mailboxes, .. }) => {
            assert_eq!(mailboxes.len(), 3, "expected 3 mailboxes");
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_set_create_ok() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/set", {
          "newState": "s2",
          "created": {
            "new-mbox": {"id": "mbox-created", "name": "TestBox"}
          }
        }, "c0"]
      ],
      "sessionState": "s2"
    }"#;

    let mut create = BTreeMap::new();
    create.insert(
        "new-mbox".to_owned(),
        JmapMailboxCreate {
            name: Some("TestBox".to_owned()),
            ..Default::default()
        },
    );
    let args = JmapMailboxSetArgs {
        create: Some(create),
        ..Default::default()
    };

    match run_mailbox_set(ok(body), args) {
        Ok(JmapMailboxSetOutput {
            created,
            new_state,
            not_created,
            ..
        }) => {
            assert_eq!(new_state, "s2");
            assert!(not_created.is_empty(), "expected no not_created");
            let mbox = created
                .get("new-mbox")
                .expect("created mailbox not in response");
            assert_eq!(
                mbox.id.as_deref(),
                Some("mbox-created"),
                "created mailbox id"
            );
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn mailbox_set_destroy_ok() {
    let body = br#"{
      "methodResponses": [
        ["Mailbox/set", {
          "newState": "s3",
          "destroyed": ["mbox1"]
        }, "c0"]
      ],
      "sessionState": "s3"
    }"#;

    let args = JmapMailboxSetArgs {
        destroy: Some(vec!["mbox1".to_owned()]),
        ..Default::default()
    };

    match run_mailbox_set(ok(body), args) {
        Ok(JmapMailboxSetOutput {
            destroyed,
            new_state,
            not_destroyed,
            ..
        }) => {
            assert_eq!(new_state, "s3");
            assert!(not_destroyed.is_empty(), "expected no not_destroyed");
            assert_eq!(destroyed, vec!["mbox1".to_owned()]);
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn email_query_ok() {
    let body = br#"{
      "methodResponses": [
        ["Email/query", {"queryState": "s1", "position": 0, "ids": ["email1", "email2"]}, "c0"],
        ["Email/get", {
          "state": "s1",
          "list": [
            {"id": "email1", "threadId": "thread1", "subject": "Hello"},
            {"id": "email2", "threadId": "thread2", "subject": "World"}
          ],
          "notFound": []
        }, "c1"]
      ],
      "sessionState": "s1"
    }"#;

    match run_email_query(ok(body)) {
        Ok(JmapEmailQueryOutput { emails, .. }) => {
            assert_eq!(emails.len(), 2, "expected 2 emails");
            assert_eq!(emails[0].id.as_deref(), Some("email1"));
            assert_eq!(emails[0].thread_id.as_deref(), Some("thread1"));
            assert_eq!(emails[0].subject.as_deref(), Some("Hello"));
            assert_eq!(emails[1].id.as_deref(), Some("email2"));
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn email_query_keeps_the_query_order() {
    let body = br#"{
      "methodResponses": [
        ["Email/query", {"queryState": "s1", "position": 0, "ids": ["e2", "e1"]}, "c0"],
        ["Email/get", {
          "state": "s1",
          "list": [{"id": "e1"}, {"id": "e2"}],
          "notFound": []
        }, "c1"]
      ],
      "sessionState": "s1"
    }"#;

    let Ok(out) = run_email_query(ok(body)) else {
        panic!("the query did not complete");
    };
    let ids: Vec<_> = out.emails.iter().map(|e| e.id.as_deref()).collect();
    assert_eq!(ids, [Some("e2"), Some("e1")]);
}

#[test]
fn email_query_keeps_what_its_get_did_not_find() {
    let body = br#"{
      "methodResponses": [
        ["Email/query", {"queryState": "s1", "position": 0, "ids": ["e1", "e2"]}, "c0"],
        ["Email/get", {"state": "s1", "list": [{"id": "e1"}], "notFound": ["e2"]}, "c1"]
      ],
      "sessionState": "s1"
    }"#;

    let Ok(out) = run_email_query(ok(body)) else {
        panic!("the query did not complete");
    };
    let ids: Vec<_> = out.emails.iter().map(|e| e.id.as_deref()).collect();
    assert_eq!(ids, [Some("e1")]);
    assert_eq!(out.not_found, ["e2"]);
}

#[test]
fn email_query_empty() {
    let body = br#"{
      "methodResponses": [
        ["Email/query", {"queryState": "s1", "position": 0, "ids": []}, "c0"],
        ["Email/get", {"state": "s1", "list": [], "notFound": []}, "c1"]
      ],
      "sessionState": "s1"
    }"#;

    match run_email_query(ok(body)) {
        Ok(JmapEmailQueryOutput { emails, .. }) => {
            assert!(emails.is_empty(), "expected no emails");
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn email_query_method_error() {
    let body = br#"{
      "methodResponses": [
        ["error", {"type": "invalidArguments", "description": "bad filter"}, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_email_query(ok(body)) {
        Err(err) => {
            assert!(
                chain_text(&err).contains("invalidArguments"),
                "expected invalidArguments error, got: {err}"
            );
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn email_query_anchor_not_found() {
    let body = br#"{
      "methodResponses": [
        ["error", {"type": "anchorNotFound"}, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_email_query(ok(body)) {
        Err(JmapEmailQueryError::QueryMethod(JmapMethodError::AnchorNotFound { .. })) => {}
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn email_query_unsupported_sort() {
    let body = br#"{
      "methodResponses": [
        ["error", {"type": "unsupportedSort", "description": "size"}, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_email_query(ok(body)) {
        Err(JmapEmailQueryError::QueryMethod(err @ JmapMethodError::UnsupportedSort { .. })) => {
            assert_eq!(err.to_string(), "JMAP unsupportedSort: size")
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn email_query_default_args() {
    let args = email_query_args(JmapEmailQueryOptions::default());

    assert_eq!(args["calculateTotal"], true);
    assert!(args.get("anchor").is_none());
    assert!(args.get("anchorOffset").is_none());
    assert!(args.get("collapseThreads").is_none());
}

#[test]
fn email_query_window_args() {
    let args = email_query_args(JmapEmailQueryOptions {
        sort: Some(vec![JmapEmailComparator::sent_at_desc()]),
        anchor: Some("email1".into()),
        anchor_offset: Some(-5),
        limit: Some(20),
        calculate_total: false,
        collapse_threads: true,
        ..Default::default()
    });

    assert_eq!(args["sort"][0]["property"], "sentAt");
    assert_eq!(args["sort"][0]["isAscending"], false);
    assert_eq!(args["anchor"], "email1");
    assert_eq!(args["anchorOffset"], -5);
    assert_eq!(args["limit"], 20);
    assert_eq!(args["calculateTotal"], false);
    assert_eq!(args["collapseThreads"], true);
}

/// Returns the `Email/query` arguments of the request the coroutine
/// writes.
fn email_query_args(opts: JmapEmailQueryOptions) -> Value {
    let session = make_session();
    let token = make_token();
    let request: Value = body(&request(jmap_email_query(IO, &session, &token, opts)));

    assert_eq!(request["methodCalls"][0][0], "Email/query");
    request["methodCalls"][0][1].clone()
}

#[test]
fn email_get_ok() {
    let body = br#"{
      "methodResponses": [
        ["Email/get", {
          "state": "s1",
          "list": [{"id": "email1", "subject": "Integration test", "threadId": "thread1"}],
          "notFound": []
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_email_get(ok(body), vec!["email1".to_owned()]) {
        Ok(JmapEmailGetOutput {
            emails,
            not_found,
            new_state,
            ..
        }) => {
            assert!(not_found.is_empty(), "expected no not_found");
            assert_eq!(new_state, "s1");
            assert_eq!(emails.len(), 1);
            assert_eq!(emails[0].id.as_deref(), Some("email1"));
            assert_eq!(emails[0].subject.as_deref(), Some("Integration test"));
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn email_get_not_found() {
    let body = br#"{
      "methodResponses": [
        ["Email/get", {
          "state": "s1",
          "list": [],
          "notFound": ["email-missing"]
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_email_get(ok(body), vec!["email-missing".to_owned()]) {
        Ok(JmapEmailGetOutput {
            emails, not_found, ..
        }) => {
            assert!(emails.is_empty(), "expected no emails in list");
            assert_eq!(not_found, vec!["email-missing"]);
        }
        other => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn email_get_keeps_an_email_that_does_not_deserialize() {
    let body = br#"{
      "methodResponses": [
        ["Email/get", {
          "state": "s1",
          "list": [{"id": "e1", "subject": "Hi"}, {"id": "e2", "receivedAt": 42}],
          "notFound": []
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let ids = vec!["e1".to_owned(), "e2".to_owned()];
    let Ok(out) = run_email_get(ok(body), ids) else {
        panic!("the get did not complete");
    };
    let ids: Vec<_> = out.emails.iter().map(|e| e.id.as_deref()).collect();
    assert_eq!(ids, [Some("e1")]);
    assert_eq!(out.unparsed.len(), 1);
    assert_eq!(out.unparsed[0].id.as_deref(), Some("e2"));
    assert!(out.unparsed[0].error.contains("invalid type"));
}

#[test]
fn email_get_list_that_is_no_array_fails() {
    let body = br#"{
      "methodResponses": [["Email/get", {"state": "s1", "list": "nope"}, "c0"]],
      "sessionState": "s1"
    }"#;

    assert!(matches!(
        run_email_get(ok(body), Vec::new()),
        Err(JmapEmailGetError::Get(JmapGetError::ParseResponse(_)))
    ));
}

#[test]
fn the_standard_set_errors_are_typed() {
    for name in ["forbidden", "overQuota", "tooLarge", "rateLimit"] {
        let error = json!({"type": name, "description": "d"});
        let expected = format!("JMAP {name}: d");

        let set: JmapEmailSetItemError = from_value(error.clone()).unwrap();
        assert!(
            !matches!(set, JmapEmailSetItemError::Other { .. }),
            "{name}"
        );
        assert_eq!(set.to_string(), expected);

        let copy: JmapEmailCopyItemError = from_value(error.clone()).unwrap();
        assert!(
            !matches!(copy, JmapEmailCopyItemError::Other { .. }),
            "{name}"
        );
        assert_eq!(copy.to_string(), expected);

        let import: JmapEmailImportItemError = from_value(error.clone()).unwrap();
        assert!(
            !matches!(import, JmapEmailImportItemError::Other { .. }),
            "{name}"
        );
        assert_eq!(import.to_string(), expected);

        let mailbox: JmapMailboxSetItemError = from_value(error).unwrap();
        assert!(
            !matches!(mailbox, JmapMailboxSetItemError::Other { .. }),
            "{name}"
        );
        assert_eq!(mailbox.to_string(), expected);
    }
}

#[test]
fn email_set_reads_a_refused_keyword_update() {
    let body = br#"{
      "methodResponses": [
        ["Email/set", {
          "accountId": "acc1",
          "newState": "s2",
          "notUpdated": {"e1": {"type": "forbidden", "description": "read-only mailbox"}}
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let mut args = JmapEmailSetArgs::default();
    args.set_keyword("e1", "$seen");
    let (session, token) = (make_session(), make_token());
    let coroutine = jmap_email_set(IO, &session, &token, args);
    let out = run(coroutine, ok(body)).expect("refusal read");

    let refused = &out.not_updated["e1"];
    assert!(matches!(
        refused,
        JmapEmailSetItemError::Forbidden { description: Some(d) } if d == "read-only mailbox"
    ));
    assert_eq!(refused.to_string(), "JMAP forbidden: read-only mailbox");
}

/// The coroutine fails before sending anything: no request is asked.
#[test]
fn constructor_without_a_primary_account_fails() {
    let mut session = make_session();
    let token = make_token();
    let opts = JmapEmailGetOptions::default;

    session.primary_accounts.clear();
    assert!(matches!(
        script(jmap_email_get(IO, &session, &token, Vec::new(), opts()), vec![]).output,
        Err(JmapEmailGetError::Account(JmapSessionAccountError(capability)))
            if capability == "urn:ietf:params:jmap:mail"
    ));
    assert!(matches!(
        script(jmap_vacation_response_get(IO, &session, &token), vec![]).output,
        Err(JmapVacationResponseGetError::Account(_))
    ));

    let mail = "urn:ietf:params:jmap:mail".to_owned();
    session.primary_accounts.insert(mail, String::new());
    assert!(matches!(
        script(
            jmap_email_get(IO, &session, &token, Vec::new(), opts()),
            vec![]
        )
        .output,
        Err(JmapEmailGetError::Account(_))
    ));
}

/// The coroutine sends its request, addressed to the mail account.
#[test]
fn vacation_response_get_falls_back_to_the_mail_account() {
    let (session, token) = (make_session(), make_token());
    let request = request(jmap_vacation_response_get(IO, &session, &token));
    assert_eq!(body(&request)["methodCalls"][0][1]["accountId"], "acc1");
}

fn submission_create() -> BTreeMap<String, JmapEmailSubmissionCreate> {
    let create = JmapEmailSubmissionCreate {
        identity_id: "i1".to_owned(),
        email_id: "e1".to_owned(),
        envelope: None,
    };

    BTreeMap::from([("c1".to_owned(), create)])
}

#[test]
fn email_submission_set_refusal_without_new_state() {
    let body = br#"{
      "methodResponses": [
        ["EmailSubmission/set", {
          "accountId": "acc1",
          "notCreated": {"c1": {"type": "noRecipients"}}
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let (session, token) = (make_session(), make_token());
    let coroutine = jmap_email_submission_set(IO, &session, &token, submission_create());
    let out = run(coroutine, ok(body)).expect("refusal read");

    assert_eq!(out.new_state, "");
    assert!(matches!(
        out.not_created["c1"],
        JmapEmailSubmissionSetItemError::NoRecipients { .. }
    ));
}

#[test]
fn email_submission_set_reads_the_implicit_email_set() {
    let body = br#"{
      "methodResponses": [
        ["EmailSubmission/set", {
          "accountId": "acc1",
          "newState": "s2",
          "created": {"c1": {"id": "S1"}}
        }, "c0"],
        ["Email/set", {
          "accountId": "acc1",
          "newState": "e2",
          "notUpdated": {"e1": {"type": "notFound"}}
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let patch = JmapEmailPatch::default().add_to_mailbox("sent");
    let args = JmapEmailSubmissionSetArgs {
        create: submission_create(),
        on_success_update_email: Some(BTreeMap::from([("#c1".to_owned(), patch)])),
        on_success_destroy_email: None,
    };
    let (session, token) = (make_session(), make_token());
    let coroutine = jmap_email_submission_set(IO, &session, &token, args);
    let out = run(coroutine, ok(body)).expect("submission read");

    assert!(out.created.contains_key("c1"));

    let email_set = out.email_set.expect("implicit response").expect("no error");
    assert_eq!(email_set.new_state, "e2");
    assert!(matches!(
        email_set.not_updated["e1"],
        JmapEmailSetItemError::NotFound { .. }
    ));
}

#[test]
fn email_submission_set_keeps_a_failed_implicit_email_set() {
    let body = br#"{
      "methodResponses": [
        ["EmailSubmission/set", {
          "accountId": "acc1",
          "newState": "s2",
          "created": {"c1": {"id": "S1"}}
        }, "c0"],
        ["error", {"type": "serverFail", "description": "down"}, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let args = JmapEmailSubmissionSetArgs {
        create: submission_create(),
        on_success_update_email: None,
        on_success_destroy_email: Some(vec!["#c1".to_owned()]),
    };
    let (session, token) = (make_session(), make_token());
    let coroutine = jmap_email_submission_set(IO, &session, &token, args);
    let out = run(coroutine, ok(body)).expect("submission read");

    assert!(out.created.contains_key("c1"));
    assert!(matches!(
        out.email_set,
        Some(Err(JmapMethodError::ServerFail { .. }))
    ));
}

#[test]
fn email_submission_cancel_refusal_with_null_new_state() {
    let body = br#"{
      "methodResponses": [
        ["EmailSubmission/set", {
          "accountId": "acc1",
          "newState": null,
          "notUpdated": {"S1": {"type": "cannotUnsend"}}
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let ids = vec!["S1".to_owned()];
    let (session, token) = (make_session(), make_token());
    let coroutine = jmap_email_submission_cancel(IO, &session, &token, ids);
    let out = run(coroutine, ok(body)).expect("refusal read");

    assert_eq!(out.new_state, "");
    assert!(matches!(
        out.not_updated["S1"],
        JmapEmailSubmissionSetItemError::CannotUnsendMessage { .. }
    ));
}

#[test]
fn email_import_refusal_without_new_state() {
    let body = br#"{
      "methodResponses": [
        ["Email/import", {
          "accountId": "acc1",
          "notCreated": {"m0": {"type": "invalidEmail"}}
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let import = JmapEmailImportArgs {
        blob_id: "b1".to_owned(),
        mailbox_ids: BTreeMap::from([("drafts".to_owned(), true)]),
        keywords: None,
        received_at: None,
    };
    let emails = BTreeMap::from([("m0".to_owned(), import)]);
    let (session, token) = (make_session(), make_token());
    let coroutine = jmap_email_import(IO, &session, &token, emails);
    let out = run(coroutine, ok(body)).expect("refusal read");

    assert_eq!(out.new_state, "");
    assert!(out.not_created.contains_key("m0"));
}

#[test]
fn email_copy_refusal_without_new_state() {
    let body = br#"{
      "methodResponses": [
        ["Email/copy", {
          "fromAccountId": "acc0",
          "accountId": "acc1",
          "notCreated": {"m0": {"type": "notFound"}}
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let copy = JmapEmailCopyArgs {
        id: "e1".to_owned(),
        mailbox_ids: BTreeMap::from([("inbox".to_owned(), true)]),
        keywords: None,
        received_at: None,
    };
    let emails = BTreeMap::from([("m0".to_owned(), copy)]);
    let (session, token) = (make_session(), make_token());
    let coroutine = jmap_email_copy(IO, &session, &token, "acc0", emails);
    let out = run(coroutine, ok(body)).expect("refusal read");

    assert_eq!(out.new_state, "");
    assert!(matches!(
        out.not_created["m0"],
        JmapEmailCopyItemError::NotFound { .. }
    ));
}

#[test]
fn email_parse_reads_a_null_parsed() {
    let body = br#"{
      "methodResponses": [
        ["Email/parse", {
          "accountId": "acc1",
          "parsed": null,
          "notParsable": ["b1"],
          "notFound": ["b2"]
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let blob_ids = vec!["b1".to_owned(), "b2".to_owned()];
    let opts = JmapEmailParseOptions::default();
    let (session, token) = (make_session(), make_token());
    let coroutine = jmap_email_parse(IO, &session, &token, blob_ids, opts);
    let out = run(coroutine, ok(body)).expect("lists read");

    assert!(out.parsed.is_empty());
    assert_eq!(out.not_parsable, vec!["b1"]);
    assert_eq!(out.not_found, vec!["b2"]);
}

#[test]
fn mailbox_update_clears_a_nullable_property() {
    let patch = JmapMailboxUpdate {
        parent_id: Some(None),
        role: Some(None),
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_value(patch).unwrap(),
        serde_json::json!({ "parentId": null, "role": null })
    );

    let patch = JmapMailboxUpdate {
        parent_id: Some(Some("m1".to_owned())),
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_value(patch).unwrap(),
        serde_json::json!({ "parentId": "m1" })
    );
}

#[test]
fn identity_update_clears_a_nullable_property() {
    let patch = JmapIdentityUpdate {
        reply_to: Some(None),
        bcc: Some(None),
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_value(patch).unwrap(),
        serde_json::json!({ "replyTo": null, "bcc": null })
    );
}

/// The messages of `err` and its sources, joined as an application prints
/// the whole cause.
fn chain_text(err: &(dyn Error + 'static)) -> String {
    let mut text = err.to_string();
    let mut cur = err.source();

    while let Some(err) = cur {
        text.push_str(": ");
        text.push_str(&err.to_string());
        cur = err.source();
    }

    text
}

/// Whether `err` or one of its sources is `JmapSendError::HttpStatus` of
/// `status`.
fn chain_has_status(err: &(dyn Error + 'static), status: u16) -> bool {
    let mut cur = Some(err);

    while let Some(err) = cur {
        if let Some(JmapSendError::HttpStatus(found)) = err.downcast_ref() {
            return *found == status;
        }

        cur = err.source();
    }

    false
}

/// A lost connection, a method refusal and an HTTP refusal each read as
/// their own variant.
#[test]
fn email_get_tells_lost_connection_from_refusal() {
    let eof = HttpOutput::Send(Err(HttpSendError::Send(Http11SendError::Eof)));
    let err = run_email_get(eof, vec![]).unwrap_err();
    assert!(
        matches!(
            err,
            JmapEmailGetError::Get(JmapGetError::Send(JmapSendError::Send(_)))
        ),
        "{err:?}"
    );

    let body = br#"{"methodResponses":[["error",{"type":"forbidden"},"c0"]],"sessionState":"s"}"#;
    let err = run_email_get(ok(body), vec![]).unwrap_err();
    assert!(
        matches!(err, JmapEmailGetError::Get(JmapGetError::Method(_))),
        "{err:?}"
    );

    let err = run_email_get(send(429, b""), vec![]).unwrap_err();
    assert!(chain_has_status(&err, 429), "{err:?}");
}

#[test]
fn mailbox_set_tells_lost_connection_from_refusal() {
    let eof = HttpOutput::Send(Err(HttpSendError::Send(Http11SendError::Eof)));
    let err = run_mailbox_set(eof, Default::default()).unwrap_err();
    assert!(
        matches!(
            err,
            JmapMailboxSetError::Set(JmapSetError::Send(JmapSendError::Send(_)))
        ),
        "{err:?}"
    );

    let err = run_mailbox_set(send(403, b""), Default::default()).unwrap_err();
    assert!(chain_has_status(&err, 403), "{err:?}");
}

mod mail_capability {
    use io_jmap::rfc8620::session::JmapSession;
    use serde_json::{Value, json};

    fn session(account_capabilities: Value) -> JmapSession {
        serde_json::from_value(json!({
            "username": "",
            "accounts": {
                "a1": {
                    "name": "",
                    "isPersonal": true,
                    "isReadOnly": false,
                    "accountCapabilities": account_capabilities,
                },
            },
            "primaryAccounts": {"urn:ietf:params:jmap:mail": "a1"},
            "capabilities": {"urn:ietf:params:jmap:mail": {}},
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "",
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": "s1",
        }))
        .unwrap()
    }

    #[test]
    fn mail_limits_read_from_the_account_capability() {
        let session = session(json!({
            "urn:ietf:params:jmap:mail": {
                "maxMailboxesPerEmail": null,
                "maxMailboxDepth": 10,
                "maxSizeMailboxName": 490,
                "maxSizeAttachmentsPerEmail": 50000000,
                "emailQuerySortOptions": ["receivedAt", "sentAt"],
                "mayCreateTopLevelMailbox": true,
            },
        }));

        let mail = session.mail_capability("a1");

        assert_eq!(mail.max_mailboxes_per_email, None);
        assert_eq!(mail.max_mailbox_depth, Some(10));
        assert_eq!(mail.max_size_mailbox_name, Some(490));
        assert_eq!(mail.max_size_attachments_per_email, Some(50_000_000));
        assert_eq!(mail.email_query_sort_options, ["receivedAt", "sentAt"]);
        assert_eq!(mail.may_create_top_level_mailbox, Some(true));
    }

    #[test]
    fn no_mail_capability_reads_as_unknown() {
        let session = session(json!({}));

        let mail = session.mail_capability("a1");
        assert_eq!(mail.max_mailbox_depth, None);
        assert!(mail.email_query_sort_options.is_empty());
        assert_eq!(mail.may_create_top_level_mailbox, None);

        let unknown = session.mail_capability("a2");
        assert_eq!(unknown.max_size_mailbox_name, None);
    }
}

mod email_set {
    use alloc::{collections::BTreeMap, string::ToString, vec};

    use io_jmap::rfc8621::email::{
        JmapEmail, JmapEmailAddress, JmapEmailBodyPart,
        set::{JmapEmailPatch, JmapEmailSetArgs},
    };
    use serde_json::json;

    #[test]
    fn create_omits_unset_properties() {
        let email = JmapEmail {
            mailbox_ids: Some(BTreeMap::from([("drafts".to_string(), true)])),
            subject: Some("Hi".to_string()),
            from: Some(vec![JmapEmailAddress {
                name: None,
                email: "a@example.org".to_string(),
            }]),
            text_body: Some(vec![JmapEmailBodyPart {
                part_id: Some("1".to_string()),
                r#type: Some("text/plain".to_string()),
                ..Default::default()
            }]),
            ..Default::default()
        };
        let mut args = JmapEmailSetArgs::default();
        args.create("k1", email);

        assert_eq!(
            serde_json::to_value(args).unwrap(),
            json!({
                "create": {"k1": {
                    "mailboxIds": {"drafts": true},
                    "subject": "Hi",
                    "from": [{"email": "a@example.org"}],
                    "textBody": [{"partId": "1", "type": "text/plain"}],
                }},
            })
        );
    }

    #[test]
    fn patch_paths_escape_keywords_and_mailbox_ids() {
        let patch = JmapEmailPatch::default()
            .set_keyword("todo/later")
            .unset_keyword("a~b")
            .add_to_mailbox("m/1")
            .remove_from_mailbox("m~2");

        assert_eq!(
            serde_json::to_value(patch).unwrap(),
            json!({
                "keywords/todo~1later": true,
                "keywords/a~0b": null,
                "mailboxIds/m~11": true,
                "mailboxIds/m~02": null,
            })
        );
    }
}

mod email_import {
    use alloc::{collections::BTreeMap, string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::Http;
    use io_jmap::{rfc8620::session::JmapSession, rfc8621::email::import::*};
    use secrecy::SecretString;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    /// Runs one `Email/import` of `m0` against the response `body`.
    fn import(body: &[u8]) -> JmapEmailImportOutput {
        let session: JmapSession = serde_json::from_value(serde_json::json!({
            "username": "",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "a1" },
            "capabilities": {},
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "",
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": "",
        }))
        .unwrap();
        let import = JmapEmailImportArgs {
            blob_id: "b1".to_string(),
            mailbox_ids: BTreeMap::from([("drafts".to_string(), true)]),
            keywords: None,
            received_at: None,
        };
        let emails = BTreeMap::from([("m0".to_string(), import)]);
        let auth = SecretString::from("Bearer t");
        let coroutine = jmap_email_import(IO, &session, &auth, emails);

        script(coroutine, vec![ok(body)])
            .output
            .expect("the import did not complete")
    }

    /// Fastmail answers `notCreated: null` when every import landed, which
    /// RFC 8620 §5.3 allows of a create map.
    #[test]
    fn a_null_map_reads_as_empty() {
        let out = import(
            br#"{
                "methodResponses": [["Email/import", {
                    "accountId": "a1", "oldState": "e1", "newState": "e2",
                    "created": {"m0": {"id": "E1", "blobId": "b1"}}, "notCreated": null
                }, "c0"]],
                "sessionState": "s1"
            }"#,
        );

        assert!(out.not_created.is_empty());
        assert_eq!(out.created["m0"].id.as_deref(), Some("E1"));
    }

    /// Fastmail refuses an import of a message the account holds with
    /// `alreadyExists`, naming the existing email (RFC 8621 §4.8).
    #[test]
    fn a_duplicate_names_the_existing_email() {
        let out = import(
            br#"{
                "methodResponses": [["Email/import", {
                    "accountId": "a1", "oldState": "e1", "newState": "e1",
                    "created": null,
                    "notCreated": {"m0": {"type": "alreadyExists", "existingId": "E1"}}
                }, "c0"]],
                "sessionState": "s1"
            }"#,
        );

        assert!(matches!(
            &out.not_created["m0"],
            JmapEmailImportItemError::AlreadyExists { existing_id, .. } if existing_id == "E1"
        ));
        assert_eq!(
            out.not_created["m0"].to_string(),
            "JMAP alreadyExists (existing id E1)"
        );
    }

    #[test]
    fn an_unmodelled_error_keeps_its_type_and_description() {
        let out = import(
            br#"{
                "methodResponses": [["Email/import", {
                    "accountId": "a1", "oldState": "e1", "newState": "e1",
                    "notCreated": {"m0": {"type": "blobNotFound", "description": "gone"}}
                }, "c0"]],
                "sessionState": "s1"
            }"#,
        );

        assert!(matches!(
            &out.not_created["m0"],
            JmapEmailImportItemError::Other { type_name, description }
                if type_name == "blobNotFound" && description.as_deref() == Some("gone")
        ));
        assert_eq!(out.not_created["m0"].to_string(), "JMAP blobNotFound: gone");
    }
}

mod email_submission {
    use alloc::string::ToString;

    use io_jmap::rfc8621::email_submission::JmapEmailSubmissionSetItemError;
    use serde_json::{from_value, json};

    #[test]
    fn a_refusal_reads_as_its_type_and_description() {
        let refused: JmapEmailSubmissionSetItemError = from_value(json!({
            "type": "forbiddenFrom",
            "description": "Not your address",
        }))
        .unwrap();

        assert_eq!(refused.to_string(), "JMAP forbiddenFrom: Not your address");
    }

    #[test]
    fn too_large_keeps_the_size_the_server_sends() {
        let refused: JmapEmailSubmissionSetItemError =
            from_value(json!({ "type": "tooLarge", "maxSize": 1000 })).unwrap();

        assert!(matches!(
            refused,
            JmapEmailSubmissionSetItemError::TooLarge {
                max_size: Some(1000),
                ..
            }
        ));
        assert_eq!(refused.to_string(), "JMAP tooLarge (at most 1000 octets)");
    }

    #[test]
    fn invalid_recipients_keeps_the_addresses_the_server_lists() {
        let refused: JmapEmailSubmissionSetItemError = from_value(json!({
            "type": "invalidRecipients",
            "invalidRecipients": ["a@x", "b@y"],
        }))
        .unwrap();

        assert!(matches!(
            &refused,
            JmapEmailSubmissionSetItemError::InvalidRecipients {
                invalid_recipients,
                ..
            } if invalid_recipients == &["a@x", "b@y"]
        ));
        assert_eq!(refused.to_string(), "JMAP invalidRecipients [a@x, b@y]");
    }

    #[test]
    fn invalid_recipients_without_a_list_reads_empty() {
        let refused: JmapEmailSubmissionSetItemError =
            from_value(json!({ "type": "invalidRecipients", "description": "d" })).unwrap();

        assert!(matches!(
            &refused,
            JmapEmailSubmissionSetItemError::InvalidRecipients {
                invalid_recipients,
                ..
            } if invalid_recipients.is_empty()
        ));
        assert_eq!(refused.to_string(), "JMAP invalidRecipients: d");
    }

    #[test]
    fn too_many_recipients_keeps_the_limit_the_server_sends() {
        let refused: JmapEmailSubmissionSetItemError =
            from_value(json!({ "type": "tooManyRecipients", "maxRecipients": 50 })).unwrap();

        assert!(matches!(
            refused,
            JmapEmailSubmissionSetItemError::TooManyRecipients {
                max_recipients: Some(50),
                ..
            }
        ));
        assert_eq!(
            refused.to_string(),
            "JMAP tooManyRecipients (at most 50 recipients)"
        );

        let refused: JmapEmailSubmissionSetItemError =
            from_value(json!({ "type": "tooManyRecipients" })).unwrap();

        assert!(matches!(
            refused,
            JmapEmailSubmissionSetItemError::TooManyRecipients {
                max_recipients: None,
                ..
            }
        ));
    }

    #[test]
    fn the_rfc_spelling_of_cannot_unsend_is_read() {
        let refused: JmapEmailSubmissionSetItemError =
            from_value(json!({ "type": "cannotUnsend" })).unwrap();

        assert!(matches!(
            refused,
            JmapEmailSubmissionSetItemError::CannotUnsendMessage { .. }
        ));
    }
}

mod identity_set {
    use alloc::{collections::BTreeMap, string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::{Http, HttpOutput};
    use io_jmap::{rfc8620::session::JmapSession, rfc8621::identity::set::*};
    use secrecy::SecretString;
    use serde_json::{from_value, json};

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    fn make_session() -> JmapSession {
        serde_json::from_value(json!({
            "username": "", "accounts": {},
            "primaryAccounts": {"urn:ietf:params:jmap:mail": "a1"},
            "capabilities": {}, "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "", "uploadUrl": "", "eventSourceUrl": "", "state": ""
        }))
        .unwrap()
    }

    async fn set() -> Result<JmapIdentitySetOutput, JmapIdentitySetError> {
        let create = JmapIdentityCreate {
            name: "Alice".into(),
            email: "alice@example.org".into(),
            ..Default::default()
        };
        let args = JmapIdentitySetArgs {
            create: BTreeMap::from([("c1".into(), create)]),
            ..Default::default()
        };

        let session = make_session();
        let auth = SecretString::from("Bearer test");
        jmap_identity_set(IO, &session, &auth, args).await
    }

    fn run(reply: HttpOutput<'static>) -> Result<JmapIdentitySetOutput, JmapIdentitySetError> {
        script(set(), vec![reply]).output
    }

    /// What Fastmail answers a create (RFC 8620 §5.3): the id and what it
    /// set, `mayDelete`, the rest being the client's.
    #[test]
    fn a_created_identity_reads_from_its_create_and_the_answer() {
        let body = br#"{"methodResponses":[["Identity/set",{"accountId":"a1","newState":"s2","created":{"c1":{"id":"I1","mayDelete":true}},"updated":{"I0":null}},"c0"]],"sessionState":"s2"}"#;

        let out = run(ok(body)).unwrap();
        let identity = &out.created["c1"];
        assert_eq!(identity.id, "I1");
        assert_eq!(identity.name, "Alice");
        assert_eq!(identity.email, "alice@example.org");
        assert!(identity.may_delete);
        assert!(out.updated.contains_key("I0"));
    }

    #[test]
    fn a_refusal_reads_as_its_type_and_description() {
        let refused: JmapIdentitySetItemError =
            from_value(json!({ "type": "singleton", "description": "d" })).unwrap();

        assert!(matches!(
            refused,
            JmapIdentitySetItemError::Singleton { .. }
        ));
        assert_eq!(refused.to_string(), "JMAP singleton: d");
    }

    #[test]
    fn an_unmodelled_error_keeps_its_type_and_description() {
        let refused: JmapIdentitySetItemError =
            from_value(json!({ "type": "forbiddenFrom", "description": "d" })).unwrap();

        assert!(matches!(
            &refused,
            JmapIdentitySetItemError::Other { type_name, .. } if type_name == "forbiddenFrom"
        ));
        assert_eq!(refused.to_string(), "JMAP forbiddenFrom: d");
    }
}

mod vacation_response_set {
    use alloc::{string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::Http;
    use io_jmap::{rfc8620::session::JmapSession, rfc8621::vacation_response::set::*};
    use secrecy::SecretString;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    /// A field left `None` stays out of the patch, `Some(None)` clears it.
    #[test]
    fn a_cleared_field_is_sent_as_null() {
        let patch = JmapVacationResponseUpdate {
            subject: Some(None),
            text_body: Some(Some("away".into())),
            ..Default::default()
        };

        assert_eq!(
            serde_json::to_value(&patch).unwrap(),
            serde_json::json!({ "subject": null, "textBody": "away" })
        );
    }

    /// Fastmail answers `newState: null` to an update it applied, echoing
    /// the properties it was sent as a partial object.
    #[test]
    fn a_null_new_state_reads_as_empty() {
        let out = set(br#"{
            "methodResponses": [["VacationResponse/set", {
                "accountId": "a1", "oldState": null, "newState": null,
                "updated": {"singleton": {"fromDate": null}}
            }, "c0"]],
            "sessionState": "s1"
        }"#)
        .expect("the update did not complete");

        assert!(out.new_state.is_empty());
        assert!(out.updated.is_none());
    }

    #[test]
    fn a_refused_update_returns_an_error() {
        let err = set(br#"{
            "methodResponses": [["VacationResponse/set", {
                "accountId": "a1", "oldState": "v1", "newState": "v1",
                "updated": null,
                "notUpdated": {"singleton": {
                    "type": "invalidProperties", "properties": ["toDate"]
                }}
            }, "c0"]],
            "sessionState": "s1"
        }"#)
        .expect_err("the refusal read as a success");

        assert!(matches!(
            &err,
            JmapVacationResponseSetError::NotUpdated(
                JmapVacationResponseSetItemError::InvalidProperties { properties, .. }
            ) if properties == &["toDate"]
        ));
        assert_eq!(
            err.to_string(),
            "JMAP VacationResponse/set failed: JMAP invalidProperties [toDate]"
        );
    }

    /// Runs one `VacationResponse/set` against the response `body`.
    fn set(body: &[u8]) -> Result<JmapVacationResponseSetOutput, JmapVacationResponseSetError> {
        script(update(), vec![ok(body)]).output
    }

    async fn update() -> Result<JmapVacationResponseSetOutput, JmapVacationResponseSetError> {
        let session: JmapSession = serde_json::from_value(serde_json::json!({
            "username": "",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "a1" },
            "capabilities": {},
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "",
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": "",
        }))
        .unwrap();
        let patch = JmapVacationResponseUpdate {
            is_enabled: Some(false),
            ..Default::default()
        };
        let auth = SecretString::from("Bearer t");
        jmap_vacation_response_set(IO, &session, &auth, patch).await
    }
}
