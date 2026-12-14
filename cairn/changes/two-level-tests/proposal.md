---
cairn: change
id: two-level-tests
status: active
created: 2026-12-14
---

# Two levels of tests

## Why

GUIDELINES tests-002 and the owner rulings 1 to 9 of 2026-12-14 (io-free cairn/changes/family-two-level-tests): unit tests in src/ drive a coroutine by hand and touch no network; integration tests in tests/ run the public API against real implementations (the test accounts, a container, the OS); a hand-written peer or host module is a fake and goes; a test installing a process-global instrument stays in tests/, alone in its binary, driven by hand; production code holds no test code.

This revision applies the family's correction: tests/scripted/mod.rs is a hand driver, not a fake, so its tests are H (their place is the family's open question Q6), and only tests/scripted/net.rs `NetServer`, mounted in test catalogues, is a fake. The first version of the same day counted D 27, U 81, C 152, P 1, L 3.

io-jmap moved 200 of its 201 unit tests from src/ to tests/ on 2026-12-07 (change family-rulings-2026-12-07); spec/testing.md requires that layout ("Public-API tests live in tests/") and is rewritten by this change, its final shape waiting on Q6.

## Helpers in tests/

- tests/scripted/mod.rs (287 lines), HAND DRIVER. `script` (lines 77 to 118, 42 lines) builds `Pump::<Http, _, _>::new` over the coroutine, calls `pump.resume()` in the test's thread and answers each `HttpYield` with the next canned `HttpOutput` (a `RedirectDecide` with no scripted decision gets the proposal), then checks every reply was asked; `run` (lines 265 to 267) is `script` with one reply; `request` (lines 270 to 282) resumes once and returns the first request; `layered` (lines 214 to 261, 48 lines) resumes a `Pump::<Net, _, _>` over io-http's `http_layer` and answers each `NetYield` in process (connect, write, canned reads). The rest are canned replies (`send`, `ok`, `send_with`, `fail`, `decide`, `open`, `piece`, `close`, `response`), `Run` with its `requests`, `decides` and `wire`, and the free `wire` and `body`. No socket, no catalogue, no peer.
- tests/scripted/net.rs (132 lines), FAKE. `NetServer` implements `app::Module` (lines 58 to 65), `Serve<Net, V>` (lines 67 to 112) and `ServeAsync<Net, V>` (lines 114 to 118), and is mounted as `net: crate::scripted::net;` in the `io_free::app!` (`blocking`) and `io_free::app_async!` (`futures`) catalogues of tests/client.rs (lines 58 to 68): it stands in for the servers inside a host loop.
- tests/common.rs (390 lines), the live flow of tests/fastmail.rs and tests/stalwart.rs on an `io_free::app!` over `io_net_std` and `io_env_std`: production hosts, not a test double. It is declared as its own `[[test]]` binary `common` holding no test.
- tests/alloc.rs and tests/logs.rs carry their own instrument (a counting `#[global_allocator]`, a capturing `log::set_logger`); alloc.rs drives its coroutine with its own `Pump::<Http, _, _>` loop (lines 109 to 128), logs.rs through `request`.

## Counts

| Category | rfc8620 | rfc8621 | calendars | rfc9610 | client | logs | alloc | fastmail | stalwart | common | Total |
|---|---|---|---|---|---|---|---|---|---|---|---|
| D, duplicate | 20 | 0 | 0 | 0 | 7 | 0 | 0 | 0 | 0 | 0 | 27 |
| U, unit | 29 | 16 | 17 | 15 | 4 | 0 | 0 | 0 | 0 | 0 | 81 |
| H, hand driver in tests/ | 93 | 44 | 12 | 1 | 0 | 0 | 0 | 0 | 0 | 0 | 150 |
| F, fake module | 0 | 0 | 0 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 1 |
| C, coroutine by hand needed | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| O, orchestration | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| P, policy | 0 | 0 | 0 | 0 | 1 | 0 | 0 | 0 | 0 | 0 | 1 |
| G, global instrument | 0 | 0 | 0 | 0 | 0 | 1 | 1 | 0 | 0 | 0 | 2 |
| I, integration | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 1 | 1 | 0 | 2 |
| K, keep otherwise | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 | 0 |
| Total | 142 | 60 | 29 | 16 | 13 | 1 | 1 | 1 | 1 | 0 | 264 |

10 rows run through the fake `NetServer` today (7 D, 1 U, 1 P, 1 F, all in tests/client.rs); 179 through the hand drivers of tests/scripted/mod.rs (150 H, 20 D, 8 U, 1 G through `request`); 1 G through its own `Pump` loop; 74 through nothing or a real thing (72 U, 2 I).

src/ holds 1 pure unit test (`on_success_update_email_patches_the_created_submission`, src/rfc8621/email_submission/set.rs), which stays, no row.

First version (2026-12-14, before the correction): D 27, U 81, C 152, P 1, L 3. The 152 C split into 150 H and 2 G (logs, alloc); the 3 L into 2 I (fastmail, stalwart) and 1 F (`commands_run_as_send_futures`, which runs on the `futures` catalogue over `NetServer`).

Of the 81 U, 72 are pure as they are (no helper) and move into the test module of the file they test; 9 are rewritten (an error built directly instead of read off a hand-driven run, a private decision named again). After the change, whatever Q6 rules: 1 + 81 + 1 unit tests in src/, 150 H tests in src/ or tests/, 2 G tests alone in their binaries, 2 or more integration tests in tests/.

Most D rows lean on io-http's tests (tests/layer.rs, tests/coroutine.rs, tests/messages.rs, tests/rfc9112.rs, tests/rfc1945.rs, names as of io-http `coroutine-v2` on 2026-12-14): a JMAP coroutine only hands its request to `Http`, and the layer's connection reuse, redirect answer, header checks, chunk decoding and body bound are io-http's.

## Integration tests today

