---
cairn: log
change: calendars-on-io-pim
landed: 2026-12-21
---

# The calendars served on io-pim's contract

`JmapPimConfig` serves io-pim's calendar and event capabilities with the `ical` feature, on the session the mail and the contacts use, as Calendula 1.0.0 did in its own adapter: same requests, pages, windows, texts, codes and event versions (the BLAKE3 digest of the event, checked against two values the Calendula 1.0.0 binary printed). Without `ical` the traits are implemented and refuse. A session without calendars is refused by the first calendar capability called, or by an application calling `jmap_pim_calendars_check` once it is open.

A write refused for the `iCalendar` member goes again once without it, as before, and says so in `PimNote::MemberRefused` in place of a log line. `pim` turns on the `tzdb` feature of ical-rs, now required at 0.7.3, the version Calendula 1.0.0 shipped.

`Calendar/set` and `CalendarEvent/set` errors now implement `JmapSetItemError`. The calendar flow of tests/pim.rs passed on Stalwart 0.16, which takes the `iCalendar` member and drops it without a word, so that a property JSCalendar has no place for is lost there unsaid; the Fastmail case is compiled and has not run.

Capabilities moved: pim, testing.
