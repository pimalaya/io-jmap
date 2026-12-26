//! # Calendar events
//!
//! JMAP for Calendars: CalendarEvent (draft-ietf-jmap-calendars-27).

use alloc::{collections::BTreeMap, string::String};

use serde::{Deserialize, Serialize};

#[cfg(feature = "client")]
pub mod changes;
#[cfg(feature = "client")]
pub mod get;
#[cfg(feature = "ical")]
pub mod ical;
#[cfg(feature = "client")]
pub mod query;
#[cfg(feature = "client")]
pub mod set;

/// A JMAP CalendarEvent object (draft-ietf-jmap-calendars): a JSCalendar
/// Event or Task (RFC 8984) extended with the JMAP properties below.
///
/// The JSCalendar payload is kept as raw JSON in
/// [`JmapCalendarEvent::event`], converted from iCalendar (RFC 5545) by the
/// `ical` feature. The draft-defined JSCalendar extensions stay in there
/// too, `mayInviteSelf` and `hideAttendees` being event content.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapCalendarEvent {
    /// The id of the CalendarEvent (immutable; server-set); may differ
    /// from the JSCalendar `uid`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The id of the event this one is an alternative instance of, for
    /// the events a server splits out of a recurring series; `None` for
    /// a standalone event or the series itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_event_id: Option<String>,
    /// The set of Calendar ids this event belongs to; an event belongs
    /// to at least one Calendar at all times.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub calendar_ids: BTreeMap<String, bool>,
    /// Whether the event is a draft the user has not finished editing;
    /// only ever true before the first non-draft update.
    #[serde(default)]
    pub is_draft: bool,
    /// Whether this account is the origin of the event, as opposed to a
    /// copy received through scheduling (server-set, so never serialized:
    /// a create must not carry it, RFC 8620 §5.3).
    #[serde(default, skip_serializing)]
    pub is_origin: bool,
    /// The event's start in UTC, computed by the server so a client can
    /// sort without expanding recurrence itself; fetch-time only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utc_start: Option<String>,
    /// The event's end in UTC, computed the same way as
    /// [`JmapCalendarEvent::utc_start`]; fetch-time only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utc_end: Option<String>,
    /// The JSCalendar Event or Task properties (RFC 8984), kept as raw
    /// JSON.
    #[serde(flatten)]
    pub event: serde_json::Map<String, serde_json::Value>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::calendars::calendar_event::JmapCalendarEvent;

    #[test]
    fn calendar_event_get_round_trips() {
        let entry = json!({
            "id": "ev1",
            "calendarIds": {"cal1": true},
            "@type": "Event",
            "uid": "abc-123",
            "title": "Standup",
        });
        let event: JmapCalendarEvent = serde_json::from_value(entry).unwrap();

        let json = serde_json::to_string(&event).unwrap();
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
}
