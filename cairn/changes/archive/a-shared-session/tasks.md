---
cairn: tasks
change: a-shared-session
---

# Tasks

- [x] Test first: `a_method_shares_the_session_with_its_coroutine` (src/client.rs: the scripted client counts the holders of its session as each run starts), seen failing on the code before with `[1, 1]` where `[2, 2]` is expected
- [x] `session` returns `Option<&Arc<JmapSession>>`, `set_session` takes an `Arc<JmapSession>` and `context` returns a clone of the `Arc`, on `JmapClient` and `JmapClientAsync`
- [x] `JmapClientStd::session` holds an `Option<Arc<JmapSession>>`, `from_parts` takes an `Arc<JmapSession>`
- [x] The test clients (`Scripted`, `Detached`) follow
- [x] CHANGELOG, spec folded (client.md), log written
