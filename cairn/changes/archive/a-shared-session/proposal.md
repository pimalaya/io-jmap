---
cairn: change
id: a-shared-session
status: landed
created: 2026-12-06
---

# A session shared with the coroutines, not copied on every call

## Why

The coroutine-v2 audit of 2026-12-06 found `JmapClient::context` (and its async twin) cloning the whole `JmapSession` before every trait method. The copy is there because `run(&mut self, ..)` cannot lend the client's own session to the coroutine it runs. `JmapSession` holds its capability and account maps as `serde_json::Value` trees, so each call paid a deep copy, where master built its request from `&JmapSession` with none.

## What

The client shares its session in place of copying it:

- The `session` accessor of `JmapClient` and `JmapClientAsync` returns `Option<&Arc<JmapSession>>`, and `set_session` takes an `Arc<JmapSession>` (`alloc::sync::Arc`, the crate being no_std with alloc). `session_get` wraps the session it read, and still returns `&JmapSession`.
- `context` returns `(Arc<JmapSession>, SecretString)`, a clone of the `Arc`: a call costs a reference count.
- `JmapClientStd::session` is an `Option<Arc<JmapSession>>`, and `JmapClientStd::from_parts` takes an `Arc<JmapSession>`.

The coroutines keep taking `&JmapSession`. `run`, `IO` and the credential (copied on each call) do not move.

## Out of scope

The other per-call copies of the client methods (the credential, the `since_state` and `from_account_id` strings, and what each coroutine copies out of the session: the account id, the API URL), listed for the owner in the hand-back of this change.
