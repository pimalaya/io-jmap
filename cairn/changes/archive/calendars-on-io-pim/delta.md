---
cairn: delta
change: calendars-on-io-pim
---

# Delta

Into cairn/spec/pim.md, but the second modified requirement, in cairn/spec/testing.md.

## ADDED Requirements

### Requirement: The calendars of the account behind `ical`
With the `pim` and `ical` features, `JmapPimConfig` SHALL serve io-pim's calendar and event capabilities (draft-ietf-jmap-calendars) on the session the mail is served on, `CAPABILITIES` stating each: the id of a calendar created is the server's, events alone are written, one `UID` a document, a version is compared before the write and not by the server, and no scheduling message is asked for, the `send_updates` of a write not being read. Without `ical` it SHALL implement the same traits, each refused as `unsupported`, and state none of them. It SHALL serve no event search in either case.

#### Scenario: A build without `ical`
- GIVEN io-jmap built with `pim` alone
- WHEN `event_list` runs
- THEN it fails coded `unsupported` and no request is sent

### Requirement: A session without calendars is refused first
`pim::jmap_pim_calendars_check` SHALL refuse a session that does not advertise `urn:ietf:params:jmap:calendars` or names no account for it, coded `backend`, in the words Calendula 1.0.0 refuses one with when it opens. Every calendar capability SHALL run it before anything else, contents given included.

#### Scenario: A mail account
- GIVEN a session advertising mail alone
- WHEN `event_add` runs with contents that are no iCalendar
- THEN it fails naming `urn:ietf:params:jmap:calendars`, and no request is sent

### Requirement: Calendars
`calendar_list` SHALL give the Calendars in the server's order, the id standing for a missing or empty name, an empty description or colour being none, the default one by `isDefault`. `calendar_create` SHALL fail coded `permission-denied` before any request when the calendars capability of the account states `mayCreateCalendar: false`. `calendar_update` SHALL send the fields given alone, a null for one cleared, and nothing without any. `calendar_delete` SHALL destroy the Calendar with `onDestroyRemoveEvents`.

#### Scenario: A colour cleared
- GIVEN an update of `k1` clearing its colour alone
- WHEN `calendar_update` runs
- THEN the `Calendar/set` patches `k1` with `{"color": null}`

### Requirement: Events are listed by page or by window
`event_list` SHALL query the events of the calendar (`inCalendar`) by start then by `UID`, a series being one. A window SHALL go as `after` and `before`, its instants in UTC without a designator, the end excluded, with no limit; a page SHALL ask one event more than it holds, which tells that others follow; the events of a `UID` SHALL be every one of the calendar, the caller keeping those it wants. A query answered short SHALL be followed, from the events held, until the page is full, a query lists nothing, or the total is reached or missing. An event that does not convert SHALL be an error of the page coded `event-unreadable`, holding no place in it. A kind other than an event, and a page of none, SHALL ask nothing. A listing whose query fails or finds nothing SHALL read the calendar: one not held fails coded `calendar-not-found`, the refusal of the query its cause, and one held gives the empty listing or the refusal.

#### Scenario: A day in a zone
- GIVEN a window from `2026-09-30T22:00:00Z` to `2026-10-02T22:00:00Z`
- WHEN `event_list` runs
- THEN the filter is `after` `2026-09-30T22:00:00` and `before` `2026-10-02T22:00:00`, without a limit

#### Scenario: An event without an id amid a page of 2
- GIVEN a query answering an event, one without an id, then another, of 9
- WHEN `event_list` runs
- THEN the page holds two events and one error, and says that nothing follows

### Requirement: An event acts within the calendar named
A CalendarEvent SHALL be read as an iCalendar (`JmapCalendarEvent::to_ical`), a series as its master and its overrides, and only when its `calendarIds` hold the calendar named; `event_get`, `event_update` and `event_delete` SHALL otherwise fail coded `event-not-found`, nothing written. `event_update` SHALL patch the event read just before with what the document changes, never its `uid` nor the JMAP envelope, and send nothing for an empty patch. `event_delete` SHALL read `calendarIds` alone unless given a version. A document SHALL be refused before any request when it does not parse, carries no `VEVENT`, holds anything but one JSCalendar event, or names a zone the time zone database does not know.

#### Scenario: A to-do
- GIVEN a document holding a `VTODO`
- WHEN `event_add` runs
- THEN it fails, its text ending `carry no VEVENT but VTODO`, and no request is sent

### Requirement: The version of an event is the digest of its JSON
The version of an event SHALL be the BLAKE3 digest, in lowercase hex, of the JSON serde_json writes for its `JmapCalendarEvent`. It is the one Calendula 1.0.0 prints: a version saved from it SHALL still match. An update or a delete given a version SHALL compare it, as it is given, with the version of the event read just before, and fail coded `precondition-failed` with nothing written when they differ; a write landing between that read and the write is not caught.

