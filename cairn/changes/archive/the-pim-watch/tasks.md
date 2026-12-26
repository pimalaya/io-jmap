---
cairn: tasks
change: the-pim-watch
---

- [x] src/pim/watch.rs: `JmapPimWatchState`, `JmapPimWatchedState`, `impl PimWatch for JmapPimConfig`
- [x] Several collections on one session, one Event Source, the cursor replaced once all are read
- [x] `PimWatchEnd::Renew` for a session gone stale, the cursor kept on every failure
- [x] HTTP 401 coded `secret`, the Event Source's refusals coded by status
- [x] Mailbox lookup of the watch: name, name ignoring case, id or role
- [x] `JmapClientState::sources` reachable from the crate, the watch registering the source it opens
- [x] io-time as an optional dependency of `pim`, io-time-std for the tests
- [x] Unit tests by hand in src/pim/watch.rs
- [x] tests/pim.rs: `stalwart_watch` on the local Stalwart
- [x] Spec folded (pim, testing), log, CHANGELOG
