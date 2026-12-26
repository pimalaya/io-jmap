//! # io-pim calendar flow
//!
//! The calendar capabilities of [`JmapPimConfig`] through an endpoint, in a
//! calendar the flow creates then deletes:
//!
//! ```text
//! CALENDAR LIST, CREATE, UPDATE, LIST
//!   → EVENT ADD (x3, the last a zoned series with an override and a
//!     guest), EVENT LIST whole, page by page, then by window
//!   → EVENT GET, UPDATE, UPDATE stale (refused), UPDATE gated, UPDATE of
//!     one override
//!   → EVENT ADD of a to-do (refused), ADD with a property JSCalendar has
//!     no place for (refused then left out with a note by Fastmail,
//!     dropped in silence by Stalwart)
//!   → EVENT DELETE stale (refused), DELETE gated, GET (not found)
//!   → CALENDAR DELETE, then its events (not found)
//! ```
//!
//! What a run creates is removed on the failing path too.

use std::{
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    time::{SystemTime, UNIX_EPOCH},
};

use io_jmap::calendars::JMAP_CALENDARS_CAPABILITY;
use io_pim::{
    calendar::{
        PimComponentKind, PimEventAddParams, PimEventDeleteParams, PimEventListParams,
        PimEventScope, PimEventUpdateParams, PimEventWindow,
    },
    collection::{
        PimCollectionCreateParams, PimCollectionDeleteParams, PimCollectionListParams,
        PimCollectionUpdateParams, PimItem, PimItemAddParams, PimItemAdded, PimItemDeleteParams,
        PimItemGetParams, PimItemUpdateParams, PimNote,
    },
    error::{PimError, PimErrorCode},
    run::PimRun,
};

use crate::{App, Backends};

/// An application holding one account, and what a run created in it.
struct Live {
    app: App<'static>,
    backends: Backends,
    calendar: Option<String>,
    events: Vec<(String, String)>,
}

/// Every calendar capability on the account of `backends`; skipped, unless
/// `required`, on a credential that does not reach the calendars or may
/// not create one.
pub fn events(app: App<'static>, backends: Backends, required: bool) {
    let mut live = Live {
        app,
        backends,
        calendar: None,
        events: Vec::new(),
    };

    let flow = catch_unwind(AssertUnwindSafe(|| live.flow(required)));
    live.cleanup();
    live.app.close(&mut live.backends).unwrap();

    if let Err(panic) = flow {
        resume_unwind(panic);
    }
}

impl Live {
    fn flow(&mut self, required: bool) {
        let listed = self
            .app
            .calendar_list(&mut self.backends, &PimCollectionListParams);
        match listed {
            Ok(_) => {}
            Err(err) if !required && chain(&err).contains(JMAP_CALENDARS_CAPABILITY) => {
                eprintln!("calendars skipped: {}", chain(&err));
                return;
            }
            Err(err) => panic!("CALENDAR LIST: {}", chain(&err)),
        }

        let name = format!("io-jmap pim {}", timestamp());
        let params = PimCollectionCreateParams {
            id: None,
            name: &name,
            description: Some("Created by a test"),
            color: Some("#ff0000"),
        };
        let created = match self.app.calendar_create(&mut self.backends, &params) {
            Ok(created) => created.id,
            Err(err) if !required && matches!(err.code, PimErrorCode::PermissionDenied) => {
                eprintln!("calendars skipped: {}", chain(&err));
                return;
            }
            Err(err) => panic!("CALENDAR CREATE: {}", chain(&err)),
        };
        self.calendar = Some(created.clone());

        self.calendar_update(&created, &format!("{name} renamed"));
        self.listings(&created);
        self.writes(&created);
        self.calendar_delete(&created);
    }

