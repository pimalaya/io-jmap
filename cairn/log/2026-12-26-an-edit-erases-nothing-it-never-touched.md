---
cairn: log
change: an-edit-erases-nothing-it-never-touched
landed: 2026-12-26
---

# An edit erases nothing it never touched

`event_update` compares the document it is given with the event it reads, so whatever the conversion to iCalendar and back loses reads as a removal and goes out in the patch. The audit before the merge found two such losses, and reading random events both ways showed a class of them: every member of a participant, place, link or alarm its line does not tell, a whole participant when the organizer was not the first one, and the date of an override naming no `start`.

- The conversion is repaired in ical-rs (its log of 2026-12-26, `nothing-dropped-inside-an-event`), read from git until it is released.
- `JmapCalendarEventPatch::diff` takes an override naming its recurrence id as its `start` as the same as one naming none: Stalwart returns the second, ical-rs writes the first.

`what_no_line_tells_is_no_change` reads a series holding all of these and expects an empty patch, then a patch of the title alone once the title is edited. It fails on ical-rs 0.7.3.

Capabilities touched: calendars, pim.
