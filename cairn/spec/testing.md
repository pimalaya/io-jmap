---
cairn: spec
capability: testing
status: current
---

# Testing

Where the tests live and what hosts they run on.

### Requirement: Public-API tests live in tests/
src/ SHALL hold only unit tests of private items; a test going through the public API SHALL live in tests/, grouped by topic into a few binaries (rfc8620, rfc8621, rfc9610, calendars, client), one inline module per coroutine or type. The scripted host, answering each request of `Http` with the next canned reply, and io-http's layer over canned bytes (`layered`) SHALL live in tests/scripted/mod.rs, and the net module standing in for the servers in a test catalogue in tests/scripted/net.rs, shared by the test binaries; a scripted module SHALL match io-net's network requests with a fallback arm, the group growing. The live flows (tests/stalwart.rs, tests/fastmail.rs, ignored, run by CI) SHALL run on an `app!` over the net module of io-net-std. No item SHALL be made public for a test.

#### Scenario: A test needing a private type
- GIVEN the test of `onSuccessUpdateEmail`, which serialises the private `EmailSubmissionSetRequest`
- WHEN the tests are sorted
- THEN it stays in src/rfc8621/email_submission/set.rs