    /// Renames the calendar, clears its description and recolours it.
    fn calendar_update(&mut self, id: &str, name: &str) {
        let params = PimCollectionUpdateParams {
            id,
            name: Some(name),
            description: Some(None),
            color: Some(Some("#00ff00")),
        };
        let updated = self.app.calendar_update(&mut self.backends, &params);
        updated.unwrap_or_else(|err| panic!("CALENDAR UPDATE: {}", chain(&err)));

        let listed = self
            .app
            .calendar_list(&mut self.backends, &PimCollectionListParams);
        let listed = listed.unwrap_or_else(|err| panic!("CALENDAR LIST: {}", chain(&err)));
        let calendar = listed.collections.iter().find(|held| held.id == id);
        let calendar = calendar.expect("the calendar created is not listed");
        assert_eq!(
            (name, None, Some("#00ff00")),
            (
                calendar.name.as_str(),
                calendar.description.as_deref(),
                calendar.color.as_deref()
            )
        );
    }

    /// Deletes the calendar, which then is no more.
    fn calendar_delete(&mut self, id: &str) {
        let params = PimCollectionDeleteParams { id };
        let deleted = self.app.calendar_delete(&mut self.backends, &params);
        deleted.unwrap_or_else(|err| panic!("CALENDAR DELETE: {}", chain(&err)));
        self.calendar = None;

        let again = self.app.calendar_delete(&mut self.backends, &params);
        assert_code(again, PimErrorCode::CalendarNotFound, "DELETE again");
        let listed = self.list(id, None, whole());
        assert_code(listed, PimErrorCode::CalendarNotFound, "LIST deleted");
    }

    /// Adds three events, listed whole, by page, by window and by kind.
    fn listings(&mut self, calendar: &str) {
        let ts = timestamp();
        let first = plain(&format!("io-jmap-pim-{ts}-0"), "20270104T090000Z");
        let second = plain(&format!("io-jmap-pim-{ts}-1"), "20270105T090000Z");
        let third = series(&format!("io-jmap-pim-{ts}-2"));
        let ids = [first, second, third].map(|contents| {
            let added = self.add(calendar, &contents);
            let added = added.unwrap_or_else(|err| panic!("EVENT ADD: {}", chain(&err)));
            added.id
        });

        let (all, more) = self.list(calendar, None, whole()).expect("EVENT LIST");
        assert!(!more);
        let listed = Vec::from_iter(all.iter().map(|event| event.id.clone()));
        assert_eq!(ids.as_slice(), listed);

        let page = |skip| PimEventScope::Page {
            skip,
            take: Some(2),
        };
        let (start, more) = self.list(calendar, None, page(0)).expect("EVENT LIST page");
        assert_eq!((2, true), (start.len(), more));
        let (end, more) = self.list(calendar, None, page(2)).expect("EVENT LIST page");
        assert_eq!((1, false), (end.len(), more));
        assert_eq!(all, Vec::from_iter(start.into_iter().chain(end)));

        let window = |start: &str, end: &str| {
            PimEventScope::Window(PimEventWindow {
                start: Some(start.parse().unwrap()),
                end: Some(end.parse().unwrap()),
                ..Default::default()
            })
        };
        let day = window("2027-01-04T00:00:00Z", "2027-01-05T00:00:00Z");
        let (day, _) = self.list(calendar, None, day).expect("EVENT LIST window");
        assert_eq!([&*ids[0]], *Vec::from_iter(day.iter().map(|e| &*e.id)));
        let ending = window("2027-01-04T00:00:00Z", "2027-01-05T09:00:00Z");
        let (ending, _) = self.list(calendar, None, ending).expect("EVENT LIST end");
        assert_eq!([&*ids[0]], *Vec::from_iter(ending.iter().map(|e| &*e.id)));

        let todos = self.list(calendar, Some(PimComponentKind::Todo), whole());
        assert!(todos.expect("EVENT LIST of to-dos").0.is_empty());

        self.overrides(calendar, &ids[2]);
    }

    /// Edits one occurrence of the series `id`, the other parts kept.
    fn overrides(&mut self, calendar: &str, id: &str) {
        let read = self.get(calendar, id).expect("EVENT GET of a series");
        let contents = text(read);
        assert_eq!(2, contents.matches("BEGIN:VEVENT").count(), "{contents}");
        assert!(contents.contains("RRULE:FREQ=WEEKLY"), "{contents}");
        assert!(contents.contains("ada@example.org"), "{contents}");

        let edited = contents.replace("SUMMARY:Later", "SUMMARY:Moved");
        let updated = self.update(calendar, id, &edited, None);
        updated.unwrap_or_else(|err| panic!("EVENT UPDATE of a series: {}", chain(&err)));

        let contents = text(self.get(calendar, id).expect("EVENT GET of a series"));
        assert!(contents.contains("SUMMARY:Moved"), "{contents}");
        assert!(contents.contains("SUMMARY:Weekly"), "{contents}");
        assert!(contents.contains("ada@example.org"), "{contents}");
    }

