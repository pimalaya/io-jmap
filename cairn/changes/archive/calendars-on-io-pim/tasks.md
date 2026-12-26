---
cairn: tasks
change: calendars-on-io-pim
---

# Tasks

- [x] src/pim/jscalendar.rs: the document of a write as an event or a patch, the `iCalendar` member
- [x] src/pim/calendar.rs: the ten calendar traits, empty without `ical`
- [x] `jmap_pim_calendars_check`, public and run first by each capability
- [x] `JmapSetItemError` on the set errors of Calendar and CalendarEvent
- [x] Unit tests by hand, the version against two fixed digests of Calendula 1.0.0
- [x] Calendar flow in tests/pim.rs, run on Stalwart 0.16; the Fastmail case compiled only
- [x] Spec folded, log written
- [ ] First CI run of the Fastmail case, whose token may lack the calendars scope
