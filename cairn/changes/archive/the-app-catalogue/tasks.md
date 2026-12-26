---
cairn: tasks
change: the-app-catalogue
---

# Tasks

- [x] Manifest: `std` feature and pimalaya-stream dropped, io-free-hosts dev-dependency (`std`, `env`, `rustls-ring`) with its git pin on master, io-proxy and stream pins dropped, deny.toml sources updated
- [x] src/client/std.rs and src/client/connect.rs removed; `JmapRun`, `JmapRunAsync` and `JmapClientState` in src/client.rs; `Transport` out of `JmapClientError`
- [x] The Event Source lease ungated from `std` (the `client` feature gates its module)
- [x] tests/scripted/mod.rs on io-free master's named params, its net requests matched with a fallback arm; tests/scripted/net.rs, a net module for test catalogues
- [x] tests/client.rs on blocking and async catalogues; tests/common.rs, tests/stalwart.rs (fallible `HttpAuthBasic::new`) and both examples on io-free-hosts
- [x] Doc examples of every coroutine module on the commands; README, src/lib.rs header, AGENTS.md, CHANGELOG
- [x] Spec folded (client.md, testing.md), log written, change archived
- [x] fmt, clippy `--all-targets -D warnings` (default, all, no features), tests (default, all, no features), doc `-D warnings`, layout guard, cairn/verify.sh