    /// The writes on one event: gated and not, refused, and with a
    /// property JSCalendar has no place for.
    fn writes(&mut self, calendar: &str) {
        let uid = format!("io-jmap-pim-{}", timestamp());
        let contents = plain(&uid, "20270201T090000Z");
        let id = self.add(calendar, &contents).expect("EVENT ADD").id;
        let read = self.get(calendar, &id).expect("EVENT GET");
        let stale = read.etag.clone().expect("etag");
        let read = text(read);
        assert!(read.contains("SUMMARY:Plain"), "{read}");
        let again = self.get(calendar, &id).unwrap().etag;
        assert_eq!(Some(&stale), again.as_ref());

        let renamed = read.replace("SUMMARY:Plain", "SUMMARY:Renamed");
        let updated = self.update(calendar, &id, &renamed, Some(&stale));
        updated.unwrap_or_else(|err| panic!("EVENT UPDATE gated: {}", chain(&err)));
        let refused = self.update(calendar, &id, &read, Some(&stale));
        assert_code(refused, PimErrorCode::PreconditionFailed, "UPDATE stale");
        let current = self.get(calendar, &id).expect("EVENT GET");
        let etag = current.etag.clone();
        assert!(text(current).contains("SUMMARY:Renamed"));

        let todo = contents.replace("VEVENT", "VTODO");
        let err = self.add(calendar, &todo).expect_err("ADD of a to-do");
        assert!(chain(&err).contains("no VEVENT but VTODO"), "{err}");

        let line = "SUMMARY:Plain\r\nX-IO-JMAP:kept";
        let extended = contents.replace("SUMMARY:Plain", line);
        let extended = extended.replace(&uid, &format!("{uid}-x"));
        let added = self.add(calendar, &extended).expect("EVENT ADD extended");
        let kept = text(self.get(calendar, &added.id).expect("EVENT GET extended"));
        match added.notes.as_slice() {
            [] => assert!(kept.contains("SUMMARY:Plain"), "{kept}"),
            [PimNote::MemberRefused { member, lost }] => {
                assert_eq!("iCalendar", member);
                assert!(lost.contains(&String::from("`X-IO-JMAP`")), "{lost:?}");
                assert!(!kept.contains("X-IO-JMAP"), "{kept}");
            }
            notes => panic!("{} notes of one write", notes.len()),
        }

        let refused = self.delete(calendar, &id, Some(&stale));
        assert_code(refused, PimErrorCode::PreconditionFailed, "DELETE stale");
        let elsewhere = self.get("nowhere", &id);
        assert_code(elsewhere, PimErrorCode::EventNotFound, "GET elsewhere");
        let deleted = self.delete(calendar, &id, etag.as_deref());
        deleted.unwrap_or_else(|err| panic!("EVENT DELETE: {}", chain(&err)));
        let gone = self.get(calendar, &id);
        assert_code(gone, PimErrorCode::EventNotFound, "GET deleted");
    }

    /// Adds `contents` to `calendar`, kept for the teardown.
    fn add(&mut self, calendar: &str, contents: &str) -> Result<PimItemAdded, PimError> {
        let params = PimEventAddParams {
            item: PimItemAddParams {
                collection: calendar,
                contents: contents.as_bytes(),
            },
            name: None,
            send_updates: None,
        };
        let added = self.app.event_add(&mut self.backends, &params)?;
        self.events.push((calendar.into(), added.id.clone()));
        Ok(added)
    }

    /// The events of `calendar` in `scope`, and whether others follow; none
    /// unreadable.
    fn list(
        &mut self,
        calendar: &str,
        kind: Option<PimComponentKind>,
        scope: PimEventScope<'_>,
    ) -> Result<(Vec<PimItem>, bool), PimError> {
        let params = PimEventListParams {
            calendar,
            kind,
            scope,
        };
        let listed = self.app.event_list(&mut self.backends, &params)?;
        assert!(listed.errors.is_empty(), "{:?}", listed.errors);
        Ok((listed.items, listed.more))
    }

