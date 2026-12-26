---
cairn: log
change: coroutine-v2
landed: 2026-12-05
---

# io-jmap on io-free, over io-http's exchange request

io-jmap left its own state machines (`JmapCoroutine::resume`, `JmapYield`, `JmapRedirectYield`, `jmap_try!`) over io-http 0.9's `Http11Send`, each of its 49 coroutines repeating the HTTP plumbing, for plain `async fn`s on io-free bounded by `Yields<HttpSend>` only, named after the structs they replace (`JmapMailboxGet` gives `jmap_mailbox_get`). One exchange, `jmap_send`, posts a JMAP request and reads its response; the generic `jmap_get`, `jmap_set`, `jmap_changes`, `jmap_query`, `jmap_query_changes` (and their `_send` variants) decode it. Outputs lost `keep_alive`, connections being the host's. Redirects come back as values: `jmap_session_get` follows a same-origin one five times at most, now whatever the connection (the host reopens it), every other coroutine failing with `UnexpectedRedirect(url)`. The Event Source became `jmap_event_source_open`, `jmap_event_source_next` and `jmap_event_source_close` over io-http's streaming requests and `SseFrameParser`, and io-jmap's own chunk bound (`JMAP_DEFAULT_MAX_CHUNK_LEN`, `ChunkTooLarge`) went with its chunk decoder. The `JmapClient`/`JmapClientAsync` trait pair is written once by a macro, every method a default over `run`; `JmapClientStd` runs over io-http's `HttpClientStd`, one connection per origin over pimalaya-stream's `NetHost`, reads bounded by 60 s. The TLS features and `vendored` went: the application picks a provider on pimalaya-stream.

Capabilities moved:

- coroutines (new): "Every method is an async fn asking HttpSend" added.
- client (new): "The client trait pair runs coroutines over Http" and "The std client keeps one connection per origin" added.
- requests: "A blob content type stays in its header", "The Host header comes from the URL", "A header value cannot split a request head", "An event source subscription can resume" and "Secrets stay out of Debug and logs" modified; "A method is addressed to a named account" renamed to the functions (its account check now fails before any request).
- responses: "An Event Source is read frame by frame" added; "Responses are bounded", "Event source frames are bounded", "Event source frames carry their id", "Session discovery follows a redirect that stays put" and "Blob downloads take their own limit" modified; the other requirements renamed to the functions, behaviour unchanged.
- calendars: coroutine names renamed to the functions, behaviour unchanged.

Verified by the change's tasks: of master's 216 unit and integration tests, 214 kept under their names on scripted hosts (src/script.rs, with `layered` running a coroutine inside io-http's real layer over canned bytes, and tests/script/mod.rs), two renamed with their reason (`chunk_over_max_chunk_len_returns_chunk_too_large` became `chunk_over_a_mebibyte_streams_in_pieces`, `session_get_refuses_a_redirect_closing_the_connection` became `session_get_follows_a_redirect_closing_the_connection`); the 49 doc examples rewritten (50 now); new tests for the exchange, same-origin redirects, the Event Source's streams, the trait pair, and tests/client.rs `requests_share_one_connection_per_origin` on a real `NetHost`.

Left open, outside this change: master's unreachable variants and strict list decoding kept as they were, two files' `// NOTE:` comments, pings past the std client's 60 s read timeout, and re-locking Cargo.lock against the git pins once io-http's branch is pushed (all in the archived tasks.md).
