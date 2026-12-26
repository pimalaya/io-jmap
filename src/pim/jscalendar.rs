//! # JSCalendar projection
//!
//! The JSCalendar payload of a CalendarEvent (draft-ietf-jmap-calendars) as
//! the iCalendar a write brings: the event a document makes, the patch
//! from one event to another, and the `iCalendar` member, where the
//! conversion keeps what JSCalendar has no place for, which some servers
//! refuse.
//!
//! The JMAP envelope ([`ENVELOPE`]) is left out of both.

use core::mem;

use alloc::{format, string::String, vec::Vec};

use ical::{param::IcalParam, tree::cst::IcalCst, tzdb};
use io_pim::error::{PimError, PimErrorCode, Result};
use serde_json::{Map, Value};

use crate::{
    calendars::calendar_event::{
        JmapCalendarEvent, ical::JmapCalendarEventIcalError, set::JmapCalendarEventPatch,
    },
    pim::backend,
};

/// The members a CalendarEvent carries beside its JSCalendar payload.
const ENVELOPE: [&str; 7] = [
    "id",
    "calendarIds",
    "isDraft",
    "isOrigin",
    "utcStart",
    "utcEnd",
    "baseEventId",
];

/// The member keeping what JSCalendar cannot express, on the event and on
/// any object inside it (draft-ietf-calext-jscalendar-icalendar).
pub(crate) const MEMBER: &str = "iCalendar";

/// The CalendarEvent of an iCalendar, with no id and no calendar.
///
/// Refused without a VEVENT, or when it is not one JSCalendar object. A
/// zone the time zone database does not know is refused too: its
/// `VTIMEZONE` has no place on an event, which would move without it.
pub(crate) fn to_event(contents: &[u8]) -> Result<JmapCalendarEvent> {
    let cst = IcalCst::parse(contents).map_err(|err| {
        let text = "Cannot parse the iCalendar contents";
        PimError::wrapped(PimErrorCode::Backend, text, &err)
    })?;
    let ical = cst.decode();

    let kinds = ical.components.iter().map(|component| &*component.name);
    let kinds = kinds.filter(|name| !name.eq_ignore_ascii_case("VTIMEZONE"));
    let kinds = Vec::from_iter(kinds);

    if !kinds.iter().any(|name| name.eq_ignore_ascii_case("VEVENT")) {
        let carried = match kinds.as_slice() {
            [] => String::from("no component"),
            kinds => kinds.join(", "),
        };
        return Err(backend(format!(
            "The jmap backend stores events only: the iCalendar contents carry no VEVENT but \
             {carried}"
        )));
    }

    let props = ical
        .components
        .iter()
        .flat_map(|component| &component.props);
    let mut params = props.flat_map(|prop| &prop.params);
    let unknown = params.find_map(|param| match param {
        IcalParam::TzId(tzid) if !tzdb::is_known(tzid) => Some(tzid),
        _ => None,
    });

    if let Some(tzid) = unknown {
        return Err(backend(format!(
            "The jmap backend names a zone by its IANA id and cannot store the definition of \
             `{tzid}`, which would move the event: give its times in an IANA zone or in UTC"
        )));
    }

    let mut event = JmapCalendarEvent::from_ical(&ical).map_err(|err| match err {
        JmapCalendarEventIcalError::NotOneEvent => backend(
            "The iCalendar contents are not one JMAP event: a JMAP event holds one UID, its \
             overrides included, and no other component",
        ),
        err => PimError::caused(PimErrorCode::Backend, &err),
    })?;
    envelope_strip(&mut event.event);

    Ok(event)
}

/// The patch from `base`, the event read, to `staged`: neither the envelope
/// nor `uid` is ever in it.
pub(crate) fn to_patch(
    staged: &JmapCalendarEvent,
    base: &JmapCalendarEvent,
) -> JmapCalendarEventPatch {
    let mut base = base.event.clone();
    envelope_strip(&mut base);

    let mut patch = JmapCalendarEventPatch::diff(&staged.event, &base);
    patch.0.retain(|key, _| !ENVELOPE.contains(&key.as_str()));
    patch
}

/// Whether the `properties` a refusal names are all the [`MEMBER`] of the
/// event or of an object inside it, so that the write may go without them.
pub(crate) fn names_member_alone(properties: &[String]) -> bool {
    !properties.is_empty() && properties.iter().all(|property| is_member(property))
}

