---
cairn: log
change: the-pim-watch
landed: 2026-12-24
---

# The io-pim watch

`JmapPimConfig` implements io-pim's `PimWatch` (src/pim/watch.rs) on every collection of the params, whatever their domains, on one session and one Event Source, or a sleep of `poll`. The cursor `JmapPimWatchState` holds one serializable `JmapPimWatchedState` per collection; it is replaced once every collection was read, and no failure drops it. Each answer of `/changes` is emitted as one `PimEvent::Changes` naming its collection before the entry advances; `cannotCalculateChanges` lists the collection again and emits the difference.

A round failing on a session that already served the watch ends with `PimWatchEnd::Renew`, as does an Event Source refused the credential or lost as it reopens: Carillon v1.0.0 tried such a round once more on a fresh session with its credential resolved again, silently, which a binding cannot do, holding no secret. A session that served nothing fails instead, so two renewals never follow each other without a reading. A network failure is `disconnected` and an HTTP 401 `secret`; the statuses of a refused Event Source, which the shared coding does not read, are coded in the watch.

A mailbox is looked up by name, then name ignoring case (v1.0.0's rule), then id or role, the name first because a server may hand out one-letter ids; the capabilities keep their lookup, id first. The Cargo patch points io-free and io-pim at the local checkouts until io-pim's watch of several collections is pushed. Unit tests by hand in src/pim/watch.rs, and `stalwart_watch` in tests/pim.rs on the local Stalwart. Capabilities moved: pim, testing.