- tests/fastmail.rs `fastmail` (ignored; CI job fastmail-tests of .github/workflows/tests.yml with `FASTMAIL_EMAIL` and `FASTMAIL_API_TOKEN`): the flow of tests/common.rs over HTTPS with a bearer token against the Fastmail test account, on a blocking `app!` over io-net-std.
- tests/stalwart.rs `stalwart` (ignored; CI job stalwart-tests runs tests/stalwart.sh, which boots `stalwartlabs/stalwart:v0.16-alpine` in Docker and provisions `test@pimalaya.org`): the same flow over plain HTTP with basic auth against `localhost:8080`.
- The flow: `jmap_session_get` on a direct session URL, `Mailbox/query`, `Mailbox/set` create, rename and destroy, `Mailbox/get`, `jmap_blob_upload` (on Fastmail an upload host other than the API's, so a second connection), `Email/import`, `Email/query`, `Email/get`, `Email/set` keyword set, unset and destroy, `Thread/get`.

## Classification

The Via column says how a test runs today: `-` (no helper), `hand driver: <file> <fn> (<lines>)`, `fake: <file> <item>`, or the real thing. Every H row drives its coroutine through tests/scripted/mod.rs, directly or behind a module-local wrapper: `run` 92, `script` 52, `request` 5, `script` and `request` 1; its Target names the coroutine and the scenario it answers by hand. No H row uses `layered`: its only users are D rows and one U row. Under Q6 an H test either moves into the test module of its coroutine's file with a driver of its own, or stays in tests/ over tests/scripted/mod.rs.

### tests/rfc8620.rs (142)

| Test | Cat | Via | Reason | Target |
|---|---|---|---|---|
| `session_get_200` | D | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Same as `session_get::success_returns_ok` | delete |
| `session_get_401` | D | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Same as `session_get::http_error_returns_status` | delete |
| `session_get_invalid_json` | D | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Same as `session_get::invalid_json_returns_parse_error` | delete |
| `session_get_redirect` | D | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Same as `session_get::redirect_yields_redirect` | delete |
| `session::account_for_wants_a_named_non_empty_account` | U | - | pure | src/rfc8620/session.rs, `JmapSession::account_for` |
| `session::core_limits_read_from_the_capability` | U | - | pure | src/rfc8620/session.rs, `core_capability` |
| `session::no_core_capability_reads_as_no_limit` | U | - | pure | src/rfc8620/session.rs, `core_capability` |
| `session::templates_leave_no_variable_and_encode_ids` | U | - | pure | src/rfc8620/session.rs, `resolve_upload_url`, `resolve_download_url` |
| `session::debug_keeps_no_url_secret` | U | - | pure | src/rfc8620/session.rs, `Debug for JmapSession` |
| `session_get::success_returns_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Output mapping of a 200 | `jmap_session_get`: one `Send` answered 200 |
| `session_get::http_error_returns_status` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Status mapping | `jmap_session_get`: answered 401 |
| `session_get::redirect_yields_redirect` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Cross-origin redirect, proposal answered | `jmap_session_get`: 301 then `RedirectDecide` answered `Stop` |
| `session_get::invalid_json_returns_parse_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_session_get`: 200 with bad JSON |
| `session_get::uses_well_known_path_for_base_url` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | First request URL | `jmap_session_get`: first `Send` URL path, no wire |
| `session_get::request_host_keeps_the_port` | D | hand driver: tests/scripted/mod.rs `script` (42 lines) | The Host header is io-http's serialisation | delete; io-http tests/messages.rs `host_keeps_non_default_port` |
| `session_get::same_origin_redirect_is_followed_with_the_credential` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Follow loop | `jmap_session_get`: 301 same origin, `FollowWithAuth`, 200 |
| `session_get::sixth_redirect_is_refused` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Redirect bound | `jmap_session_get`: six 301, five follows |
| `session_get::redirect_error_keeps_no_userinfo` | U | hand driver: tests/scripted/mod.rs `script` (42 lines) | Message and Debug redaction, error built directly | `Display` and `Debug` for `JmapSessionGetError::UnexpectedRedirect` |
| `session_get::redirects_ask_the_host_proposing_by_origin` | U | hand driver: tests/scripted/mod.rs `script` (42 lines) | The proposal is a private pure function | `jmap_session_redirect(&HttpRedirect) -> HttpRedirectDecision` |
| `session_get::host_following_another_origin_with_auth_sends_the_credential` | D | hand driver: tests/scripted/mod.rs `script` (42 lines) | Credential carried by io-http's `http_redirect_follow` | delete; io-http tests/coroutine.rs `redirect_follow_asks_then_keeps_the_credentials_with_auth` |
| `session_get::a_redirect_leaving_https_is_refused_unasked` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | io-jmap's own downgrade check | `jmap_session_get`: https 301 to http, no `RedirectDecide` asked |
| `session_get::a_redirect_body_counts_against_the_bound` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | io-jmap lowers `max_body_len` per hop | `jmap_session_get`: 302 with a body, next `Send` bound |
| `session_get::host_following_another_origin_without_auth_drops_the_credential` | D | hand driver: tests/scripted/mod.rs `script` (42 lines) | Credential dropped by `http_redirect_follow` | delete; io-http tests/coroutine.rs `redirect_follow_without_auth_drops_only_the_credentials` |
| `session_get::host_stopping_a_same_origin_redirect_fails_it` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Stop mapped to `UnexpectedRedirect` | `jmap_session_get`: 301, `Stop` |
| `session_get::redirects_bounded_whatever_the_host_decides` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Bound under a host that follows | `jmap_session_get`: five cross-origin follows, sixth refused |
| `session_get::layer_answers_the_decision_with_the_proposal` | D | hand driver: tests/scripted/mod.rs `layered` (48 lines) | The layer's answer is io-http's | delete; io-http tests/layer.rs `redirect_decide_answered_with_the_proposal`, `redirect_followed_as_proposed_through_the_layer` |
| `session_get::an_https_session_naming_http_urls_is_refused` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Insecure URL check | `jmap_session_get` over `jmap_session_insecure_url`: 200 naming http URLs |
| `session_get::an_http_session_keeps_its_http_urls` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Check skipped over http | `jmap_session_get`: http URL, http session |
| `session_get::insecure_url_error_keeps_no_query` | U | - | pure | src/rfc8620/session_get.rs, `JmapSessionGetError::InsecureUrl` display |
| `send::success_returns_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Output mapping | `jmap_send`: 200 |
| `send::request_is_a_json_post_with_the_credential` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Request built | `jmap_send`: first `Send` method, header, body |
| `send::http_error_returns_status` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Status mapping | `jmap_send`: 401 |
| `send::problem_details_return_request_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | RFC 7807 problem read | `jmap_send`: 400 with a JMAP problem |
| `send::problem_outside_the_jmap_namespace_returns_status` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Foreign problem kept as status | `jmap_send`: 401 `about:blank` |
| `send::redirect_returns_unexpected_redirect` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | No follow on an API call | `jmap_send`: 301 |
| `send::redirect_error_keeps_no_userinfo_nor_query` | U | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Redaction, error built directly | `Display` and `Debug` for `JmapSendError::UnexpectedRedirect` |
| `send::invalid_json_returns_parse_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_send`: bad JSON |
| `send::host_failure_returns_send_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Host failure wrapped | `jmap_send`: `Send` answered `Err(Eof)` |
| `send::request_host_keeps_the_port` | D | hand driver: tests/scripted/mod.rs `script` (42 lines) | Host header is io-http's | delete; io-http tests/messages.rs `host_keeps_non_default_port` |
| `send::batch_assigns_sequential_ids` | U | - | pure | src/rfc8620/request.rs, `JmapBatch::add` |
| `error::an_unmodelled_type_keeps_what_the_server_said` | U | - | pure | src/rfc8620/error.rs |
| `error::invalid_arguments_name_the_arguments` | U | - | pure | src/rfc8620/error.rs |
| `filter::condition_serializes_flat` | U | - | pure | src/rfc8620/filter.rs |
| `filter::and_serializes_with_operator_key` | U | - | pure | src/rfc8620/filter.rs |
| `filter::not_wraps_a_single_subfilter` | U | - | pure | src/rfc8620/filter.rs |
| `filter::deserialize_discriminates_on_operator_key` | U | - | pure | src/rfc8620/filter.rs |
| `get::success_returns_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Generic get mapping | `jmap_get`: 200 |
| `get::method_error_returns_method_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Method error | `jmap_get`: `error` response |
| `get::missing_response_returns_missing_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Missing response | `jmap_get`: empty `methodResponses` |
| `get::parse_error_returns_parse_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_get`: bad list |
| `get::http_error_surfaces_as_send_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Status wrapped | `jmap_get`: 401 |
| `set::success_returns_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Generic set mapping | `jmap_set`: 200 |
| `set::method_error_returns_method_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Method error | `jmap_set` |
| `set::missing_response_returns_missing_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Missing response | `jmap_set` |
| `set::parse_error_returns_parse_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_set` |
| `set::a_refusal_naming_no_new_state_still_reads` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Null state tolerated | `jmap_set`: `notCreated` without `newState` |
| `set::not_created_passthrough_succeeds` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Refusals kept | `jmap_set`: `notCreated` |
| `set::every_set_type_reads_a_created_entry_holding_its_id_alone` | U | - | pure, six types | src/rfc8620/set.rs (or one line per type file) |
| `changes::success_returns_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Mapping | `jmap_changes`: 200 |
| `changes::method_error_returns_method_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Method error | `jmap_changes` |
| `changes::missing_response_returns_missing_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Missing response | `jmap_changes` |
| `changes::parse_error_returns_parse_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_changes` |
| `changes::has_more_changes_flag_propagates` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Flag read | `jmap_changes` |
| `query::success_returns_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Mapping | `jmap_query`: 200 |
| `query::method_error_returns_method_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Method error | `jmap_query` |
| `query::missing_response_returns_missing_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Missing response | `jmap_query` |
| `query::parse_error_returns_parse_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_query` |
| `query::total_when_calculate_total_set` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Total read | `jmap_query` |
| `query_changes::success_returns_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Mapping | `jmap_query_changes`: 200 |
| `query_changes::method_error_returns_method_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Method error | `jmap_query_changes` |
| `query_changes::missing_response_returns_missing_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Missing response | `jmap_query_changes` |
| `query_changes::parse_error_returns_parse_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_query_changes` |
| `query_changes::total_optional_when_calculate_total_set` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Total read | `jmap_query_changes` |
| `blob_upload::success_returns_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Mapping | `jmap_blob_upload`: 200 |
| `blob_upload::http_error_returns_status` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Status | `jmap_blob_upload` |
| `blob_upload::redirect_yields_redirect` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | No follow on a POST | `jmap_blob_upload`: 307 |
| `blob_upload::redirect_error_keeps_no_userinfo_nor_query` | U | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Redaction, error built directly | `Display` and `Debug` for `JmapBlobUploadError::UnexpectedRedirect` |
| `blob_upload::invalid_json_returns_parse_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_blob_upload` |
| `blob_upload::request_uses_post_method` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Request built | `jmap_blob_upload`: first `Send` method, no wire |
| `blob_upload::request_host_keeps_the_port` | D | hand driver: tests/scripted/mod.rs `script` (42 lines) | Host header is io-http's | delete; io-http tests/messages.rs `host_keeps_non_default_port` |
| `blob_upload::content_type_with_cr_lf_or_nul_returns_error` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Refused before any request | `jmap_blob_upload`: completes with no yield |
| `blob_download::success_returns_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Mapping | `jmap_blob_download`: 200 |
| `blob_download::http_error_returns_status` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Status | `jmap_blob_download`: 404 |
| `blob_download::redirect_yields_redirect` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Cross origin proposed `Stop` | `jmap_blob_download`: 302, `Stop` |
| `blob_download::same_origin_redirect_is_followed_with_the_credential` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Follow loop | `jmap_blob_download`: 302 same origin, follow, 200 |
| `blob_download::host_following_another_origin_without_auth_drops_the_credential` | D | hand driver: tests/scripted/mod.rs `script` (42 lines) | `http_redirect_follow`'s | delete; io-http tests/coroutine.rs `redirect_follow_without_auth_drops_only_the_credentials` |
| `blob_download::a_followed_redirect_keeps_the_bound` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Bound asked per hop | `jmap_blob_download`: `max_body_len` of each `Send` |
| `blob_download::a_redirect_body_counts_against_the_bound` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Bound lowered by the hop's body | `jmap_blob_download` |
| `blob_download::a_chain_of_redirects_reads_the_bound_at_most` | D | hand driver: tests/scripted/mod.rs `layered` (48 lines) | io-jmap's part is the bound it asks, io-http enforces it | delete; `blob_download::a_redirect_body_counts_against_the_bound` and io-http tests/rfc1945.rs `err_on_content_length_over_limit` |
| `blob_download::a_redirect_leaving_https_is_refused_unasked` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Own downgrade check | `jmap_blob_download`: https to http |
| `blob_download::layer_answers_the_decision_with_the_proposal` | D | hand driver: tests/scripted/mod.rs `layered` (48 lines) | The layer's answer | delete; io-http tests/layer.rs `redirect_decide_answered_with_the_proposal`, `redirect_followed_as_proposed_through_the_layer` |
| `blob_download::redirects_bounded_whatever_the_host_decides` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Bound | `jmap_blob_download`: five follows, sixth refused |
| `blob_download::a_dropped_credential_stays_dropped` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | io-jmap carries the hop's params on | `jmap_blob_download`: without auth, then back with auth |
| `blob_download::every_redirect_status_is_followed` | D | hand driver: tests/scripted/mod.rs `script` (42 lines) | `HttpRedirect::from_response` is io-http's | delete; io-http tests/rfc9112.rs `redirect_only_from_redirect_statuses` |
| `blob_download::a_redirect_without_location_reads_as_its_status` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Status mapping of a bare 3xx | `jmap_blob_download`: 302 without `Location` |
| `blob_download::redirect_error_keeps_no_userinfo_nor_query` | U | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Redaction, error built directly | `Display` and `Debug` for `JmapBlobDownloadError::UnexpectedRedirect` |
| `blob_download::empty_body_succeeds` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Empty body | `jmap_blob_download` |
| `blob_download::blob_over_max_len_fails` | D | hand driver: tests/scripted/mod.rs `layered` (48 lines) | io-jmap asks the bound, io-http enforces it | delete; `blob_download::a_followed_redirect_keeps_the_bound` and io-http tests/rfc1945.rs `err_on_content_length_over_limit` |
| `blob_download::request_uses_get_method` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Request built | `jmap_blob_download`: first `Send` method |
| `blob_download::request_host_keeps_the_port` | D | hand driver: tests/scripted/mod.rs `script` (42 lines) | Host header is io-http's | delete; io-http tests/messages.rs `host_keeps_non_default_port` |
| `push_subscription_get::request_omits_account_id` | H | hand driver: tests/scripted/mod.rs `request` (13 lines) | Request body | `jmap_push_subscription_get`: first `Send` body |
| `push_subscription_get::success_returns_ok_without_state` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Mapping | `jmap_push_subscription_get` |
| `push_subscription_get::method_error_returns_method_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Method error | `jmap_push_subscription_get` |
| `push_subscription_get::missing_response_returns_missing_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Missing response | `jmap_push_subscription_get` |
| `push_subscription_get::parse_error_returns_parse_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_push_subscription_get` |
| `push_subscription_get::http_error_surfaces_as_send_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Status wrapped | `jmap_push_subscription_get` |
| `push_subscription_set::debug_redacts_the_url_and_the_auth_secret` | U | - | pure | src/rfc8620/push_subscription/set.rs, `Debug` |
| `push_subscription_set::request_omits_account_id_and_if_in_state` | H | hand driver: tests/scripted/mod.rs `request` (13 lines) | Request body | `jmap_push_subscription_set`: first `Send` body |
| `push_subscription_set::success_returns_ok_without_state` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Mapping | `jmap_push_subscription_set` |
| `push_subscription_set::updated_echo_without_id_parses` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Partial echo | `jmap_push_subscription_set` |
| `push_subscription_set::invalid_verification_code_surfaces_in_not_updated` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Refusal kept | `jmap_push_subscription_set` |
| `push_subscription_set::method_error_returns_method_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Method error | `jmap_push_subscription_set` |
| `push_subscription_set::missing_response_returns_missing_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Missing response | `jmap_push_subscription_set` |
| `push_subscription_set::parse_error_returns_parse_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_push_subscription_set` |
| `push_subscription_set::http_error_surfaces_as_send_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Status wrapped | `jmap_push_subscription_set` |
| `event_source::parses_minimal_state_change` | U | - | pure | src/rfc8620/event_source.rs, `JmapStateChange::parse` |
| `event_source::parses_multi_account_multi_type` | U | - | pure | same |
| `event_source::empty_data_is_keep_alive` | U | - | pure | same |
| `event_source::wrong_type_field_rejected` | U | - | pure | same |
| `event_source::invalid_json_rejected` | U | - | pure | same |
| `event_source::missing_changed_field_defaults_to_empty` | U | - | pure | same |
| `event_source_subscribe::subscribe_url_appends_query_params` | U | - | pure | src/rfc8620/event_source/subscribe.rs, `JmapEventSource::subscribe_url` |
| `event_source_subscribe::subscribe_url_expands_the_uri_template` | U | - | pure | same |
| `event_source_subscribe::subscribe_url_preserves_existing_query` | U | - | pure | same |
| `event_source_subscribe::request_host_keeps_the_port` | D | hand driver: tests/scripted/mod.rs `request` (13 lines) | Host header is io-http's | delete; io-http tests/messages.rs `host_keeps_non_default_port` |
| `event_source_subscribe::stream_open_asks_an_unbounded_body` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Request params | `jmap_event_source_open`: `StreamOpen` bound |
| `event_source_subscribe::frame_of_another_event_is_ignored` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Frame filter | `jmap_event_source_next`: other event, end |
| `event_source_subscribe::ping_hands_control_back` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Ping returned | `jmap_event_source_next`: ping piece, no read past it |
| `event_source_subscribe::frame_yields_its_event_id` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Event id kept | `jmap_event_source_next` |
| `event_source_subscribe::last_event_id_is_sent_and_checked` | H | hand driver: tests/scripted/mod.rs `script` (42 lines), `request` (13 lines) | Header sent, CR LF NUL refused before any request | `jmap_event_source_open` |
| `event_source_subscribe::invalid_url_error_keeps_no_userinfo_nor_query` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Refused before any request, redacted | `jmap_event_source_open`: bad template URL |
| `event_source_subscribe::authorization_with_cr_lf_returns_invalid_request` | D | hand driver: tests/scripted/mod.rs `layered` (48 lines) | Header check is the layer's | delete; io-http tests/layer.rs `invalid_request_opens_no_connection` |
| `event_source_subscribe::streaming_head_leftover_is_chunk_decoded` | D | hand driver: tests/scripted/mod.rs `layered` (48 lines) | Chunk decoding of the head's leftover is io-http's | delete; io-http tests/layer.rs `stream_reads_the_body_in_pieces_then_keeps_the_connection` |
| `event_source_subscribe::line_that_never_ends_returns_frame_too_large` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Frame bound, stream closed | `jmap_event_source_next`: pieces past `max_frame_len`, `StreamClose` asked |
| `event_source_subscribe::data_lines_without_blank_line_return_frame_too_large` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Frame bound | same, data lines |
| `event_source_subscribe::frames_and_comments_within_limit_keep_streaming` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Bound per frame | `jmap_event_source_next` |
| `event_source_subscribe::chunk_of_small_frames_over_max_frame_len_streams_every_frame` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Bound per frame, not per piece | `jmap_event_source_next` |
| `event_source_subscribe::chunk_over_a_mebibyte_streams_in_pieces` | D | hand driver: tests/scripted/mod.rs `layered` (48 lines) | Pieces of a large chunk are io-http's | delete; io-http tests/rfc9112.rs `chunk_larger_than_a_read_comes_in_pieces` and `event_source_subscribe::chunk_of_small_frames_over_max_frame_len_streams_every_frame` |
| `event_source_subscribe::non_success_status_closes_the_stream` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Status, close asked | `jmap_event_source_open`: 401 head, `StreamClose` |
| `event_source_subscribe::end_of_stream_mid_body_ends_the_frames` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | EOF read as the end | `jmap_event_source_next`: `StreamRead` answered `Err(Eof)` |
| `event_source_subscribe::interrupted_read_fails_and_asks_nothing_more` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Failure path | `jmap_event_source_next`: `StreamRead` answered `Err(Interrupted)` |
| `event_source_subscribe::closing_an_ended_stream_asks_nothing` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | No close after the end | `jmap_event_source_close` on a done source |

### tests/rfc8621.rs (60)

| Test | Cat | Via | Reason | Target |
|---|---|---|---|---|
| `mailbox_query_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Query plus get mapping | src/rfc8621/mailbox/query.rs, `jmap_mailbox_query`: 200 |
| `mailbox_query_keeps_the_query_order` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Order kept | `jmap_mailbox_query` |
| `mailbox_query_keeps_a_mailbox_that_does_not_deserialize` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Raw entry kept | `jmap_mailbox_query` |
| `mailbox_query_empty` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Empty result | `jmap_mailbox_query` |
| `mailbox_query_with_total` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Total read | `jmap_mailbox_query` |
| `mailbox_query_method_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Method error | `jmap_mailbox_query` |
| `mailbox_query_missing_get_response` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Missing get response | `jmap_mailbox_query` |
| `mailbox_query_http_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Status | `jmap_mailbox_query`: 401 |
| `mailbox_get_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Mapping | src/rfc8621/mailbox/get.rs, `jmap_mailbox_get` |
| `mailbox_get_not_found` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | `notFound` kept | `jmap_mailbox_get` |
| `mailbox_get_all` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | `ids: null` | `jmap_mailbox_get` |
| `mailbox_set_create_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Create mapping | src/rfc8621/mailbox/set.rs, `jmap_mailbox_set` |
| `mailbox_set_destroy_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Destroy mapping | `jmap_mailbox_set` |
| `email_query_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Query plus get mapping | src/rfc8621/email/query.rs, `jmap_email_query` |
| `email_query_keeps_the_query_order` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Order kept | `jmap_email_query` |
| `email_query_keeps_what_its_get_did_not_find` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | `notFound` kept | `jmap_email_query` |
| `email_query_empty` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Empty | `jmap_email_query` |
| `email_query_method_error` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Method error | `jmap_email_query` |
| `email_query_anchor_not_found` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Typed method error | `jmap_email_query` |
| `email_query_unsupported_sort` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Typed method error | `jmap_email_query` |
| `email_query_default_args` | H | hand driver: tests/scripted/mod.rs `request` (13 lines) | Request arguments | `jmap_email_query`: first `Send` body |
| `email_query_window_args` | H | hand driver: tests/scripted/mod.rs `request` (13 lines) | Request arguments | `jmap_email_query`: first `Send` body |
| `email_get_ok` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Mapping | src/rfc8621/email/get.rs, `jmap_email_get` |
| `email_get_not_found` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | `notFound` kept | `jmap_email_get` |
| `email_get_keeps_an_email_that_does_not_deserialize` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Raw entry kept | `jmap_email_get` |
| `email_get_list_that_is_no_array_fails` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Parse failure | `jmap_email_get` |
| `the_standard_set_errors_are_typed` | U | - | pure, four item error types | src/rfc8621/email/set.rs, copy.rs, import.rs, mailbox/set.rs (one test each) |
| `email_set_reads_a_refused_keyword_update` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Refusal read | src/rfc8621/email/set.rs, `jmap_email_set` |
| `constructor_without_a_primary_account_fails` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Fails before any request | `jmap_email_get` and `jmap_vacation_response_get`: no yield |
| `vacation_response_get_falls_back_to_the_mail_account` | H | hand driver: tests/scripted/mod.rs `request` (13 lines) | Request account | src/rfc8621/vacation_response/get.rs: first `Send` body |
| `email_submission_set_refusal_without_new_state` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Null state tolerated | src/rfc8621/email_submission/set.rs, `jmap_email_submission_set` |
| `email_submission_set_reads_the_implicit_email_set` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Implicit `Email/set` read | `jmap_email_submission_set` |
| `email_submission_set_keeps_a_failed_implicit_email_set` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Implicit failure kept | `jmap_email_submission_set` |
| `email_submission_cancel_refusal_with_null_new_state` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Null state tolerated | src/rfc8621/email_submission/cancel.rs |
| `email_import_refusal_without_new_state` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Null state tolerated | src/rfc8621/email/import.rs, `jmap_email_import` |
| `email_copy_refusal_without_new_state` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Null state tolerated | src/rfc8621/email/copy.rs, `jmap_email_copy` |
| `email_parse_reads_a_null_parsed` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Null map tolerated | src/rfc8621/email/parse.rs, `jmap_email_parse` |
| `mailbox_update_clears_a_nullable_property` | U | - | pure | src/rfc8621/mailbox/set.rs, `JmapMailboxUpdate` |
| `identity_update_clears_a_nullable_property` | U | - | pure | src/rfc8621/identity/set.rs, `JmapIdentityUpdate` |
| `email_get_tells_lost_connection_from_refusal` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Failure variants | `jmap_email_get`: `Err(Eof)`, method error, 429 |
| `mailbox_set_tells_lost_connection_from_refusal` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Failure variants | `jmap_mailbox_set`: `Err(Eof)`, 403 |
| `mail_capability::mail_limits_read_from_the_account_capability` | U | - | pure | src/rfc8621.rs, `mail_capability` |
| `mail_capability::no_mail_capability_reads_as_unknown` | U | - | pure | same |
| `email_set::create_omits_unset_properties` | U | - | pure | src/rfc8621/email/set.rs, `JmapEmailSetArgs` |
| `email_set::patch_paths_escape_keywords_and_mailbox_ids` | U | - | pure | src/rfc8621/email/set.rs, `JmapEmailPatch` |
| `email_import::a_null_map_reads_as_empty` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Null map tolerated | `jmap_email_import` |
| `email_import::a_duplicate_names_the_existing_email` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | `alreadyExists` read | `jmap_email_import` |
| `email_import::an_unmodelled_error_keeps_its_type_and_description` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Unknown error kept | `jmap_email_import` |
| `email_submission::a_refusal_reads_as_its_type_and_description` | U | - | pure | src/rfc8621/email_submission.rs, `JmapEmailSubmissionSetItemError` |
| `email_submission::too_large_keeps_the_size_the_server_sends` | U | - | pure | same |
| `email_submission::invalid_recipients_keeps_the_addresses_the_server_lists` | U | - | pure | same |
| `email_submission::invalid_recipients_without_a_list_reads_empty` | U | - | pure | same |
| `email_submission::too_many_recipients_keeps_the_limit_the_server_sends` | U | - | pure | same |
| `email_submission::the_rfc_spelling_of_cannot_unsend_is_read` | U | - | pure | same |
| `identity_set::a_created_identity_reads_from_its_create_and_the_answer` | H | hand driver: tests/scripted/mod.rs `run` (3 lines, over `script`) | Create merged with the answer | src/rfc8621/identity/set.rs, `jmap_identity_set` |
| `identity_set::a_refusal_reads_as_its_type_and_description` | U | - | pure | `JmapIdentitySetItemError` |
| `identity_set::an_unmodelled_error_keeps_its_type_and_description` | U | - | pure | same |
| `vacation_response_set::a_cleared_field_is_sent_as_null` | U | - | pure | src/rfc8621/vacation_response/set.rs, `JmapVacationResponseUpdate` |
| `vacation_response_set::a_null_new_state_reads_as_empty` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Null state tolerated | `jmap_vacation_response_set` |
| `vacation_response_set::a_refused_update_returns_an_error` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Refusal mapped to an error | `jmap_vacation_response_set` |

### tests/calendars.rs (29)

| Test | Cat | Via | Reason | Target |
|---|---|---|---|---|
| `calendar_get_ok` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Mapping | src/calendars/calendar/get.rs, `jmap_calendar_get` |
| `calendar_get_method_error` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Method error | `jmap_calendar_get` |
| `calendar_changes_ok` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Mapping | src/calendars/calendar/changes.rs |
| `calendar_event_get_keeps_jscalendar_payload_raw` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Raw JSCalendar kept | src/calendars/calendar_event/get.rs |
| `calendar_event_get_round_trips` | U | hand driver: tests/scripted/mod.rs `script` (42 lines) | Serde round trip, the event built directly | src/calendars/calendar_event.rs, `JmapCalendarEvent` serde |
| `calendar_event_query_expands_recurrences` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Query arguments and result | src/calendars/calendar_event/query.rs |
| `calendar_event_query_missing_get_response` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Missing response | same |
| `calendar_event_query_method_error` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Method error | same |
| `calendar_event_changes_ok` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Mapping | src/calendars/calendar_event/changes.rs |
| `calendar_event_set_writes_all_three_verbs_under_one_state` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Request and mapping | src/calendars/calendar_event/set.rs, `jmap_calendar_event_set` |
| `calendar_event_set_leaves_the_defaults_unsaid` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Request body | same |
| `calendar_event_set_types_each_refusal` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Refusals typed | same |
| `calendar_event_set_state_mismatch` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Method error | same |
| `calendar_set::update_clears_a_nullable_property` | U | - | pure | src/calendars/calendar/set.rs |
| `calendar_set::a_refusal_reads_as_its_type_and_description` | U | - | pure | same |
| `calendar_set::an_unmodelled_error_keeps_its_type_and_description` | U | - | pure | same |
| `calendar_event_set::a_member_changed_goes_whole` | U | - | pure | src/calendars/calendar_event/set.rs, `JmapCalendarEventPatch::diff` |
| `calendar_event_set::a_member_removed_is_nulled_but_never_the_uid` | U | - | pure | same |
| `calendar_event_set::a_first_override_sets_the_member_whole` | U | - | pure | same |
| `calendar_event_set::overrides_are_patched_one_recurrence_id_at_a_time` | U | - | pure | same |
| `calendar_event_set::overrides_removed_whole_are_nulled_whole` | U | - | pure | same |
| `calendar_event_ical::an_event_converts_back_to_its_calendar_object` | U | - | pure (`ical`) | src/calendars/calendar_event/ical.rs |
| `calendar_event_ical::one_event_converts_to_its_entry` | U | - | pure (`ical`) | same |
| `calendar_event_ical::a_series_is_written_as_a_jscalendar_2_0_object_without_its_method` | U | - | pure (`ical`) | same |
| `calendar_event_ical::an_override_folds_into_recurrence_overrides` | U | - | pure (`ical`) | same |
| `calendar_event_ical::an_object_of_two_events_is_refused` | U | - | pure (`ical`) | same |
| `calendar_event_ical::a_series_of_two_rules_is_refused` | U | - | pure (`ical`) | same |
| `calendar_event_ical::an_edit_patches_only_what_it_changed` | U | - | pure (`ical`, `client`) | same |
| `calendar_event_ical::an_occurrence_moved_again_patches_its_override_alone` | U | - | pure (`ical`, `client`) | same |

### tests/rfc9610.rs (16)

| Test | Cat | Via | Reason | Target |
|---|---|---|---|---|
| `address_book_set::update_clears_a_nullable_property` | U | - | pure | src/rfc9610/address_book/set.rs |
| `address_book_set::a_refusal_reads_as_its_type_and_description` | U | - | pure | same |
| `address_book_set::an_unmodelled_error_keeps_its_type_and_description` | U | - | pure | same |
| `contact_card_copy::refusal_without_new_state_returns_ok` | H | hand driver: tests/scripted/mod.rs `script` (42 lines) | Null state tolerated | src/rfc9610/contact_card/copy.rs, `jmap_contact_card_copy` |
| `contact_card_copy::already_exists_keeps_the_id_the_server_names` | U | - | pure | src/rfc9610/contact_card/copy.rs |
| `contact_card_copy::an_unmodelled_error_keeps_its_type_and_description` | U | - | pure | same |
| `contact_card_vcard::vcard_to_jscontact_maps_core_properties` | U | - | pure (`vcard`) | src/rfc9610/contact_card/vcard.rs |
| `contact_card_vcard::jscontact_to_vcard_round_trips` | U | - | pure (`vcard`) | same |
| `contact_card_vcard::jmap_envelope_stays_out_of_the_vcard` | U | - | pure (`vcard`) | same |
| `contact_card_vcard::invalid_vcard_is_refused` | U | - | pure (`vcard`) | same |
| `contact_card_vcard::patch_without_base_carries_every_property` | U | - | pure (`vcard`) | same |
| `contact_card_vcard::patch_against_base_keeps_only_changes` | U | - | pure (`vcard`) | same |
| `contact_card_vcard::patch_nulls_removed_properties` | U | - | pure (`vcard`) | same |
| `contact_card_vcard::patch_never_nulls_the_uid` | U | - | pure (`vcard`) | same |
| `contact_card_vcard::middle_name_rides_given2_and_round_trips` | U | - | pure (`vcard`) | same |
| `contact_card_vcard::name_components_without_full_mint_no_display_name` | U | - | pure (`vcard`) | same |


### tests/client.rs (13)

Ten tests run on the `blocking` or `futures` catalogue over the fake `NetServer` (the `session_get` wrapper, `commands_run_as_send_futures`, `a_command_before_the_session_fails_without_a_request`, `requests_share_one_connection_per_origin`, `blob_download_follows_a_redirect_on_its_origin_only`, `pings_hand_control_back`, `dropped_event_source_is_closed_at_the_next_command`); the two `http_send_error` tests read their errors off `script` and `layered`; `no_error_message_repeats_its_source` is pure. Once the rows below are done, nothing uses `NetServer` or `layered`.

| Test | Cat | Via | Reason | Target |
|---|---|---|---|---|
| `session_get_follows_a_same_origin_redirect` | D | fake: tests/scripted/net.rs `NetServer` | Through `NetServer`; the follow is `session_get`'s, ALPN and the reused connection io-http's | delete; tests/rfc8620.rs `session_get::same_origin_redirect_is_followed_with_the_credential`, io-http tests/layer.rs `redirect_followed_as_proposed_through_the_layer` |
| `session_get_refuses_a_cross_origin_redirect` | D | fake: tests/scripted/net.rs `NetServer` | Through `NetServer`; same scenario | delete; `session_get::redirect_yields_redirect`, io-http `redirect_decide_answered_with_the_proposal` |
| `session_get_follows_a_redirect_closing_the_connection` | D | fake: tests/scripted/net.rs `NetServer` | Through `NetServer`; reopen after `Connection: close` is the layer's | delete; io-http tests/layer.rs `send_reopens_a_connection_the_server_refused_to_keep` |
| `session_get_stops_after_five_redirects` | D | fake: tests/scripted/net.rs `NetServer` | Through `NetServer`; same bound | delete; `session_get::sixth_redirect_is_refused` |
| `commands_run_as_send_futures` | F | fake: tests/scripted/net.rs `NetServer` | Runs `jmap_session_get` on the `futures` (`app_async!`) catalogue over `NetServer`, then asserts five `JmapRunAsync` futures `Send` | integration: an `app_async!` variant of the live flow (tests/common.rs) on Stalwart and Fastmail asserting its futures `Send`, built by every `cargo test` even when ignored; needs an async net host implementing `ServeAsync<Net, _>`, which no crate of the workspace has (io-net-std implements `Serve` only): see question 3 |
| `a_command_before_the_session_fails_without_a_request` | U | fake: tests/scripted/net.rs `NetServer` | Through `NetServer`, but the check is `context` | src/client.rs, `JmapClientState::context` on a state without session |
| `requests_share_one_connection_per_origin` | D | fake: tests/scripted/net.rs `NetServer` | Through `NetServer`; pooling is the layer's | delete; io-http tests/layer.rs `send_keeps_one_connection_per_origin_and_profile`, `send_reuses_the_connection_of_its_origin`; the Fastmail live flow (its upload host) |
| `blob_download_follows_a_redirect_on_its_origin_only` | D | fake: tests/scripted/net.rs `NetServer` | Through `NetServer`; same scenarios | delete; `blob_download::same_origin_redirect_is_followed_with_the_credential`, `blob_download::redirect_yields_redirect`, io-http `redirect_followed_as_proposed_through_the_layer` |
| `pings_hand_control_back` | D | fake: tests/scripted/net.rs `NetServer` | Through `NetServer`; same scenario | delete; `event_source_subscribe::ping_hands_control_back` |
| `dropped_event_source_is_closed_at_the_next_command` | P | fake: tests/scripted/net.rs `NetServer` | Through `NetServer`; session policy: close what a caller dropped | extract `JmapClientState::take_dropped_streams(&mut self) -> Vec<HttpStream>` (forget ended leases, take dropped ones) out of `close_dropped_sources`, which closes each; unit test it (an ended lease forgotten, a dropped one taken, a live one kept) |
| `http_send_error_tells_the_network_from_a_refusal` | U | hand driver: tests/scripted/mod.rs `script` (42 lines) | Error chain walk, errors read off `script` | src/client/error.rs, `JmapClientError::http_send_error` on errors built through `From` |
| `http_send_error_is_none_for_a_refusal` | U | hand driver: tests/scripted/mod.rs `layered` (48 lines) | Error chain walk on refusals, errors read off `layered` | same, on `UrlUnsupportedScheme` and `Send(InvalidRequest)`; the layer refusing is io-http's `a_refusal_is_told_from_a_failure_of_the_exchange` |
| `no_error_message_repeats_its_source` | U | - | pure | src/client/error.rs |

### tests/logs.rs, tests/alloc.rs, tests/fastmail.rs, tests/stalwart.rs (4)

| Test | Cat | Via | Reason | Target |
|---|---|---|---|---|
| logs.rs `logged_urls_carry_no_userinfo_nor_query` | G | hand driver: tests/scripted/mod.rs `request` (13 lines) | Installs a capturing `log::set_logger`; drives five coroutines to their first request by hand through `request` (mod.rs) | stays alone in tests/logs.rs; if Q6 moves the hand driver to src/, copy `request` (13 lines) into the file |
| alloc.rs `unmodelled_properties_cost_no_allocation` | G | hand driver: its own `Pump` loop, tests/alloc.rs lines 109 to 128 | Installs a counting `#[global_allocator]`; drives `Email/get` by hand with its own `Pump` loop | stays alone in tests/alloc.rs, as it is |
| fastmail.rs `fastmail` | I | account: Fastmail | Fastmail test account | tests/fastmail.rs |
| stalwart.rs `stalwart` | I | container: Stalwart | Stalwart v0.16 container | tests/stalwart.rs |

## Test-only code in production files

None. Checked: src/ holds no `#[doc(hidden)]` item, no scripted module or fake, no test-only constant, constructor, variant or trait default, and one `#[cfg(test)]`, the test module closing src/rfc8621/email_submission/set.rs (lines 273 to 316, 44 lines), which tests-002 allows. `JmapClientState::session` is public API, set by callers that hold a session already, not a seam. The P row lifts a decision already inline in `JmapClientState::close_dropped_sources` into a named pure function, no behaviour change.

## Fakes in tests/

- tests/scripted/net.rs, lines 1 to 132 (132 lines), `NetServer`, with the `blocking` and `futures` catalogues of tests/client.rs (lines 58 to 68) and their wrappers (`block_on`, `session_get`, the canned HTTP/1.1 replies, lines 70 to 187): used by the ten catalogue tests of tests/client.rs. Replaced by: 7 D deletions, 1 U rewrite, 1 P extraction, 1 F moved to the live flow. Deleted with them.
- `layered` (tests/scripted/mod.rs lines 214 to 261, 48 lines) is a hand driver, not a fake, but loses every user (7 D rows, 1 U rewritten): deleted too.

## Integration gaps

Behaviour no test covers against a real implementation (ruling 8). Stalwart v0.16 (tests/stalwart.sh) runs in CI already; the Fastmail test account is credentialed in CI.

- `/.well-known/jmap` discovery and its same-origin redirect: Fastmail (`https://api.fastmail.com/.well-known/jmap` answers with a redirect to the session) and Stalwart; the flow starts from the base URL instead of the session URL on one of them.
- `jmap_blob_download`: Stalwart and Fastmail, downloading the blob the flow uploaded and comparing bytes.
- Event Source (`jmap_event_source_open`, a `StateChange` after an `Email/set`, `closeafter=state`): Stalwart, then Fastmail.
- `*/changes` and `*/queryChanges` (`Mailbox/changes`, `Email/changes`, `Email/queryChanges`) across the flow's writes: Stalwart and Fastmail.
- `Email/copy` (needs a second account: Stalwart can provision one), `Email/parse` on the uploaded blob: Stalwart, Fastmail for `Email/parse`.
- Identities, `EmailSubmission/set` with `onSuccessUpdateEmail`, vacation response: Stalwart (its SMTP delivers locally); Fastmail only if the owner allows sending from the test account (question 4).
- Push subscriptions (`PushSubscription/set`, verification): Stalwart, if it can reach a callback the CI job owns; otherwise none.
- Contacts (RFC 9610) and calendars (`AddressBook`, `ContactCard`, `Calendar`, `CalendarEvent`): Stalwart (JMAP for contacts and calendars), Fastmail contacts.
- `jmap_raw`: one raw call in the flow, Stalwart.
- The async catalogue (`JmapRunAsync` over `app_async!`), and the futures' `Send` (the F row): Stalwart and Fastmail, once an async net host exists (question 3).

## Answered by the rulings

- Stalwart in a CI container, live or fake (old question 2): ruling 2, a real server in a local container is integration; tests/stalwart.rs is I.
- tests/logs.rs and tests/alloc.rs in the unit binary or apart (old question 4): ruling 9, G, alone in their binaries, driven by hand.
- Live gaps (old question 7): ruling 8, listed under Integration gaps to fill; only the Fastmail writes stay a question.
- Home of the hand driver (old question 1): now the family's Q6, below; the copy-per-module rule of ruling 5 binds applications only.
- Command layer covered only by the live flow (old question 5): ruling 8 fills it on Stalwart and Fastmail; the async half stays question 3.

## Questions for the owner

1. Q6 (family): the 150 H tests drive by hand from tests/ through tests/scripted/mod.rs. Move them into the test modules of their coroutines' files (with the driver copied per module, `script` is 42 lines, or kept once per crate in a test module), or keep them in tests/? This change waits on that ruling.
2. The 27 D rows name io-http tests by their names of 2026-12-14; io-http's own two-level revision may move, rename, or (if they run through a fake) delete them. Delete here only once each covering test exists after io-http's change, or keep the io-jmap test as H until then?
3. The F row and the async gap need an async net host implementing `ServeAsync<Net, _>` (an `io-net-tokio` or the like); none is in the workspace. Write one, accept the async catalogue covered by the blocking live flow only (and drop the `Send` assertion), or keep the `Send` assertion as a compile-only check on some catalogue (which would need a module that is not a fake)?
4. Writes on the Fastmail test account: may the live flow send mail (submission to the account itself), set a vacation response and create contacts? Stalwart covers them otherwise.
5. Redirect split: rows that only check io-http's `http_redirect_follow` (credential with or without auth, every 3xx status) are D; io-jmap keeps H tests for what its loop decides (bound, downgrade, stop mapping, the hop's params carried on, the body bound lowered). Agree?
6. spec/testing.md: "Public-API tests live in tests/" and its scenario are REMOVED; ADDED once Q6 is ruled: where the H tests live, the G binaries alone in tests/, tests/ otherwise holding the integration flows on Stalwart and Fastmail; "No item SHALL be made public for a test" kept. Confirm the rewrite.
