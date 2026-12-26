---
cairn: tasks
change: coroutine-v2
---

# Tasks

## A. Read and snapshot

- [x] Read io-free cairn/spec and core, io-http's spec (exchange, layer, std-client, sse), coroutine.rs, layer.rs, client.rs, sse/ and its change notes; io-imap's coroutine.rs, client.rs, script.rs and report; io-jmap's cairn/spec and src/
- [x] Snapshot master: 265 tests listed (216 unit and integration, 49 doc), clippy clean; CI runs `cargo test --all-features` plus the live Fastmail and Stalwart jobs

## B. Core

- [x] `jmap_send`, the one exchange (src/rfc8620/send.rs), with `jmap_method_args`, the crate-private `JmapCallError`, `jmap_call_error!`, `jmap_request_one` and `jmap_send_one`
- [x] The generic `jmap_get`, `jmap_set`, `jmap_changes`, `jmap_query`, `jmap_query_changes`, and the `_send` variants replacing `from_send`
- [x] `jmap_session_get` following same-origin redirects itself; `jmap_blob_upload`, `jmap_blob_download` (`max_len` as `max_body_len`); `jmap_push_subscription_get` and `_set`
- [x] The Event Source as `jmap_event_source_open`, `_next`, `_close` over the streaming requests and `SseFrameParser`

## C. The method folders

- [x] rfc8621/mailbox (reference), rfc8621/email, rfc8621/{thread,identity,email_submission,vacation_response}, rfc9610, calendars: 41 coroutines, one sub-agent per folder group on a copy of the tree, merged by the controller

## D. Client, tests, docs