/// Removes every [`MEMBER`] from `members`, and every patch pointer through
/// one, at any depth: what they kept, sorted, in iCalendar names.
///
/// A property or a component is its name in backticks, and a property
/// JSCalendar has in another form reads ``the `DTEND` form of `duration` ``.
pub(crate) fn members_strip(members: &mut Map<String, Value>) -> Vec<String> {
    let mut lost = Vec::new();
    strip(members, &mut lost);
    lost.sort();
    lost.dedup();
    lost
}

/// [`members_strip`] on a patch.
pub(crate) fn patch_members_strip(patch: &mut JmapCalendarEventPatch) -> Vec<String> {
    let mut members = Map::from_iter(mem::take(&mut patch.0));
    let lost = members_strip(&mut members);
    patch.0 = members.into_iter().collect();
    lost
}

/// Whether a member name or a patch pointer goes through a [`MEMBER`].
fn is_member(pointer: &str) -> bool {
    pointer.split('/').any(|segment| segment == MEMBER)
}

/// Removes every [`MEMBER`] of one object and of those inside it, what they
/// kept added to `lost`.
fn strip(members: &mut Map<String, Value>, lost: &mut Vec<String>) {
    members.retain(|key, value| {
        let kept = !is_member(key);
        if !kept {
            describe(value, lost);
        }
        kept
    });

    for value in members.values_mut() {
        match value {
            Value::Object(members) => strip(members, lost),
            Value::Array(values) => {
                for members in values.iter_mut().filter_map(Value::as_object_mut) {
                    strip(members, lost);
                }
            }
            _ => {}
        }
    }
}

/// Adds to `lost` what one [`MEMBER`] kept.
fn describe(member: &Value, lost: &mut Vec<String>) {
    for slot in ["properties", "components"] {
        let entries = member.get(slot).and_then(Value::as_array);
        let entries = entries.into_iter().flatten();
        let names = entries.filter_map(|entry| entry.get(0)?.as_str());
        lost.extend(names.map(|name| format!("`{}`", name.to_uppercase())));
    }

    let converted = member.get("convertedProperties").and_then(Value::as_object);
    for (property, record) in converted.into_iter().flatten() {
        if let Some(name) = record.get("name").and_then(Value::as_str) {
            let name = name.to_uppercase();
            lost.push(format!("the `{name}` form of `{property}`"));
        }
    }
}

