---
cairn: tasks
change: two-level-tests
---

# Tasks

Carried out on 2026-12-14 under rulings 1 to 11 of io-free cairn/changes/family-two-level-tests (Q6 ruled by ruling 10: the H tests stay in tests/ over tests/scripted/mod.rs; the D timing ruled by the run's addendum: a covering test checked in the other repository's working tree now, listed below).

- [x] Owner rulings: Q6 (ruling 10), D timing (addendum); left open: question 3 (async net host), question 4 (Fastmail writes), question 5 (redirect split)
- [x] Record the test count per binary before the work, default and all features (all features: lib 1, rfc8620 142, rfc8621 60, calendars 29, rfc9610 16, client 13, logs 1, alloc 1, fastmail 0 + 1 ignored, stalwart 0 + 1 ignored, common 0, doctests 50; default: calendars 21, rfc9610 6, the rest the same)
- [x] delta.md: "Public-API tests live in tests/" REMOVED, "Tests on two levels" ADDED, folded into spec/testing.md
- [x] U: the 72 pure tests moved as they are into the test modules of the files they test (`ical` and `vcard` gated with their modules)
- [x] U: the 9 others rewritten (the four `UnexpectedRedirect` redaction tests on errors built directly, `jmap_session_redirect` on built `HttpRedirect`s, `calendar_event_get_round_trips` on a built event, `JmapClientState::context`, the two `http_send_error` tests on errors built through `From`); `the_standard_set_errors_are_typed` split into one test per error type (email set, copy, import, mailbox set)
- [x] P: `jmap_event_source_take_dropped(&mut Vec<JmapEventSourceLease>) -> Vec<HttpStream>` in src/rfc8620/event_source/subscribe.rs (not a `JmapClientState` method: a lease is built only there, its fields private to that module, so its unit test lives there), called by `close_dropped_sources`, which closes each stream; unit test `dropped_sources_are_taken_ended_ones_forgotten`
- [x] D: 23 of 27 deleted, each covering test checked (below)
- [ ] D (question 5): `session_get::host_following_another_origin_with_auth_sends_the_credential`, `session_get::host_following_another_origin_without_auth_drops_the_credential`, `blob_download::host_following_another_origin_without_auth_drops_the_credential`, `blob_download::every_redirect_status_is_followed` kept as H until the owner rules the redirect split
- [ ] F (question 3): `commands_run_as_send_futures` kept on its fake, moved with it to tests/net/mod.rs (trimmed to 98 lines: replies and connection numbers, no log), tests/client.rs holding it alone
- [x] Fake: tests/scripted/net.rs (132 lines) deleted with the `blocking` catalogue and every wrapper of tests/client.rs (`session_get`, `redirect`, `mailboxes`, `events_with_a_ping`, `state_with_session`, `session`, the `IO` token); `layered` (48 lines) deleted from tests/scripted/mod.rs, left without user
- [x] H (147 after the D rows, 4 of them kept by question 5 among them): stay in tests/ over tests/scripted/mod.rs (ruling 10)
- [x] G: tests/logs.rs and tests/alloc.rs alone in their binaries, unchanged
- [x] Integration (ruling 8), written into the flow of tests/common.rs, compiled, not run here (the Stalwart image is not local, the container needs the network; Fastmail runs in CI only): Stalwart starts from the base URL through `/.well-known/jmap` (Fastmail keeps the direct session URL), `Mailbox/changes` after the rename, a raw `Mailbox/get` through `jmap_raw`, `Email/parse` of the uploaded blob, `jmap_blob_download` of the imported blob compared byte for byte, `Email/changes` after the keyword set
- [ ] Integration left: the Event Source, `*/queryChanges` (no `JmapRun` command wraps them), `Email/copy` (a second Stalwart account to provision), identities, submissions and vacation response (Stalwart only until question 4), contacts and calendars (Stalwart's JMAP for them in v0.16 to check), push subscriptions (a CI callback), the async catalogue (question 3)
- [x] Cargo.toml: the `ical-rs` dev-dependency dropped (the `ical` tests run on the optional dependency); the `common` entry kept, or cargo's auto-discovery would build tests/common.rs without `required-features`
- [x] README, src/lib.rs header and AGENTS.md: nothing names where the tests live
- [x] Inline-qualified macro paths: `io_free::app!` in 41 doctests, both examples, README and tests/common.rs, `io_free::run_traits!` in src/client.rs, `io_free::app_async!` in tests/client.rs, now `use`d (GUIDELINES crate-004)
- [x] Gate: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` (default and all features), `cargo test` (default and all features; `--no-default-features --lib` too), `cargo deny check`, cairn/verify.sh; counts after below
- [x] Fold the delta into spec/testing.md, log cairn/log/2026-12-14-two-level-tests.md
- [ ] Archive once questions 3, 4 and 5 are ruled

## D covers

| Row | Covering repository | Covering test |
|---|---|---|
| rfc8620 `session_get_200` | io-jmap | tests/rfc8620.rs `session_get::success_returns_ok` |
| rfc8620 `session_get_401` | io-jmap | tests/rfc8620.rs `session_get::http_error_returns_status` |
| rfc8620 `session_get_invalid_json` | io-jmap | tests/rfc8620.rs `session_get::invalid_json_returns_parse_error` |
| rfc8620 `session_get_redirect` | io-jmap | tests/rfc8620.rs `session_get::redirect_yields_redirect` |
| `session_get::request_host_keeps_the_port` | io-http | tests/messages.rs `host_keeps_non_default_port` |
| `session_get::layer_answers_the_decision_with_the_proposal` | io-http | tests/layer.rs `redirect_decide_answered_with_the_proposal`, `redirect_followed_as_proposed_through_the_layer` |
| `send::request_host_keeps_the_port` | io-http | tests/messages.rs `host_keeps_non_default_port` |
| `blob_upload::request_host_keeps_the_port` | io-http | tests/messages.rs `host_keeps_non_default_port` |
| `blob_download::a_chain_of_redirects_reads_the_bound_at_most` | io-jmap, io-http | tests/rfc8620.rs `blob_download::a_redirect_body_counts_against_the_bound`; io-http tests/rfc1945.rs `err_on_content_length_over_limit` |
| `blob_download::layer_answers_the_decision_with_the_proposal` | io-http | tests/layer.rs `redirect_decide_answered_with_the_proposal`, `redirect_followed_as_proposed_through_the_layer` |
| `blob_download::blob_over_max_len_fails` | io-jmap, io-http | tests/rfc8620.rs `blob_download::a_followed_redirect_keeps_the_bound`; io-http tests/rfc1945.rs `err_on_content_length_over_limit` |
| `blob_download::request_host_keeps_the_port` | io-http | tests/messages.rs `host_keeps_non_default_port` |
| `event_source_subscribe::request_host_keeps_the_port` | io-http | tests/messages.rs `host_keeps_non_default_port` |
| `event_source_subscribe::authorization_with_cr_lf_returns_invalid_request` | io-http | tests/layer.rs `invalid_request_opens_no_connection` |
| `event_source_subscribe::streaming_head_leftover_is_chunk_decoded` | io-http | tests/sse.rs `reading_gives_the_event_then_nothing`, `reading_goes_on_across_body_pieces` (head and chunked body in one read, streamed through the layer); tests/alloc.rs `streamed_body_never_held_whole` (chunked case, the first read carrying the head and the chunk size). All three fail when the bytes past the head skip the chunk decoder (mutation run 2026-12-14) |
| `event_source_subscribe::chunk_over_a_mebibyte_streams_in_pieces` | io-http, io-jmap | io-http tests/rfc9112.rs `chunk_larger_than_a_read_comes_in_pieces`; tests/rfc8620.rs `event_source_subscribe::chunk_of_small_frames_over_max_frame_len_streams_every_frame` |
| client `session_get_follows_a_same_origin_redirect` | io-jmap, io-http | tests/rfc8620.rs `session_get::same_origin_redirect_is_followed_with_the_credential`; io-http tests/layer.rs `redirect_followed_as_proposed_through_the_layer` |
| client `session_get_refuses_a_cross_origin_redirect` | io-jmap, io-http | tests/rfc8620.rs `session_get::redirect_yields_redirect`; io-http tests/layer.rs `redirect_decide_answered_with_the_proposal` |
| client `session_get_follows_a_redirect_closing_the_connection` | io-http | src/layer.rs `keep_keeps_one_connection_per_origin_while_the_server_allows_it` |
| client `session_get_stops_after_five_redirects` | io-jmap | tests/rfc8620.rs `session_get::sixth_redirect_is_refused` |
| client `requests_share_one_connection_per_origin` | io-http, io-jmap | src/layer.rs `take_idle_lends_the_connection_of_its_origin_only`, `probe_verdict_finds_alive_only_what_is_silent`, `origin_tells_scheme_host_port_and_profile_apart`; tests/layer.rs `reuse_probe_asks_a_zero_timeout`; the Fastmail live flow (its upload host) |
| client `blob_download_follows_a_redirect_on_its_origin_only` | io-jmap, io-http | tests/rfc8620.rs `blob_download::same_origin_redirect_is_followed_with_the_credential`, `blob_download::redirect_yields_redirect`; io-http tests/layer.rs `redirect_followed_as_proposed_through_the_layer` |
| client `pings_hand_control_back` | io-jmap | tests/rfc8620.rs `event_source_subscribe::ping_hands_control_back` |

## Counts after

All features: lib 86 (1 + 81 U + 3 from the split + 1 P), rfc8620 97, rfc8621 44, calendars 12, rfc9610 1, client 1, logs 1, alloc 1, fastmail 0 + 1 ignored, stalwart 0 + 1 ignored, common 0, doctests 50. Default: lib 68 (the `ical` and `vcard` tests off), the binaries the same. Before 263 run, after 243: 23 D deleted, 1 P test replaced by its unit test, the split adding 3. Moves: 81 U from tests/ to src/.