- [x] `JmapClient`/`JmapClientAsync` written once by `jmap_client_methods!`, `JmapClientStd` over io-http's `HttpClientStd`; `JmapClientError`
- [x] TLS features and `vendored` removed; io-free, io-http and pimalaya-stream by git pins on `coroutine-v2`, deny.toml allowing them
- [x] Scripted hosts: src/script.rs (unit tests, plus `layered`, running a coroutine inside io-http's real layer over canned bytes) and tests/script/mod.rs (integration tests)
- [x] Every test of master kept under its name but two (below); tests for the new risks added (below)
- [x] Examples, lib.rs header, README, AGENTS.md, CHANGELOG

## Notes on master's tests

- Kept: 214 of 216 under their names, and the 49 module doc examples rewritten (50 now, the lib.rs header showing a host answering `HttpSend`). Assertions on yields became assertions on outputs and on the requests the scripted host received: `WantsWrite` bytes are the request's HTTP/1.1 serialisation (`to_http_11_vec`), a `WantsRedirect` is `UnexpectedRedirect(url)` (the `redirect_yields_redirect` tests keep their names), a constructor's `Err` is the coroutine failing with no request asked.
- Renamed: `chunk_over_max_chunk_len_returns_chunk_too_large` became `chunk_over_a_mebibyte_streams_in_pieces`: the chunk bound is gone with io-jmap's own chunk decoder, io-http decoding the body and handing it over in pieces; the test now checks a 1 MiB chunk streams every frame through the real layer. `session_get_refuses_a_redirect_closing_the_connection` became `session_get_follows_a_redirect_closing_the_connection`: the connection is the host's, which reopens it, so the refusal had no reason left (delta, "Session discovery follows a redirect that stays put").
- Added: `request_is_a_json_post_with_the_credential`, `host_failure_returns_send_error` (send.rs); `same_origin_redirect_is_followed_with_the_credential`, `sixth_redirect_is_refused` (session_get.rs); `stream_open_asks_an_unbounded_body`, `non_success_status_closes_the_stream`, `end_of_stream_mid_body_ends_the_frames`, `interrupted_read_fails_and_asks_nothing_more`, `closing_an_ended_stream_asks_nothing` (event source); `async_methods_are_send`, `a_method_before_the_session_fails_without_a_request` (client.rs); tests/client.rs `requests_share_one_connection_per_origin` (`JmapClientStd` on a real `NetHost` against two loopback servers). `blob_over_max_len_fails`, `authorization_with_cr_lf_returns_invalid_request` and `streaming_head_leftover_is_chunk_decoded` run through io-http's real layer over canned bytes.

## Fresh review fixes (2026-12-06)

Two fresh reviewers read the port; the controller confirmed their proofs and decided the fixes below. Each behaviour fix starts with a test failing on the code before it (the reviewers' proofs, ported under their names here).

- [x] 1. A ping hands control back: `jmap_event_source_next` gives `JmapEventSourceEvent::Change(frame)` or `Ping`, so that a std caller checks its own stop condition at the server's ping pace, as master's shutdown flag allowed. tests/client.rs `pings_hand_control_back` (reviewer A's `review_pings_hand_control_back`, failing before: blocked after the pings), unit test `ping_hands_control_back`.
- [x] 2. A source dropped unclosed is noticed: `JmapEventSource` is `#[must_use]`, its doc saying its connection stays busy until closed; `JmapClientStd` keeps a watch on the sources its `event_source_open` gave (a flag shared with the source) and closes the stream of one dropped before its end when its next request runs. Chosen over a closing method: it needs no caller discipline, and `HttpClientStd` lends no way to close its idle connections from outside. tests/client.rs `dropped_event_source_is_closed_at_the_next_request` (reviewer A's `review_dropped_event_source_closes_its_connection`, failing before: the event connection still open after another request).
- [x] 3. No URL in an error message carries its userinfo or query: `JmapUrlLog` moved to src/rfc8620.rs and reads the URL text (so a template or an unparsable URL shows the same way), and displays the `UnexpectedRedirect` of the session, send, upload and download errors and the Event Source's `InvalidUrl`, the fields keeping the full URL; `JmapSession`'s `Debug` shows its four URLs through it. Tests failing before: `redirect_error_keeps_no_userinfo` (session_get.rs, reviewer A's proof), `redirect_error_keeps_no_userinfo_nor_query` (send.rs, blob_upload.rs, blob_download.rs), `invalid_url_error_keeps_no_userinfo_nor_query` (subscribe.rs), `debug_keeps_no_url_secret` (session.rs); added `url_log_keeps_no_userinfo_query_nor_fragment` (rfc8620.rs). Logs now keep the port of a URL.
- [x] 4. `JmapClientError::http_send_error` walks the source chain to the `HttpSendError` an error comes from (and through `Transport` to io-http's `HttpClientError::Send`): `http_send_error_tells_the_network_from_a_refusal` (client.rs).
- [x] 5. `JmapClientAsync` requires `Send` only, as io-http's `HttpClientAsync`; `async_methods_are_send` still holds.
- [x] 6. One way to build a one-call request: mailbox/set.rs, email/set.rs, identity/set.rs, vacation_response/get.rs and set.rs, email_submission/set.rs and cancel.rs, address_book/set.rs, contact_card/set.rs, calendar/set.rs, calendar_event/get.rs and set.rs use `jmap_request_one`, the JSON sent unchanged (the existing tests pass untouched). The test modules of src/rfc8620 and the method folders, and tests/rfc8620.rs, name their token `const IO` (tests/alloc.rs keeps its one inline token).
- [x] 7. tests/rfc8621.rs `email_get_tells_lost_connection_from_refusal` and `mailbox_set_tells_lost_connection_from_refusal` (reviewer B's proofs, passing before: coverage); tests/client.rs `session_redirect_closing_the_connection_is_followed_on_a_new_one` (a loopback server closing after its 301, two connections accepted, through io-http's real layer).
- [x] 8. Docs: CHANGELOG declares the removal of `JmapSessionGetError::NoPrimaryMailAccount` and the new `JmapClientError` variants; the delta names the Event Source's unbounded body beside the blob download's; the session_get.rs example fetches the session once.

## Review findings left for the owner

- [ ] Every trait method clones the whole session (`JmapClient::context`) so that the coroutine borrows nothing of the client `run` takes mutably. Trigger: a session large enough (many accounts or capabilities) for the clone to show in a profile of a busy client.
- [ ] The network profile is the default on every request: an application holding several backends needs its own pump to stamp each backend's profile. A `fn profile(&self)` on the trait pair would need every coroutine to take it. Trigger: an application host with a JMAP backend beside others needing distinct TLS or proxy settings, if stamping the profile in its `run` proves wrong.
- [ ] The trait pair is gated on `std` with the std client, though it needs only `client`. Trigger: a `no_std` host wanting the method surface without pimalaya-stream.
- [ ] An `HttpStream` id read on the wrong client reads that client's stream: ids start at 0 per layer, so a `JmapEventSource` handed to another client than the one that opened it names one of its streams. Trigger: an application holding several clients and moving sources between them.

## Left for the controller and the owner

- [x] Fresh review: two reviewers (2026-12-06), fixes above
- [ ] Unreachable variants of master kept: `JmapEmailQueryError` maps a failure to serialise its arguments to `ParseQueryResponse` (it has no `SerializeArgs`), as master did; `Email/parse` always asks `fetchTextBodyValues` and `fetchHTMLBodyValues`, whatever the options. Every get but Mailbox's and Email's decodes `list` strictly, one malformed object failing the call, as master did: ContactCard/get, CalendarEvent/get, Identity/get, Thread/get, EmailSubmission/get, the ContactCard, CalendarEvent and EmailSubmission queries, Calendar/get and AddressBook/get; only Mailbox and Email split out the objects they could not parse.
- [ ] Master's `// NOTE:` comments left in files the port did not rewrite: src/calendars/calendar_event/ical.rs (one), src/rfc9610/contact_card/vcard.rs (three).
- [ ] Event Source pings past the std client's 60 s read timeout fail the read (io-http's finding "No per-request read deadline"): a caller asks `ping` under it, or raises `JmapClientStdConnectOptions::read_timeout`.
- [ ] Cargo.lock was resolved against the local io-http, io-free and pimalaya-stream (the `--config` path overrides): re-lock against the git pins once io-http's branch is pushed.
- [x] Fold the delta into the spec, log, archive
