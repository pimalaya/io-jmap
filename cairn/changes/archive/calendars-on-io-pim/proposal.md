---
cairn: change
id: calendars-on-io-pim
status: landed
created: 2026-12-21
---

# Calendars on io-pim

## Why

Calendula moves onto io-pim's endpoints (its cairn, changes/on-endpoints). `JmapPimConfig` serves the mail and the contacts, and Calendula's JMAP adapter still lives in the application.

## What

The calendar capabilities on the same `JmapPimConfig` and the same session, behind `pim` and `ical`, doing what Calendula 1.0.0 does over JMAP: the same requests in the same order, the same pages, windows, texts, codes and versions.

## Decisions

- **The calendars capability is checked first by every calendar capability,** in the words Calendula 1.0.0 gives when it opens its session: one session serves several domains, so opening it cannot refuse. `jmap_pim_calendars_check` is public, for an application that refuses as early.
- **The traits are implemented without `ical`,** empty, so an enum of endpoints compiles in every build.
- **`pim` turns ical-rs's `tzdb` on** when `ical` is there: the end of a zoned series and the refusal of a zone the database does not know need it. `ical` alone is unchanged.
- **A write refused for the `iCalendar` member goes again once without it,** and says so in `PimNote::MemberRefused`, where Calendula 1.0.0 logged a warning. The entries of `lost` are worded as it worded them.
- **`send_updates` is not read:** no scheduling message is asked for, which `CAPABILITIES` states.

## Bugs of Calendula 1.0.0 kept

- An event that does not convert holds no place in its page: the page may say that nothing follows when something does.
- A listing goes on from the events held, not from the places read: an event the query found and its get did not makes the next query read one again, and a server answering only such events under a larger total is asked without end.
- A delete destroys the event in every calendar holding it, not in the one named alone.
- ical-rs 0.7.3 writes an override that gives no `start` at the start of the series, not at its own, and drops the `attendee` role of a participant, so that writing a document back unedited patches `participants`.
