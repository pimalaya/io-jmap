//! # Calendars tests
//!
//! JMAP for Calendars (draft-ietf-jmap-calendars) through the public API: the
//! coroutines on a scripted host answering with canned HTTP responses, no
//! network, each helper giving the request sent beside the output.

extern crate alloc;

mod scripted;

use io_free::io::Io;
use io_http::coroutine::Http;
use io_jmap::{
    calendars::{
        calendar::{
            JmapCalendarAvailability,
            changes::{
                JmapCalendarChangesError, JmapCalendarChangesOptions, jmap_calendar_changes,
            },
            get::{
                JmapCalendarGetError, JmapCalendarGetOptions, JmapCalendarGetOutput,
                JmapCalendarProperty, jmap_calendar_get,
            },
        },
        calendar_event::{
            JmapCalendarEvent,
            changes::{
                JmapCalendarEventChangesError, JmapCalendarEventChangesOptions,
                jmap_calendar_event_changes,
            },
            get::{
                JmapCalendarEventGetError, JmapCalendarEventGetOptions, JmapCalendarEventGetOutput,
                jmap_calendar_event_get,
            },
            query::{
                JmapCalendarEventFilter, JmapCalendarEventQueryError,
                JmapCalendarEventQueryOptions, JmapCalendarEventQueryOutput,
                JmapCalendarEventSortComparator, JmapCalendarEventSortProperty,
                jmap_calendar_event_query,
            },
            set::{
                JmapCalendarEventPatch, JmapCalendarEventSetArgs, JmapCalendarEventSetError,
                JmapCalendarEventSetItemError, JmapCalendarEventSetOutput, jmap_calendar_event_set,
            },
        },
    },
    rfc8620::{
        changes::JmapChangesOutput, error::JmapMethodError, get::JmapGetError,
        session::JmapSession, set::JmapSetError,
    },
};
use secrecy::SecretString;

use crate::scripted::{body, ok, script};

