---
cairn: spec
capability: testing
status: current
---

# Testing

Where the tests live and what hosts they run on.

### Requirement: Tests on two levels
A unit test SHALL live in src/, in the `#[cfg(test)] mod tests` closing the file of the item it tests, and touch no network: a pure function, a type's serde or `Display`, an error built directly, a decision lifted out of a coroutine or the client state. A test driving a coroutine of the public API by hand (each request of `Http` answered in process with a canned reply, no socket, no catalogue, no peer) SHALL live in tests/, grouped by topic into a few binaries (rfc8620, rfc8621, rfc9610, calendars), one inline module per coroutine or type, sharing the one hand driver of tests/scripted/mod.rs. A test installing a process-global instrument (tests/logs.rs, a capturing `log::set_logger`; tests/alloc.rs, a counting `#[global_allocator]`) SHALL live alone in its binary and drive by hand. The integration flow (tests/common.rs, run by tests/stalwart.rs on the Stalwart container of tests/stalwart.sh and by tests/fastmail.rs on the Fastmail test account, ignored, run by CI) SHALL run the commands of `JmapRun` on an `app!` over io-net-std and io-env-std. The io-pim flow (tests/pim.rs, behind the `pim` feature, the same two servers, ignored, run by CI) SHALL run every capability of `JmapPimConfig` through io-pim's `PimRun` on an `app!` over io-net-std, io-env-std and io-process-std: the mailbox capabilities, a message added, listed, read, flagged, searched, copied, deleted and moved, a submission to the account itself found in the sent mailbox and delivered to the inbox, and the vacation response set then restored (required on Stalwart, skipped on Fastmail, whose CI token does not carry its scope), each scratch item removed, a scratch mailbox an earlier run left removed once an hour old. On Stalwart alone, the same binary SHALL watch a scratch mailbox through io-pim's `watch` (`stalwart_watch`, the `app!` holding io-time-std and an events module too): each watch polled and ended by its first sleep, an arrival, a flag set and a removal read from a state the server reads no changes from, each from the cursor the previous watch left. With the `vcard` feature beside it, the contact flow (tests/contacts/mod.rs, run by the same binary) SHALL run every contact capability in an address book it creates and deletes on Stalwart, in the default one on Fastmail, which refuses the creation, and SHALL be skipped there when the token does not reach the contacts. With the `ical` feature beside it, the calendar flow (tests/events/mod.rs, run by the same binary) SHALL run every calendar capability in a calendar it creates and deletes, and SHALL be skipped on Fastmail when the token does not reach the calendars or may not create one. No net module standing in for a server SHALL be mounted in a test catalogue, but tests/net/mod.rs for `commands_run_as_send_futures` (tests/client.rs) until an async net host serves `ServeAsync<Net, _>` (owner question). No item SHALL be made public for a test, and production code SHALL hold no test code.

#### Scenario: A test needing a private type
- GIVEN the test of `onSuccessUpdateEmail`, which serialises the private `EmailSubmissionSetRequest`
- WHEN the tests are sorted
- THEN it stays in src/rfc8621/email_submission/set.rs

#### Scenario: A session policy
- GIVEN the client state closing the streams of the Event Sources dropped unclosed
- WHEN it is tested
- THEN the choice of which leases to forget and which streams to close is the pure `jmap_event_source_take_dropped`, unit tested in src/rfc8620/event_source/subscribe.rs, not a run on a fake network
