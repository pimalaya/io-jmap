---
cairn: log
change: a-shared-session
landed: 2026-12-06
---

# A session shared with the coroutines

The coroutine-v2 audit of 2026-12-06 found `JmapClient::context` and its async twin cloning the whole `JmapSession` before every trait method: `run(&mut self, ..)` cannot lend the client's own session to the coroutine it runs, and the session holds its capability and account maps as `serde_json::Value` trees, so each call paid a deep copy where master built its request from `&JmapSession` with none.

The client now shares its session. The `session` accessor of the trait pair returns `Option<&Arc<JmapSession>>`, `set_session` takes an `Arc<JmapSession>` (`session_get` wraps the session it read, and still returns `&JmapSession`), and `context` returns a clone of the `Arc`, so a call costs a reference count. `JmapClientStd::session` is an `Option<Arc<JmapSession>>` and `JmapClientStd::from_parts` takes an `Arc<JmapSession>`. The coroutines keep taking `&JmapSession`; `run`, `IO` and the credential, copied on each call, did not move.

Capabilities moved: client ("A method shares the session with its coroutine" added).

Verified by tests: `a_method_shares_the_session_with_its_coroutine`, seen failing on the code before (`[1, 1]` holders where `[2, 2]` is expected); no other test changed but the two test clients' accessors.

Left for the owner: an implementor outside the crate follows the two signatures (Himalaya's host in src/jmap/client.rs), and the other per-call copies (the credential, the `since_state` and `from_account_id` strings, the account id and the API URL each coroutine copies out of the session) stay as they are.