/// Removes the JMAP envelope from a JSCalendar payload.
fn envelope_strip(event: &mut Map<String, Value>) {
    for member in ENVELOPE {
        event.remove(member);
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use serde_json::json;

    use crate::pim::jscalendar::*;

    const HEAD: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//EN\r\n";
    const EVENT: &str = "BEGIN:VEVENT\r\nUID:a\r\nDTSTAMP:20261001T000000Z\r\n\
        DTSTART:20261001T090000Z\r\nEND:VEVENT\r\n";
    const TODO: &str = "BEGIN:VTODO\r\nUID:t\r\nDTSTAMP:20261001T000000Z\r\nEND:VTODO\r\n";
    const TAIL: &str = "END:VCALENDAR\r\n";

    /// A zoned weekly series with one occurrence moved, as a server
    /// answers it, envelope included.
    fn series() -> JmapCalendarEvent {
        serde_json::from_value(json!({
            "id": "E1",
            "calendarIds": { "C1": true },
            "isDraft": false,
            "isOrigin": true,
            "utcStart": "2026-10-01T07:00:00Z",
            "utcEnd": "2026-10-01T07:30:00Z",
            "@type": "Event",
            "version": "2.0",
            "uid": "standup",
            "title": "Standup",
            "start": "2026-10-01T09:00:00",
            "timeZone": "Europe/Paris",
            "duration": "PT30M",
            "recurrenceRule": { "@type": "RecurrenceRule", "frequency": "weekly" },
            "recurrenceOverrides": {
                "2026-10-08T09:00:00": { "start": "2026-10-08T10:00:00", "title": "Later" },
            },
        }))
        .unwrap()
    }

    fn object(value: Value) -> Map<String, Value> {
        serde_json::from_value(value).unwrap()
    }

    fn refusal(body: &str) -> PimError {
        to_event(format!("{HEAD}{body}{TAIL}").as_bytes()).unwrap_err()
    }

    /// A series reads as the master and its override, and that document
    /// patches nothing.
    #[test]
    fn a_series_round_trips_through_its_document() {
        let base = series();
        let ical = base.to_ical().unwrap();
        assert_eq!(2, ical.matches("BEGIN:VEVENT").count(), "{ical}");
        assert!(ical.contains("RRULE:FREQ=WEEKLY"), "{ical}");
        assert!(ical.contains("RECURRENCE-ID"), "{ical}");
        assert!(ical.contains("SUMMARY:Later"), "{ical}");

        let staged = to_event(ical.as_bytes()).unwrap();
        let patch = to_patch(&staged, &base);
        assert!(patch.0.is_empty(), "{:?}", patch.0);
    }

    /// The end of a zoned series is an instant in iCalendar and a local
    /// time in JSCalendar, which only the zone database tells.
    #[test]
    fn the_end_of_a_zoned_series_round_trips() {
        let mut base = series();
        base.event["recurrenceRule"]["until"] = json!("2026-12-31T09:00:00");
        let ical = base.to_ical().unwrap();
        assert!(ical.contains("UNTIL=20261231T080000Z"), "{ical}");

        let staged = to_event(ical.as_bytes()).unwrap();
        let patch = to_patch(&staged, &base);
        assert!(patch.0.is_empty(), "{:?}", patch.0);
    }

    /// Stalwart returns an override as it was given, with no `start` when it
    /// moved nothing, and a participant holds more than an `ATTENDEE` tells.
    #[test]
    fn what_no_line_tells_is_no_change() {
        let mut base = series();
        base.event.extend(object(json!({
            "organizerCalendarAddress": "mailto:ada@example.com",
            "participants": {
                "1": {
                    "@type": "Participant",
                    "calendarAddress": "mailto:bob@example.com",
                    "roles": { "attendee": true, "optional": true },
                    "scheduleSequence": 2,
                },
                "2": {
                    "@type": "Participant",
                    "calendarAddress": "mailto:ada@example.com",
                    "roles": { "owner": true, "attendee": true },
                    "participationStatus": "accepted",
                },
            },
            "links": {
                "a": { "@type": "Link", "href": "https://example.com/a", "size": 12 },
            },
            "recurrenceOverrides": {
                "2026-10-08T09:00:00": { "start": "2026-10-08T10:00:00" },
                "2026-10-15T09:00:00": { "title": "Retro", "updated": "2026-10-02T00:00:00Z" },
            },
        })));

        let ical = base.to_ical().unwrap();
        assert!(
            ical.contains("DTSTART;TZID=Europe/Paris:20261015T090000"),
            "{ical}"
        );

        let edited = ical.replace("SUMMARY:Standup", "SUMMARY:Daily");
        for (document, changed) in [(ical, vec![]), (edited, vec!["title"])] {
            let mut patch = to_patch(&to_event(document.as_bytes()).unwrap(), &base);
            patch_members_strip(&mut patch);
            assert_eq!(changed, Vec::from_iter(patch.0.keys()), "{:?}", patch.0);
        }
    }

    #[test]
    fn the_envelope_stays_out_of_the_document() {
        let ical = series().to_ical().unwrap();
        let event = to_event(ical.as_bytes()).unwrap();
        assert_eq!(None, event.id);
        assert!(event.calendar_ids.is_empty());
        for member in ENVELOPE {
            assert!(!ical.contains(member), "{member}: {ical}");
            assert!(!event.event.contains_key(member), "{member}");
        }
    }

    #[test]
    fn an_edit_patches_its_changes_and_nulls_its_removals() {
        let base = series();
        let ical = base.to_ical().unwrap();
        let edited = ical.replace("SUMMARY:Standup", "SUMMARY:Daily");
        let edited = edited.replace("DURATION:PT30M\r\n", "");

        let patch = to_patch(&to_event(edited.as_bytes()).unwrap(), &base);
        assert_eq!(Some(&json!("Daily")), patch.0.get("title"));
        assert_eq!(Some(&Value::Null), patch.0.get("duration"));
        assert!(!patch.0.contains_key("uid"), "{:?}", patch.0);
        for member in ENVELOPE {
            assert!(!patch.0.contains_key(member), "{member}");
        }
    }

    #[test]
    fn a_document_that_is_not_one_event_is_refused() {
        let other = EVENT.replace("UID:a", "UID:b");
        for body in [format!("{EVENT}{other}"), format!("{EVENT}{TODO}")] {
            assert_eq!(
                "The iCalendar contents are not one JMAP event: a JMAP event holds one UID, its \
                 overrides included, and no other component",
                refusal(&body).text
            );
        }

        assert_eq!(
            "The jmap backend stores events only: the iCalendar contents carry no VEVENT but \
             VTODO",
            refusal(TODO).text
        );
        assert_eq!(
            "The jmap backend stores events only: the iCalendar contents carry no VEVENT but no \
             component",
            refusal("").text
        );
        assert!(to_event(format!("{HEAD}{EVENT}{TAIL}").as_bytes()).is_ok());
    }

    /// Every member goes, the event's, a nested one and a patch pointer
    /// through one, and what they kept is named in iCalendar terms.
    #[test]
    fn the_members_go_and_what_they_kept_is_named() {
        let mut patch = JmapCalendarEventPatch(
            serde_json::from_value(json!({
                "title": "Daily",
                "iCalendar": {
                    "@type": "ICalComponent",
                    "name": "vevent",
                    "convertedProperties": {
                        "duration": { "@type": "ICalProperty", "name": "dtend" },
                    },
                    "properties": [["x-foo", {}, "unknown", "bar"]],
                    "components": [["x-thing", [], []]],
                },
                "participants": {
                    "1": {
                        "@type": "Participant",
                        "iCalendar": { "properties": [["x-bar", {}, "text", "1"]] },
                    },
                },
                "recurrenceOverrides/2026-10-08T09:00:00/iCalendar": null,
            }))
            .unwrap(),
        );

        let lost = patch_members_strip(&mut patch);
        let expected = [
            "`X-BAR`",
            "`X-FOO`",
            "`X-THING`",
            "the `DTEND` form of `duration`",
        ];
        assert_eq!(expected, *lost);
        assert_eq!(
            json!({ "title": "Daily", "participants": { "1": { "@type": "Participant" } } }),
            serde_json::to_value(&patch).unwrap()
        );
    }

    #[test]
    fn only_a_refusal_of_the_member_alone_lets_a_write_go_again() {
        let alone = |names: &[&str]| {
            let names = Vec::from_iter(names.iter().map(|name| String::from(*name)));
            names_member_alone(&names)
        };
        assert!(alone(&["iCalendar", "participants/1/iCalendar"]));
        assert!(!alone(&["iCalendar", "title"]));
        assert!(!alone(&["iCalendarish"]));
        assert!(!alone(&[]));
    }

    #[test]
    fn a_zone_is_written_by_its_iana_id_and_a_custom_one_refused() {
        let series = |tzid: &str| {
            format!(
                "BEGIN:VTIMEZONE\r\nTZID:{tzid}\r\nBEGIN:STANDARD\r\n\
                 DTSTART:19700101T000000\r\nTZOFFSETFROM:+0300\r\nTZOFFSETTO:+0300\r\n\
                 END:STANDARD\r\nEND:VTIMEZONE\r\n\
                 BEGIN:VEVENT\r\nUID:z\r\nDTSTAMP:20261001T000000Z\r\n\
                 DTSTART;TZID={tzid}:20261001T090000\r\nDURATION:PT1H\r\n\
                 RRULE:FREQ=WEEKLY\r\nSUMMARY:Zoned\r\nEND:VEVENT\r\n\
                 BEGIN:VEVENT\r\nUID:z\r\nDTSTAMP:20261001T000000Z\r\n\
                 RECURRENCE-ID;TZID={tzid}:20261008T090000\r\n\
                 DTSTART;TZID={tzid}:20261008T100000\r\nDURATION:PT1H\r\n\
                 SUMMARY:Zoned later\r\nEND:VEVENT\r\n"
            )
        };

        let contents = format!("{HEAD}{}{TAIL}", series("Europe/Istanbul"));
        let event = to_event(contents.as_bytes()).unwrap();
        assert_eq!("Europe/Istanbul", event.event["timeZone"]);
        let overrides = event.event["recurrenceOverrides"].as_object().unwrap();
        assert_eq!(1, overrides.len(), "{overrides:?}");

        assert_eq!(
            "The jmap backend names a zone by its IANA id and cannot store the definition of \
             `Custom/Zone`, which would move the event: give its times in an IANA zone or in UTC",
            refusal(&series("Custom/Zone")).text
        );
    }
}