/// A minimal session object with a single calendar account `acc1`.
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
    "urn:ietf:params:jmap:calendars": "acc1"
  },
  "capabilities": {
    "urn:ietf:params:jmap:core": {},
    "urn:ietf:params:jmap:calendars": {}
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

type Outcome<T, E> = (String, Result<T, E>);

fn run_calendar_get(
    http_response_body: &[u8],
    opts: JmapCalendarGetOptions,
) -> Outcome<JmapCalendarGetOutput, JmapCalendarGetError> {
    let session = make_session();
    let token = make_token();
    let coroutine = jmap_calendar_get(IO, &session, &token, opts);
    let run = script(coroutine, vec![ok(http_response_body)]);
    (run.wire(), run.output)
}

fn run_calendar_changes(
    http_response_body: &[u8],
) -> Outcome<JmapChangesOutput, JmapCalendarChangesError> {
    let session = make_session();
    let token = make_token();
    let opts = JmapCalendarChangesOptions { max_changes: None };
    let coroutine = jmap_calendar_changes(IO, &session, &token, "s1", opts);
    let run = script(coroutine, vec![ok(http_response_body)]);
    (run.wire(), run.output)
}

fn run_calendar_event_get(
    http_response_body: &[u8],
    opts: JmapCalendarEventGetOptions,
) -> Outcome<JmapCalendarEventGetOutput, JmapCalendarEventGetError> {
    let session = make_session();
    let token = make_token();
    let coroutine = jmap_calendar_event_get(IO, &session, &token, opts);
    let run = script(coroutine, vec![ok(http_response_body)]);
    (run.wire(), run.output)
}

fn run_calendar_event_query(
    http_response_body: &[u8],
    opts: JmapCalendarEventQueryOptions,
) -> Outcome<JmapCalendarEventQueryOutput, JmapCalendarEventQueryError> {
    let session = make_session();
    let token = make_token();
    let coroutine = jmap_calendar_event_query(IO, &session, &token, opts);
    let run = script(coroutine, vec![ok(http_response_body)]);
    (run.wire(), run.output)
}

fn run_calendar_event_changes(
    http_response_body: &[u8],
) -> Outcome<JmapChangesOutput, JmapCalendarEventChangesError> {
    let session = make_session();
    let token = make_token();
    let opts = JmapCalendarEventChangesOptions {
        max_changes: Some(42),
    };
    let coroutine = jmap_calendar_event_changes(IO, &session, &token, "s1", opts);
    let run = script(coroutine, vec![ok(http_response_body)]);
    (run.wire(), run.output)
}

#[test]
fn calendar_get_ok() {
    let body = br##"{
      "methodResponses": [
        ["Calendar/get", {
          "state": "s2",
          "list": [
            {
              "id": "cal1",
              "name": "Personal",
              "description": "day to day",
              "color": "#aabbcc",
              "sortOrder": 3,
              "isDefault": true,
              "isSubscribed": true,
              "isVisible": false,
              "includeInAvailability": "attending",
              "timeZone": "Europe/Paris",
              "defaultAlertsWithTime": {
                "a1": {"@type": "Alert", "trigger": {"@type": "OffsetTrigger"}}
              },
              "myRights": {
                "mayReadFreeBusy": true,
                "mayReadItems": true,
                "mayWriteOwn": true,
                "mayRSVP": true
              }
            },
            {"id": "cal2", "name": "Work"}
          ],
          "notFound": ["cal3"]
        }, "c0"]
      ],
      "sessionState": "s2"
    }"##;

    let opts = JmapCalendarGetOptions {
        ids: Some(vec!["cal1".into(), "cal2".into(), "cal3".into()]),
        properties: Some(vec![
            JmapCalendarProperty::Name,
            JmapCalendarProperty::IncludeInAvailability,
            JmapCalendarProperty::MyRights,
        ]),
    };

    match run_calendar_get(body, opts) {
        (request, Ok(out)) => {
            assert!(
                request.contains(r#""properties":["name","includeInAvailability","myRights"]"#),
                "properties should serialize as their camelCase wire names: {request}"
            );
            assert!(
                request.contains(
                    r#""using":["urn:ietf:params:jmap:core","urn:ietf:params:jmap:calendars""#
                ),
                "the calendars capability should be requested: {request}"
            );

            assert_eq!(out.calendars.len(), 2);
            assert_eq!(out.not_found, vec!["cal3".to_string()]);
            assert_eq!(out.new_state, "s2");

            let cal = &out.calendars[0];
            assert_eq!(cal.name.as_deref(), Some("Personal"));
            assert_eq!(cal.color.as_deref(), Some("#aabbcc"));
            assert_eq!(cal.sort_order, 3);
            assert!(cal.is_default);
            assert_eq!(cal.is_visible, Some(false));
            assert_eq!(
                cal.include_in_availability,
                JmapCalendarAvailability::Attending
            );
            assert_eq!(cal.time_zone.as_deref(), Some("Europe/Paris"));
            assert!(
                cal.default_alerts_with_time
                    .as_ref()
                    .unwrap()
                    .contains_key("a1")
            );
            assert!(cal.my_rights.may_rsvp);
            assert!(!cal.my_rights.may_write_all);

            let work = &out.calendars[1];
            assert_eq!(work.name.as_deref(), Some("Work"));
            assert_eq!(
                work.include_in_availability,
                JmapCalendarAvailability::All,
                "an absent includeInAvailability falls back to the draft default"
            );
            assert_eq!(work.is_visible, None, "an absent isVisible stays unknown");
        }
        (_, other) => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn calendar_get_method_error() {
    let body = br#"{
      "methodResponses": [
        ["error", {"type": "invalidArguments", "description": "unknown property"}, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    match run_calendar_get(body, JmapCalendarGetOptions::default()) {
        (_, Err(JmapCalendarGetError::Get(JmapGetError::Method(err)))) => {
            assert!(err.to_string().contains("invalidArguments"), "{err}");
        }
        (_, other) => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn calendar_changes_ok() {
    let body = br#"{
      "methodResponses": [
        ["Calendar/changes", {
          "oldState": "s1",
          "newState": "s2",
          "hasMoreChanges": false,
          "created": ["cal9"],
          "updated": [],
          "destroyed": ["cal8"]
        }, "c0"]
      ],
      "sessionState": "s2"
    }"#;

    match run_calendar_changes(body) {
        (request, Ok(out)) => {
            assert!(request.contains(r#""sinceState":"s1""#), "{request}");
            assert_eq!(out.new_state, "s2");
            assert!(!out.has_more_changes);
            assert_eq!(out.created, vec!["cal9".to_string()]);
            assert_eq!(out.destroyed, vec!["cal8".to_string()]);
        }
        (_, other) => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn calendar_event_get_keeps_jscalendar_payload_raw() {
    let body = br#"{
      "methodResponses": [
        ["CalendarEvent/get", {
          "state": "s2",
          "list": [
            {
              "id": "ev1",
              "baseEventId": "ev0",
              "calendarIds": {"cal1": true},
              "isDraft": false,
              "isOrigin": true,
              "utcStart": "2026-08-10T08:00:00Z",
              "utcEnd": "2026-08-10T09:00:00Z",
              "@type": "Event",
              "uid": "abc-123",
              "title": "Standup",
              "start": "2026-08-10T10:00:00",
              "timeZone": "Europe/Paris",
              "duration": "PT1H",
              "recurrenceRules": [{"@type": "RecurrenceRule", "frequency": "daily"}]
            }
          ],
          "notFound": []
        }, "c0"]
      ],
      "sessionState": "s2"
    }"#;

    let opts = JmapCalendarEventGetOptions {
        ids: Some(vec!["ev1".into()]),
        recurrence_overrides_before: Some("2026-09-01T00:00:00Z".into()),
        reduce_participants: true,
        time_zone: Some("Europe/Paris".into()),
        ..Default::default()
    };

    match run_calendar_event_get(body, opts) {
        (request, Ok(out)) => {
            assert!(
                request.contains(r#""recurrenceOverridesBefore":"2026-09-01T00:00:00Z""#),
                "the expansion window is an argument the generic get has no notion of: {request}"
            );
            assert!(
                request.contains(r#""reduceParticipants":true"#),
                "{request}"
            );
            assert!(
                request.contains(r#""timeZone":"Europe/Paris""#),
                "{request}"
            );
            assert!(
                !request.contains("recurrenceOverridesAfter"),
                "unset arguments stay off the wire: {request}"
            );

            assert_eq!(out.events.len(), 1);
            let event = &out.events[0];
            assert_eq!(event.id.as_deref(), Some("ev1"));
            assert_eq!(event.base_event_id.as_deref(), Some("ev0"));
            assert_eq!(event.calendar_ids.get("cal1"), Some(&true));
            assert!(!event.is_draft);
            assert!(event.is_origin);
            assert_eq!(event.utc_start.as_deref(), Some("2026-08-10T08:00:00Z"));
            assert_eq!(event.utc_end.as_deref(), Some("2026-08-10T09:00:00Z"));

            assert_eq!(event.event["uid"], "abc-123");
            assert_eq!(event.event["title"], "Standup");
            assert_eq!(event.event["duration"], "PT1H");
            assert!(
                event.event["recurrenceRules"].is_array(),
                "the JSCalendar payload is passed through untouched"
            );
            assert!(
                !event.event.contains_key("utcStart"),
                "the JMAP properties are pulled out of the raw payload"
            );
        }
        (_, other) => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn calendar_event_get_round_trips() {
    let body = br#"{
      "methodResponses": [
        ["CalendarEvent/get", {
          "state": "s2",
          "list": [
            {
              "id": "ev1",
              "calendarIds": {"cal1": true},
              "@type": "Event",
              "uid": "abc-123",
              "title": "Standup"
            }
          ],
          "notFound": []
        }, "c0"]
      ],
      "sessionState": "s2"
    }"#;

    let (_, state) = run_calendar_event_get(body, JmapCalendarEventGetOptions::default());
    let Ok(out) = state else {
        panic!("unexpected result: {state:?}");
    };

    let json = serde_json::to_string(&out.events[0]).unwrap();
    let back: JmapCalendarEvent = serde_json::from_str(&json).unwrap();

    assert_eq!(back.id.as_deref(), Some("ev1"));
    assert_eq!(back.calendar_ids.get("cal1"), Some(&true));
    assert_eq!(back.event["uid"], "abc-123");
    assert_eq!(back.event["title"], "Standup");
    assert!(
        !json.contains("utcStart"),
        "fetch-time-only properties are not sent back: {json}"
    );
}

#[test]
fn calendar_event_query_expands_recurrences() {
    let body = br#"{
      "methodResponses": [
        ["CalendarEvent/query", {
          "queryState": "s2",
          "position": 0,
          "total": 2,
          "ids": ["ev1;2026-08-10T10:00:00", "ev1;2026-08-11T10:00:00"]
        }, "c0"],
        ["CalendarEvent/get", {
          "state": "s2",
          "list": [
            {"id": "ev1;2026-08-10T10:00:00", "utcStart": "2026-08-10T08:00:00Z", "title": "Standup"},
            {"id": "ev1;2026-08-11T10:00:00", "utcStart": "2026-08-11T08:00:00Z", "title": "Standup"}
          ],
          "notFound": []
        }, "c1"]
      ],
      "sessionState": "s2"
    }"#;

    let opts = JmapCalendarEventQueryOptions {
        filter: Some(JmapCalendarEventFilter {
            in_calendar: Some("cal1".into()),
            after: Some("2026-08-01T00:00:00".into()),
            before: Some("2026-09-01T00:00:00".into()),
            ..Default::default()
        }),
        sort: Some(vec![JmapCalendarEventSortComparator {
            property: JmapCalendarEventSortProperty::Start,
            is_ascending: Some(true),
        }]),
        limit: Some(50),
        expand_recurrences: true,
        properties: Some(vec!["title".into(), "utcStart".into()]),
        ..Default::default()
    };

    match run_calendar_event_query(body, opts) {
        (request, Ok(out)) => {
            assert!(request.contains(r#""expandRecurrences":true"#), "{request}");
            assert!(request.contains(r#""inCalendar":"cal1""#), "{request}");
            assert!(
                request.contains(r#""sort":[{"isAscending":true,"property":"start"}]"#),
                "{request}"
            );
            assert!(
                request.contains(
                    r##""#ids":{"name":"CalendarEvent/query","path":"/ids","resultOf":"c0"}"##
                ),
                "the get half back-references the query results: {request}"
            );

            assert_eq!(out.events.len(), 2);
            assert_eq!(out.total, Some(2));
            assert_eq!(out.position, 0);
            assert_eq!(out.query_state, "s2");
            assert_eq!(
                out.events[0].utc_start.as_deref(),
                Some("2026-08-10T08:00:00Z")
            );
            assert_eq!(
                out.events[1].utc_start.as_deref(),
                Some("2026-08-11T08:00:00Z")
            );
        }
        (_, other) => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn calendar_event_query_missing_get_response() {
    let body = br#"{
      "methodResponses": [
        ["CalendarEvent/query", {"queryState": "s2", "position": 0, "ids": []}, "c0"]
      ],
      "sessionState": "s2"
    }"#;

    match run_calendar_event_query(body, JmapCalendarEventQueryOptions::default()) {
        (_, Err(JmapCalendarEventQueryError::MissingGetResponse)) => {}
        (_, other) => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn calendar_event_query_method_error() {
    let body = br#"{
      "methodResponses": [
        ["error", {"type": "invalidArguments", "description": "unsupported filter"}, "c0"],
        ["CalendarEvent/get", {"state": "s2", "list": [], "notFound": []}, "c1"]
      ],
      "sessionState": "s2"
    }"#;

    match run_calendar_event_query(body, JmapCalendarEventQueryOptions::default()) {
        (_, Err(JmapCalendarEventQueryError::QueryMethod(err))) => {
            assert!(err.to_string().contains("unsupported filter"), "{err}");
        }
        (_, other) => panic!("unexpected result: {other:?}"),
    }
}

#[test]
fn calendar_event_changes_ok() {
    let body = br#"{
      "methodResponses": [
        ["CalendarEvent/changes", {
          "oldState": "s1",
          "newState": "s2",
          "hasMoreChanges": true,
          "created": [],
          "updated": ["ev1"],
          "destroyed": []
        }, "c0"]
      ],
      "sessionState": "s2"
    }"#;

    match run_calendar_event_changes(body) {
        (request, Ok(out)) => {
            assert!(request.contains(r#""maxChanges":42"#), "{request}");
            assert!(out.has_more_changes);
            assert_eq!(out.updated, vec!["ev1".to_string()]);
        }
        (_, other) => panic!("unexpected result: {other:?}"),
    }
}

/// Runs `CalendarEvent/set`, giving the JSON body of the request it sent
/// next to its output.
fn run_calendar_event_set(
    http_response_body: &[u8],
    args: JmapCalendarEventSetArgs,
) -> (
    serde_json::Value,
    Result<JmapCalendarEventSetOutput, JmapCalendarEventSetError>,
) {
    let session = make_session();
    let token = make_token();
    let coroutine = jmap_calendar_event_set(IO, &session, &token, args);
    let run = script(coroutine, vec![ok(http_response_body)]);
    let requests = run.requests();
    assert_eq!(requests.len(), 1, "expected one request");
    (body(requests[0]), run.output)
}

#[test]
fn calendar_event_set_writes_all_three_verbs_under_one_state() {
    let body = br#"{
      "methodResponses": [
        ["CalendarEvent/set", {
          "oldState": "s1",
          "newState": "s2",
          "created": {"k0": {"id": "ev9", "uid": "server-uid"}},
          "updated": {"ev1": null, "ev2": {"sequence": 3}},
          "destroyed": ["ev3"]
        }, "c0"]
      ],
      "sessionState": "s2"
    }"#;

    let mut payload = serde_json::Map::new();
    payload.insert("@type".into(), "Event".into());
    payload.insert("title".into(), "Lunch".into());
    let create = JmapCalendarEvent {
        calendar_ids: [("cal1".to_string(), true)].into(),
        is_origin: true,
        event: payload,
        ..Default::default()
    };
    let patch = |pointer: &str, value: serde_json::Value| {
        JmapCalendarEventPatch([(pointer.to_string(), value)].into())
    };
    let args = JmapCalendarEventSetArgs {
        if_in_state: Some("s1".into()),
        create: Some([("k0".to_string(), create)].into()),
        update: Some(
            [
                ("ev1".to_string(), patch("title", "Standup".into())),
                (
                    "ev2".to_string(),
                    patch(
                        "recurrenceOverrides/2026-10-08T09:00:00",
                        serde_json::json!({"excluded": true}),
                    ),
                ),
            ]
            .into(),
        ),
        destroy: Some(vec!["ev3".into()]),
        send_scheduling_messages: true,
    };

    let (request, state) = run_calendar_event_set(body, args);
    let Ok(out) = state else {
        panic!("unexpected result: {state:?}");
    };

    let call = &request["methodCalls"][0];
    assert_eq!(call[0], "CalendarEvent/set");
    let sent = &call[1];
    assert_eq!(sent["accountId"], "acc1");
    assert_eq!(sent["ifInState"], "s1");
    assert_eq!(sent["sendSchedulingMessages"], true);
    assert_eq!(sent["create"]["k0"]["calendarIds"]["cal1"], true);
    assert_eq!(sent["create"]["k0"]["title"], "Lunch");
    assert!(
        sent["create"]["k0"].get("isOrigin").is_none(),
        "a server-set property is never sent: {sent}"
    );
    assert_eq!(sent["update"]["ev1"]["title"], "Standup");
    assert_eq!(
        sent["update"]["ev2"]["recurrenceOverrides/2026-10-08T09:00:00"]["excluded"],
        true
    );
    assert_eq!(sent["destroy"][0], "ev3");

    assert_eq!(out.new_state, "s2");
    assert_eq!(out.created["k0"].id.as_deref(), Some("ev9"));
    assert_eq!(out.created["k0"].event["uid"], "server-uid");
    assert!(out.updated["ev1"].is_none());
    assert_eq!(out.updated["ev2"].as_ref().unwrap().event["sequence"], 3);
    assert_eq!(out.destroyed, vec!["ev3".to_string()]);
}

#[test]
fn calendar_event_set_leaves_the_defaults_unsaid() {
    let body = br#"{
      "methodResponses": [
        ["CalendarEvent/set", {"newState": "s2", "created": null, "notCreated": null}, "c0"]
      ],
      "sessionState": "s2"
    }"#;
    let args = JmapCalendarEventSetArgs {
        destroy: Some(vec!["ev3".into()]),
        ..Default::default()
    };

    let (request, state) = run_calendar_event_set(body, args);
    let Ok(out) = state else {
        panic!("unexpected result: {state:?}");
    };

    let sent = &request["methodCalls"][0][1];
    assert!(sent.get("ifInState").is_none(), "{sent}");
    assert!(
        sent.get("sendSchedulingMessages").is_none(),
        "false is the draft's default: {sent}"
    );
    assert!(out.created.is_empty() && out.not_created.is_empty());
}

#[test]
fn calendar_event_set_types_each_refusal() {
    let body = br#"{
      "methodResponses": [
        ["CalendarEvent/set", {
          "newState": "s1",
          "notCreated": {
            "k0": {"type": "noSupportedScheduleMethods", "description": "no iMIP"},
            "k1": {"type": "overQuota"},
            "k2": {"type": "tooLarge"},
            "k3": {"type": "somethingNew", "description": "later"}
          },
          "notUpdated": {
            "ev1": {"type": "invalidProperties", "properties": ["method"]},
            "ev2": {"type": "forbidden", "description": "private event"},
            "ev3": {"type": "rateLimit"},
            "ev4": {"type": "invalidPatch"}
          },
          "notDestroyed": {"ev5": {"type": "notFound"}}
        }, "c0"]
      ],
      "sessionState": "s1"
    }"#;

    let (_, state) = run_calendar_event_set(body, JmapCalendarEventSetArgs::default());
    let Ok(out) = state else {
        panic!("unexpected result: {state:?}");
    };

    assert!(matches!(
        out.not_created["k0"],
        JmapCalendarEventSetItemError::NoSupportedScheduleMethods { .. }
    ));
    assert_eq!(
        out.not_created["k0"].to_string(),
        "JMAP noSupportedScheduleMethods: no iMIP"
    );
    assert!(matches!(
        out.not_created["k1"],
        JmapCalendarEventSetItemError::OverQuota { .. }
    ));
    assert!(matches!(
        out.not_created["k2"],
        JmapCalendarEventSetItemError::TooLarge { .. }
    ));
    assert!(matches!(
        &out.not_created["k3"],
        JmapCalendarEventSetItemError::Other { type_name, .. } if type_name == "somethingNew"
    ));
    assert_eq!(
        out.not_created["k3"].to_string(),
        "JMAP somethingNew: later"
    );
    assert_eq!(
        out.not_updated["ev1"].to_string(),
        "JMAP invalidProperties [method]"
    );
    assert_eq!(
        out.not_updated["ev2"].to_string(),
        "JMAP forbidden: private event"
    );
    assert!(matches!(
        out.not_updated["ev3"],
        JmapCalendarEventSetItemError::RateLimit { .. }
    ));
    assert!(matches!(
        out.not_updated["ev4"],
        JmapCalendarEventSetItemError::InvalidPatch { .. }
    ));
    assert!(matches!(
        out.not_destroyed["ev5"],
        JmapCalendarEventSetItemError::NotFound { .. }
    ));
}

#[test]
fn calendar_event_set_state_mismatch() {
    let body = br#"{
      "methodResponses": [
        ["error", {"type": "stateMismatch"}, "c0"]
      ],
      "sessionState": "s3"
    }"#;
    let args = JmapCalendarEventSetArgs {
        if_in_state: Some("s1".into()),
        destroy: Some(vec!["ev3".into()]),
        ..Default::default()
    };

    match run_calendar_event_set(body, args) {
        (
            _,
            Err(JmapCalendarEventSetError::Set(JmapSetError::Method(
                err @ JmapMethodError::StateMismatch { .. },
            ))),
        ) => assert_eq!(err.to_string(), "JMAP stateMismatch"),
        (_, other) => panic!("unexpected result: {other:?}"),
    }
}

mod calendar_set {
    use alloc::string::ToString;

    use io_jmap::calendars::calendar::set::{JmapCalendarSetItemError, JmapCalendarUpdate};
    use serde_json::{from_value, json};

    #[test]
    fn update_clears_a_nullable_property() {
        let patch = JmapCalendarUpdate {
            description: Some(None),
            color: Some(None),
            ..Default::default()
        };

        assert_eq!(
            serde_json::to_value(patch).unwrap(),
            json!({ "description": null, "color": null })
        );
    }

    #[test]
    fn a_refusal_reads_as_its_type_and_description() {
        let refused: JmapCalendarSetItemError = from_value(json!({
            "type": "calendarHasEvent",
            "description": "d",
        }))
        .unwrap();

        assert!(matches!(
            refused,
            JmapCalendarSetItemError::CalendarHasEvent { .. }
        ));
        assert_eq!(refused.to_string(), "JMAP calendarHasEvent: d");
    }

    #[test]
    fn an_unmodelled_error_keeps_its_type_and_description() {
        let refused: JmapCalendarSetItemError =
            from_value(json!({ "type": "overQuota", "description": "d" })).unwrap();

        assert!(matches!(
            &refused,
            JmapCalendarSetItemError::Other { type_name, .. } if type_name == "overQuota"
        ));
        assert_eq!(refused.to_string(), "JMAP overQuota: d");
    }
}

mod calendar_event_set {
    use alloc::string::String;

    use io_jmap::calendars::calendar_event::set::JmapCalendarEventPatch;
    use serde_json::{Map, Value, json};

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(object) => object,
            _ => panic!("not an object"),
        }
    }

    #[test]
    fn a_member_changed_goes_whole() {
        let base = object(json!({ "uid": "u", "title": "Standup", "duration": "PT30M" }));
        let staged = object(json!({ "uid": "u", "title": "Daily", "duration": "PT30M" }));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({ "title": "Daily" })
        );
        assert!(JmapCalendarEventPatch::diff(&base, &base).0.is_empty());
    }

    #[test]
    fn a_member_removed_is_nulled_but_never_the_uid() {
        let base = object(json!({ "uid": "u", "title": "Standup" }));
        let staged = object(json!({}));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({ "title": null })
        );
    }

    #[test]
    fn a_first_override_sets_the_member_whole() {
        let base = object(json!({ "uid": "u" }));
        let staged = object(json!({
            "uid": "u",
            "recurrenceOverrides": { "2026-10-08T09:00:00": { "title": "Moved" } },
        }));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({ "recurrenceOverrides": { "2026-10-08T09:00:00": { "title": "Moved" } } })
        );
    }

    #[test]
    fn overrides_are_patched_one_recurrence_id_at_a_time() {
        let base = object(json!({
            "uid": "u",
            "recurrenceOverrides": {
                "2026-10-08T09:00:00": { "title": "Moved" },
                "2026-10-15T09:00:00": { "excluded": true },
                "a/b~c": { "title": "Escaped" },
            },
        }));
        let staged = object(json!({
            "uid": "u",
            "recurrenceOverrides": {
                "2026-10-08T09:00:00": { "title": "Moved again" },
                "2026-10-15T09:00:00": { "excluded": true },
                "2026-10-22T09:00:00": { "excluded": true },
            },
        }));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({
                "recurrenceOverrides/2026-10-08T09:00:00": { "title": "Moved again" },
                "recurrenceOverrides/2026-10-22T09:00:00": { "excluded": true },
                "recurrenceOverrides/a~1b~0c": null,
            })
        );
    }

    #[test]
    fn overrides_removed_whole_are_nulled_whole() {
        let base = object(json!({
            "uid": "u",
            "recurrenceOverrides": { "2026-10-08T09:00:00": { "title": "Moved" } },
        }));
        let staged = object(json!({ "uid": "u" }));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({ "recurrenceOverrides": null })
        );
    }
}

#[cfg(feature = "ical")]
mod calendar_event_ical {
    use alloc::string::{String, ToString};
    #[cfg(feature = "client")]
    use alloc::vec::Vec;

    use ical::tree::cst::IcalCst;
    use serde_json::{Map, Value};

    #[cfg(feature = "client")]
    use io_jmap::calendars::calendar_event::set::JmapCalendarEventPatch;
    use io_jmap::calendars::calendar_event::{JmapCalendarEvent, ical::JmapCalendarEventIcalError};

    const NEW_ENTRY: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Pimalaya//Test//EN\r\n\
        BEGIN:VEVENT\r\nUID:lunch\r\nDTSTAMP:20261009T080000Z\r\n\
        DTSTART;TZID=Europe/Paris:20261012T120000\r\nDURATION:PT1H\r\nSUMMARY:Lunch\r\n\
        END:VEVENT\r\nEND:VCALENDAR\r\n";

    /// A weekly standup series, with one occurrence moved.
    const SERIES: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//Pimalaya//Test//EN\r\n\
        BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20261009T080000Z\r\n\
        DTSTART;TZID=Europe/Paris:20261001T090000\r\nDURATION:PT30M\r\n\
        SUMMARY:Standup\r\nRRULE:FREQ=WEEKLY\r\nEND:VEVENT\r\n\
        BEGIN:VEVENT\r\nUID:standup\r\nDTSTAMP:20261009T080000Z\r\n\
        RECURRENCE-ID;TZID=Europe/Paris:20261008T090000\r\n\
        DTSTART;TZID=Europe/Paris:20261008T100000\r\nDURATION:PT30M\r\n\
        SUMMARY:Standup, later\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

    fn event(ical: &str) -> Result<Map<String, Value>, JmapCalendarEventIcalError> {
        let cst = IcalCst::parse(ical).unwrap();
        JmapCalendarEvent::from_ical(&cst.decode()).map(|event| event.event)
    }

    #[cfg(feature = "client")]
    fn keys(patch: &JmapCalendarEventPatch) -> Vec<&str> {
        patch.0.keys().map(String::as_str).collect()
    }

    #[test]
    fn an_event_converts_back_to_its_calendar_object() {
        let cst = IcalCst::parse(SERIES).unwrap();
        let mut event = JmapCalendarEvent::from_ical(&cst.decode()).unwrap();
        event.id = Some("e1".into());

        let ical = event.to_ical().unwrap();

        assert!(ical.contains("UID:standup\r\n"), "{ical}");
        assert!(ical.contains("RRULE:FREQ=WEEKLY\r\n"), "{ical}");
        assert!(
            ical.contains("RECURRENCE-ID;TZID=Europe/Paris:20261008T090000\r\n"),
            "{ical}"
        );
        assert!(ical.contains("SUMMARY:Standup\\, later\r\n"), "{ical}");
        assert!(!ical.contains("e1"), "{ical}");
    }

    #[test]
    fn one_event_converts_to_its_entry() {
        let cst = IcalCst::parse(NEW_ENTRY).unwrap();
        let event = JmapCalendarEvent::from_ical(&cst.decode()).unwrap();

        assert_eq!(event.id, None);
        assert!(event.calendar_ids.is_empty());
        assert_eq!(event.event["@type"], "Event");
        assert_eq!(event.event["uid"], "lunch");
        assert_eq!(event.event["title"], "Lunch");
        assert_eq!(event.event["start"], "2026-10-12T12:00:00");
        assert_eq!(event.event["timeZone"], "Europe/Paris");
    }

    #[test]
    fn a_series_is_written_as_a_jscalendar_2_0_object_without_its_method() {
        let series = NEW_ENTRY
            .replace("VERSION:2.0\r\n", "VERSION:2.0\r\nMETHOD:REQUEST\r\n")
            .replace(
                "SUMMARY:Lunch\r\n",
                "SUMMARY:Lunch\r\nRRULE:FREQ=WEEKLY;COUNT=4\r\n\
                 ORGANIZER:mailto:jane@example.com\r\nATTENDEE;CN=Ada:mailto:ada@example.com\r\n",
            );

        let event = event(&series).unwrap();

        assert!(event.get("method").is_none(), "{event:?}");
        assert_eq!(event.get("version"), Some(&Value::from("2.0")));
        assert_eq!(event["recurrenceRule"]["frequency"], "weekly");
        assert_eq!(event["recurrenceRule"]["count"], 4);
        assert!(event.get("recurrenceRules").is_none(), "{event:?}");
        assert_eq!(event["organizerCalendarAddress"], "mailto:jane@example.com");
        let ada = event["participants"]
            .as_object()
            .unwrap()
            .values()
            .find(|participant| participant["name"] == "Ada")
            .expect("the attendee");
        assert_eq!(ada["calendarAddress"], "mailto:ada@example.com");
    }

    #[test]
    fn an_override_folds_into_recurrence_overrides() {
        let event = event(SERIES).unwrap();

        let over = &event["recurrenceOverrides"]["2026-10-08T09:00:00"];
        assert_eq!(over["start"], "2026-10-08T10:00:00", "{over}");
        assert_eq!(over["title"], "Standup, later", "{over}");
    }

    #[test]
    fn an_object_of_two_events_is_refused() {
        let two = NEW_ENTRY.replace(
            "END:VEVENT\r\n",
            "END:VEVENT\r\nBEGIN:VEVENT\r\nUID:other\r\nDTSTAMP:20261009T080000Z\r\n\
             DTSTART:20261013T120000\r\nEND:VEVENT\r\n",
        );
        let none = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:x\r\nEND:VCALENDAR\r\n";

        for ical in [two.as_str(), none] {
            let err = event(ical).unwrap_err();
            assert!(
                matches!(err, JmapCalendarEventIcalError::NotOneEvent),
                "{err}"
            );
            assert_eq!(err.to_string(), "The calendar object is not one JMAP event");
        }
    }

    #[test]
    fn a_series_of_two_rules_is_refused() {
        let rules = "SUMMARY:Lunch\r\nRRULE:FREQ=WEEKLY\r\nRRULE:FREQ=MONTHLY\r\n";
        let err = event(&NEW_ENTRY.replace("SUMMARY:Lunch\r\n", rules)).unwrap_err();

        assert!(
            matches!(err, JmapCalendarEventIcalError::RecurrenceRules),
            "{err}"
        );
        assert!(err.to_string().contains("one recurrence rule"), "{err}");
    }

    #[cfg(feature = "client")]
    #[test]
    fn an_edit_patches_only_what_it_changed() {
        let base = event(SERIES).unwrap();
        let staged = event(&SERIES.replace("SUMMARY:Standup\r\n", "SUMMARY:Daily\r\n")).unwrap();

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(keys(&patch), ["title"]);
        assert_eq!(patch.0["title"], "Daily");
        assert!(JmapCalendarEventPatch::diff(&base, &base).0.is_empty());
    }

    #[cfg(feature = "client")]
    #[test]
    fn an_occurrence_moved_again_patches_its_override_alone() {
        let base = event(SERIES).unwrap();
        let staged = event(&SERIES.replace(
            "DTSTART;TZID=Europe/Paris:20261008T100000",
            "DTSTART;TZID=Europe/Paris:20261008T110000",
        ))
        .unwrap();

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(keys(&patch), ["recurrenceOverrides/2026-10-08T09:00:00"]);
        let over = &patch.0["recurrenceOverrides/2026-10-08T09:00:00"];
        assert_eq!(over["start"], "2026-10-08T11:00:00", "{over}");
    }
}
