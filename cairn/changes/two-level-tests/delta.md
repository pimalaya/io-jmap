---
cairn: delta
change: two-level-tests
---

# Delta

## ADDED Requirements

### Requirement: Tests on two levels
A unit test SHALL live in src/, in the `#[cfg(test)] mod tests` closing the file of the item it tests, and touch no network: a pure function, a type's serde or `Display`, an error built directly, a decision lifted out of a coroutine or the client state. A test driving a coroutine of the public API by hand (each request of `Http` answered in process with a canned reply, no socket, no catalogue, no peer) SHALL live in tests/, grouped by topic into a few binaries (rfc8620, rfc8621, rfc9610, calendars), one inline module per coroutine or type, sharing the one hand driver of tests/scripted/mod.rs. A test installing a process-global instrument (tests/logs.rs, a capturing `log::set_logger`; tests/alloc.rs, a counting `#[global_allocator]`) SHALL live alone in its binary and drive by hand. The integration flow (tests/common.rs, run by tests/stalwart.rs on the Stalwart container of tests/stalwart.sh and by tests/fastmail.rs on the Fastmail test account, ignored, run by CI) SHALL run the commands of `JmapRun` on an `app!` over io-net-std and io-env-std. No net module standing in for a server SHALL be mounted in a test catalogue, but tests/net/mod.rs for `commands_run_as_send_futures` (tests/client.rs) until an async net host serves `ServeAsync<Net, _>` (owner question). No item SHALL be made public for a test, and production code SHALL hold no test code.

#### Scenario: A test needing a private type
- GIVEN the test of `onSuccessUpdateEmail`, which serialises the private `EmailSubmissionSetRequest`
- WHEN the tests are sorted
- THEN it stays in src/rfc8621/email_submission/set.rs

#### Scenario: A session policy
- GIVEN the client state closing the streams of the Event Sources dropped unclosed
- WHEN it is tested
- THEN the choice of which leases to forget and which streams to close is the pure `jmap_event_source_take_dropped`, unit tested in src/rfc8620/event_source/subscribe.rs, not a run on a fake network

## MODIFIED Requirements

## REMOVED Requirements

### Requirement: Public-API tests live in tests/
Replaced by "Tests on two levels": pure tests of the public API moved to src/, the scripted net module and io-http's layer over canned bytes (`layered`) are gone from tests/scripted/.
