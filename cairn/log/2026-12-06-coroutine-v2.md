---
cairn: log
change: coroutine-v2
landed: 2026-12-06
---

# io-jmap on io-free: the fresh review's fixes

Two fresh reviewers read the port landed on 2026-12-05, and the fixes they led to landed under the same change (its tasks.md, "Fresh review fixes (2026-12-06)"). This entry adds them to 2026-12-05-coroutine-v2.md rather than editing it. A ping hands control back: `jmap_event_source_next` gives `Change(frame)` or `Ping`, so a std caller checks its own stop condition at the server's ping pace, as master's shutdown `AtomicBool` allowed. `JmapEventSource` is `#[must_use]`, and `JmapClientStd` closes the stream of a source dropped unclosed when its next request runs. No URL in an error message or in `JmapSession`'s `Debug` carries its userinfo or query (`JmapUrlLog`, now in src/rfc8620.rs; logs keep the port). `JmapClientError::http_send_error` walks the source chain to the `HttpSendError`. `JmapClientAsync` requires `Send` only, as io-http's `HttpClientAsync`. Every one-call request is built by `jmap_request_one`, the JSON sent unchanged.

Capabilities moved: responses ("An Event Source is read frame by frame": the scenarios "A server sending only pings" and the dropped source added), requests ("Secrets stay out of Debug and logs": URLs logged without userinfo, query or fragment), client (`http_send_error`, `Send` only).

Verified by tests failing on the code before each fix: `pings_hand_control_back`, `dropped_event_source_is_closed_at_the_next_request`, the `redirect_error_keeps_no_userinfo*`, `invalid_url_error_keeps_no_userinfo_nor_query` and `debug_keeps_no_url_secret` tests; `http_send_error_tells_the_network_from_a_refusal`, `email_get_tells_lost_connection_from_refusal`, `mailbox_set_tells_lost_connection_from_refusal` and `session_redirect_closing_the_connection_is_followed_on_a_new_one` added; the one-call request refactor keeping the existing tests untouched.

Left open for the owner (the archived tasks.md, "Review findings left for the owner"): the session cloned per method, the default network profile on every request, the trait pair gated on `std`, a stream id read on the wrong client.