#### Scenario: A version saved from Calendula 1.0.0
- GIVEN the event `{"id":"e1","calendarIds":{"k1":true},"@type":"Event","version":"2.0","uid":"u1","title":"Standup","start":"2026-10-01T09:00:00","duration":"PT30M","updated":"2026-10-01T00:00:00Z"}`, its members in any order
- WHEN it is read
- THEN its version is `b7709ae3c412df33b3e5d604a5cac569834bcb1aaab892394cf5e773b7f118c5`

### Requirement: An event write refused for the `iCalendar` member goes without it
An event add or update refused with every property it names going through an `iCalendar` member, where the conversion keeps what JSCalendar has no place for, SHALL be sent again once without that member at any depth, an update whose patch held nothing else sending nothing. It SHALL give `PimNote::MemberRefused`, on the output or on the error that ends the write, naming what the member held: a property or a component by its iCalendar name in backticks, a property JSCalendar has in another form as ``the `DTEND` form of `duration` ``. Any other refusal, or a second one, SHALL fail the write, worded as a refused collection or item write, coded `event-invalid` when the server answers `invalidProperties`; one of an update or a delete answered `notFound` SHALL be an event not found with that refusal as its cause.

#### Scenario: A server refusing the member
- GIVEN an event carrying `X-FOO` and a server refusing `iCalendar`, as Fastmail does
- WHEN `event_add` runs
- THEN a second create without the member is sent, and the note names `` `X-FOO` ``

## MODIFIED Requirements

### Requirement: Each domain asks for its own account when called
`session_open` SHALL require none of the mail, contacts and calendars capabilities of the session resource. A capability SHALL look the account of its own domain up when it runs, and fail before any request when the session names none.

#### Scenario: An account without mail
- GIVEN a session resource naming an account for `urn:ietf:params:jmap:contacts` alone
- WHEN the session opens, then `addressbook_list` and `mailbox_list` run
- THEN the address books are listed, and `mailbox_list` fails with no request sent

### Requirement: Tests on two levels
A unit test SHALL live in src/, in the `#[cfg(test)] mod tests` closing the file of the item it tests, and touch no network: a pure function, a type's serde or `Display`, an error built directly, a decision lifted out of a coroutine or the client state. A test driving a coroutine of the public API by hand (each request of `Http` answered in process with a canned reply, no socket, no catalogue, no peer) SHALL live in tests/, grouped by topic into a few binaries (rfc8620, rfc8621, rfc9610, calendars), one inline module per coroutine or type, sharing the one hand driver of tests/scripted/mod.rs. A test installing a process-global instrument (tests/logs.rs, a capturing `log::set_logger`; tests/alloc.rs, a counting `#[global_allocator]`) SHALL live alone in its binary and drive by hand. The integration flow (tests/common.rs, run by tests/stalwart.rs on the Stalwart container of tests/stalwart.sh and by tests/fastmail.rs on the Fastmail test account, ignored, run by CI) SHALL run the commands of `JmapRun` on an `app!` over io-net-std and io-env-std. The io-pim flow (tests/pim.rs, behind the `pim` feature, the same two servers, ignored, run by CI) SHALL run every capability of `JmapPimConfig` through io-pim's `PimRun` on an `app!` over io-net-std, io-env-std and io-process-std: the mailbox capabilities, a message added, listed, read, flagged, searched, copied, deleted and moved, a submission to the account itself found in the sent mailbox and delivered to the inbox, and the vacation response set then restored (required on Stalwart, skipped on Fastmail, whose CI token does not carry its scope), each scratch item removed, a scratch mailbox an earlier run left removed once an hour old. With the `vcard` feature beside it, the contact flow (tests/contacts/mod.rs, run by the same binary) SHALL run every contact capability in an address book it creates and deletes on Stalwart, in the default one on Fastmail, which refuses the creation, and SHALL be skipped there when the token does not reach the contacts. With the `ical` feature beside it, the calendar flow (tests/events/mod.rs, run by the same binary) SHALL run every calendar capability in a calendar it creates and deletes, and SHALL be skipped on Fastmail when the token does not reach the calendars or may not create one. No net module standing in for a server SHALL be mounted in a test catalogue, but tests/net/mod.rs for `commands_run_as_send_futures` (tests/client.rs) until an async net host serves `ServeAsync<Net, _>` (owner question). No item SHALL be made public for a test, and production code SHALL hold no test code.

#### Scenario: A test needing a private type
- GIVEN the test of `onSuccessUpdateEmail`, which serialises the private `EmailSubmissionSetRequest`
- WHEN the tests are sorted
- THEN it stays in src/rfc8621/email_submission/set.rs

#### Scenario: A session policy
- GIVEN the client state closing the streams of the Event Sources dropped unclosed
- WHEN it is tested
- THEN the choice of which leases to forget and which streams to close is the pure `jmap_event_source_take_dropped`, unit tested in src/rfc8620/event_source/subscribe.rs, not a run on a fake network