    fn get(&mut self, calendar: &str, id: &str) -> Result<PimItem, PimError> {
        let params = PimItemGetParams {
            collection: calendar,
            id,
        };
        Ok(self.app.event_get(&mut self.backends, &params)?.item)
    }

    fn update(
        &mut self,
        calendar: &str,
        id: &str,
        contents: &str,
        if_match: Option<&str>,
    ) -> Result<(), PimError> {
        let params = PimEventUpdateParams {
            item: PimItemUpdateParams {
                collection: calendar,
                id,
                contents: contents.as_bytes(),
                if_match,
                read: None,
            },
            send_updates: None,
        };
        self.app.event_update(&mut self.backends, &params)?;
        Ok(())
    }

    fn delete(&mut self, calendar: &str, id: &str, if_match: Option<&str>) -> Result<(), PimError> {
        let params = PimEventDeleteParams {
            item: PimItemDeleteParams {
                collection: calendar,
                id,
                if_match,
            },
            send_updates: None,
        };
        self.app.event_delete(&mut self.backends, &params)?;
        Ok(())
    }

    /// Removes what the run left, naming what it could not.
    fn cleanup(&mut self) {
        for (calendar, id) in std::mem::take(&mut self.events) {
            match self.delete(&calendar, &id, None) {
                Err(err) if !matches!(err.code, PimErrorCode::EventNotFound) => {
                    eprintln!("event {id} left: {}", chain(&err));
                }
                _ => {}
            }
        }

        if let Some(id) = self.calendar.take() {
            let params = PimCollectionDeleteParams { id: &id };
            let deleted = self.app.calendar_delete(&mut self.backends, &params);
            if let Err(err) = deleted {
                eprintln!("calendar {id} left: {}", chain(&err));
            }
        }
    }
}

fn whole() -> PimEventScope<'static> {
    PimEventScope::Page {
        skip: 0,
        take: None,
    }
}

fn text(item: PimItem) -> String {
    String::from_utf8(item.contents.expect("contents")).unwrap()
}

fn timestamp() -> u128 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap().as_nanos()
}

/// An event of half an hour from `start`.
fn plain(uid: &str, start: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//io-jmap//tests//EN\r\n\
         BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261221T000000Z\r\nDTSTART:{start}\r\n\
         DURATION:PT30M\r\nSUMMARY:Plain\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

/// A weekly series in a zone, its second occurrence moved, with a guest no
/// server mails.
fn series(uid: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//io-jmap//tests//EN\r\n\
         BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261221T000000Z\r\n\
         DTSTART;TZID=Europe/Paris:20270106T090000\r\nDURATION:PT30M\r\n\
         RRULE:FREQ=WEEKLY;COUNT=4\r\nATTENDEE;CN=Ada:mailto:ada@example.org\r\n\
         SUMMARY:Weekly\r\nEND:VEVENT\r\n\
         BEGIN:VEVENT\r\nUID:{uid}\r\nDTSTAMP:20261221T000000Z\r\n\
         RECURRENCE-ID;TZID=Europe/Paris:20270113T090000\r\n\
         DTSTART;TZID=Europe/Paris:20270113T100000\r\nDURATION:PT30M\r\n\
         ATTENDEE;CN=Ada:mailto:ada@example.org\r\nSUMMARY:Later\r\nEND:VEVENT\r\n\
         END:VCALENDAR\r\n"
    )
}

/// The error as a user reads it, outermost first.
fn chain(err: &PimError) -> String {
    let sources = err.sources.iter().map(String::as_str);
    let texts = [err.text.as_str()].into_iter().chain(sources);
    format!("{}: {}", err.code.name(), Vec::from_iter(texts).join(": "))
}

/// Asserts `result` failed under `code`.
fn assert_code<T>(result: Result<T, PimError>, code: PimErrorCode, what: &str) {
    match result {
        Ok(_) => panic!("{what}: expected {}", code.name()),
        Err(err) => assert_eq!(err.code.name(), code.name(), "{what}: {}", chain(&err)),
    }
}
