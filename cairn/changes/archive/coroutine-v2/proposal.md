---
cairn: change
id: coroutine-v2
status: landed
created: 2026-12-05
---

# io-jmap on io-free, over io-http's exchange request

## Why

The owner ruled on 2026-12-05 (io-free cairn/changes/family-migration, "Owner rulings, 2026-12-05 evening") that every Pimalaya protocol crate moves to io-free, one coroutine model per crate, applications being io-free hosts. io-http now defines `HttpSend` (a request and its `NetProfile` up, an owned response back), the streaming requests, and `HttpLayer`, which answers them over io-free's network requests with one connection per origin. io-jmap is the first HTTP API crate to move, and the template for io-webdav, io-msgraph, io-gmail and the Google trio.

Master io-jmap drives its own state machines (`JmapCoroutine::resume`, `JmapYield::WantsRead/WantsWrite`, `JmapRedirectYield`, `jmap_try!`) over io-http 0.9's `Http11Send`, each of its 49 coroutines repeating the HTTP plumbing; its std client wraps one boxed stream, so a blob URL on another host needs a second client of the caller's own.

## What

- Every coroutine becomes a plain `async fn` named after its struct (`JmapMailboxGet` gives `jmap_mailbox_get`), taking `Io<V>` and the arguments of master's `new`, bounded by `Yields<HttpSend>` only. One exchange, `jmap_send`, posts a JMAP request and reads its response; the generic `jmap_get`, `jmap_set`, `jmap_changes`, `jmap_query` and `jmap_query_changes` (and their `_send` variants, for pre-built requests) decode it; every per-type coroutine wraps one of them or `jmap_send` itself. Outputs lose `keep_alive`: connections are the host's.
- Redirects come back as values (`HttpRedirect::from_response`): the session discovery follows one keeping its origin, five times at most, itself; every other coroutine fails with `UnexpectedRedirect(url)`.
- The Event Source becomes `jmap_event_source_open` (an unbounded `HttpStreamOpen`), `jmap_event_source_next` (pieces of the body fed to io-http's `SseFrameParser` until the next StateChange or ping) and `jmap_event_source_close`. The caller stops between frames, each ping handing control back; a host stops a read in flight by interrupting it. The shutdown `AtomicBool` and the chunk bound go.
- `JmapClient`/`JmapClientAsync`, a trait pair written once by a macro, every method a default over `run` plus three accessors (session, credential, blob bound), on io-imap's model (owner ruling P5); `JmapClientStd` implements it over io-http's `HttpClientStd`, the layer keeping one connection per origin over pimalaya-stream's `NetHost`, reads bounded by 60 s.
- The TLS features go (`rustls-ring`, `rustls-aws`, `native-tls`, `vendored`), as in io-imap and io-http: the application enables a provider on pimalaya-stream. `default` is `client` and `std`.
- io-free, io-http and pimalaya-stream come by `[patch.crates-io]` git pins on their `coroutine-v2` branches (owner ruling P6); deny.toml allows those sources.

Out of scope tonight: an io-pim backend (a later step), a per-coroutine `NetProfile` parameter (see tasks.md, left for the owner).
