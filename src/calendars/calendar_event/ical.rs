//! # iCalendar conversion
//!
//! Converts a decoded iCalendar object (RFC 5545) to the CalendarEvent of
//! draft-ietf-jmap-calendars, through the ical-rs JSCalendar mapping.
//!
//! The draft builds on JSCalendar 2.0 (draft-ietf-calext-jscalendarbis), so
//! the object is converted at that version. The update patch between two
//! converted events is [`JmapCalendarEventPatch::diff`].
//!
//! [`JmapCalendarEventPatch::diff`]: crate::calendars::calendar_event::set::JmapCalendarEventPatch::diff

use core::{error::Error, fmt};

use alloc::string::{String, ToString};

use ical::{
    component::IcalComponent, ical::Ical, jscalendar::IcalJscalendarVersion, prop::IcalPropKind,
};
use serde_json::Value;

use crate::calendars::calendar_event::JmapCalendarEvent;

impl JmapCalendarEvent {
    /// Converts a calendar object to the event of its one JSCalendar 2.0
    /// entry, with no id and no calendar.
    ///
    /// Overrides fold into `recurrenceOverrides`, an `EXDATE` an `excluded`
    /// one, and the entry's `method` is dropped, a stored event carrying none.
    /// The entry takes the Group's `version`, a stored event being a
    /// top-level JSCalendar object.
    /// The caller parses the object, bounding its nesting depth when untrusted.
    pub fn from_ical(calendar: &Ical<'_>) -> Result<Self, JmapCalendarEventIcalError> {
        let rules = |component: &IcalComponent| {
            component
                .props
                .iter()
                .filter(|prop| prop.name == IcalPropKind::RRule.into())
                .count()
        };
        if calendar
            .components
            .iter()
            .any(|component| rules(component) > 1)
        {
            return Err(JmapCalendarEventIcalError::RecurrenceRules);
        }

        let (version, mut entries) = match calendar.to_jscalendar_as(IcalJscalendarVersion::V2_0) {
            Value::Object(mut group) => (group.remove("version"), group.remove("entries")),
            _ => (None, None),
        };
        let entry = match entries.as_mut() {
            Some(Value::Array(entries)) if entries.len() == 1 => entries.pop(),
            _ => None,
        };
        let Some(Value::Object(mut event)) = entry else {
            return Err(JmapCalendarEventIcalError::NotOneEvent);
        };

        // NOTE: 2.0 states the calendar's `METHOD` on each entry, but the
        // draft has a stored event carry none, a server refusing one as
        // invalid; it belongs to a scheduling message.
        event.remove("method");

        if let Some(version) = version {
            event.insert("version".into(), version);
        }

        Ok(Self {
            event,
            ..Default::default()
        })
    }

    /// Converts the event's JSCalendar properties to an iCalendar object.
    ///
    /// The JMAP properties (`id`, `calendarIds`, the draft and origin
    /// flags, `utcStart` and `utcEnd`) are not part of the event, and stay
    /// out of the object.
    pub fn to_ical(&self) -> Result<String, JmapCalendarEventIcalError> {
        let event = Value::Object(self.event.clone());
        let calendar =
            Ical::from_jscalendar(&event).map_err(|_| JmapCalendarEventIcalError::NotOneEvent)?;
        Ok(calendar.to_string())
    }
}

/// A calendar object that cannot become a CalendarEvent.
#[derive(Debug)]
pub enum JmapCalendarEventIcalError {
    /// A component holds several `RRULE`s, JSCalendar 2.0 holding one.
    ///
    /// A second rule would ride the escape hatch, which Stalwart 0.16 drops.
    RecurrenceRules,
    /// The object converts to no entry, or to several.
    NotOneEvent,
}

impl fmt::Display for JmapCalendarEventIcalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RecurrenceRules => {
                f.write_str("A JMAP event holds one recurrence rule, not several")
            }
            Self::NotOneEvent => f.write_str("The calendar object is not one JMAP event"),
        }
    }
}

impl Error for JmapCalendarEventIcalError {}
