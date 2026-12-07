---
cairn: tasks
change: family-rulings-2026-12-07
---

# Tasks

- [x] Baseline: 316 tests passed and 2 ignored, 125 guard hits
- [x] Merge src/script.rs and tests/script/mod.rs into tests/scripted/mod.rs
- [x] Move the public-API tests of src/ to tests/, keep the private-item one
- [x] Rename `JmapClientStdConnectOptions` to `JmapClientConnectOptions`
- [x] Split src/client.rs into client/error.rs, client/connect.rs, client/std.rs
- [x] Fix the doc examples, README, lib.rs and the client spec
- [x] Guard at zero hits: headers, imports, item order
- [x] Gates: tests, clippy, feature checks, doc, cairn/verify.sh
