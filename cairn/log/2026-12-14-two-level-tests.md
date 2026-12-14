---
cairn: log
change: two-level-tests
landed: 2026-12-14
---

# Two levels of tests

io-jmap tests on two levels (GUIDELINES tests-002, owner rulings of 2026-12-14). The change stays active for three owner questions; this entry logs what landed.

The 81 pure tests of tests/ moved into the test modules of the files they test (72 as they were, 9 rewritten on values built directly: the `UnexpectedRedirect` redactions, `jmap_session_redirect`, the calendar event round trip, `JmapClientState::context`, `JmapClientError::http_send_error`); `the_standard_set_errors_are_typed` became one test per error type. The 147 tests driving a coroutine by hand stay in tests/ over tests/scripted/mod.rs, the crate's one hand driver; tests/logs.rs and tests/alloc.rs stay alone in their binaries.

The session policy closing the Event Sources dropped unclosed is the pure `jmap_event_source_take_dropped` (src/rfc8620/event_source/subscribe.rs), unit tested; `JmapClientState::close_dropped_sources` calls it then closes each stream, as before.

23 tests duplicating io-http's or io-jmap's own were deleted (cairn/changes/two-level-tests/tasks.md names each cover). The scripted net module (tests/scripted/net.rs) and its blocking catalogue, and io-http's layer over canned bytes (`layered`), are gone; the async catalogue's `Send` check keeps a trimmed fake in tests/net/mod.rs until an async net host exists (owner question). Four redirect tests wait on the owner's redirect split.

The live flow (Stalwart, Fastmail) grew: Stalwart reads its session through `/.well-known/jmap`, and both run `Mailbox/changes`, a raw `Mailbox/get`, `Email/parse`, a blob download compared with the upload and `Email/changes`. Every inline-qualified macro path (`io_free::app!`, `app_async!`, `run_traits!`) is `use`d, doctests included. The `ical-rs` dev-dependency is dropped.

Tests: 243 passed with all features (263 before), 225 with the defaults, 2 live tests ignored in both.

Capabilities moved: testing.
