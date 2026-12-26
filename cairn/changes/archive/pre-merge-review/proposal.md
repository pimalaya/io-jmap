---
cairn: change
id: pre-merge-review
status: landed
created: 2026-12-06
---

# Pre-merge review fixes

## Why

The coherence review of 2026-12-06, run before `coroutine-v2` is squashed into master, found in io-jmap: 158 error messages printing the error they also returned as `source()` (GUIDELINES crate-009), so that a refused connect read "Network request failed" three times through `JmapClientStd::connect`, and every error derived with thiserror (crate-008); a session fetched over https free to name `http` URLs, to which every method call, upload, download and event source then sent the bearer in clear; a CHANGELOG `[Unreleased]` holding two contradicting entries on `jmap_session_get`'s redirects and items opening with noun phrases; trait docs silent on which requests a host resends; `JmapClientStdConnectOptions` kept against the family's `XClientStdOptions` with no reason written; and no io-proxy pin, which pimalaya-stream's `net` code needs from its `coroutine-v2` branch.

## What

- Every error is written by hand (`Display`, `Error`, the former `From` impls kept), thiserror leaves Cargo.toml, and no `Display` prints the error it wraps. The generic coroutines' `Send` and `Method` variants read "send request" and "method call refused" and keep `JmapSendError` and `JmapMethodError` as their source, rather than becoming transparent, so that a caller downcasting the chain (Himalaya does) still finds them; `JmapSendError::Request` and the batched queries' `QueryMethod` and `GetMethod` return the server's problem as their source instead of printing it. `JmapClientError` stays transparent, as before.
- `jmap_session_get` refuses with the new `JmapSessionGetError::InsecureUrl` a session fetched over https whose `apiUrl`, `downloadUrl`, `uploadUrl` or `eventSourceUrl` names another scheme; a URL naming no scheme (an empty template) is left alone, a session fetched over plain http read as before.
- The trait docs and cairn/spec/client.md say that a host resends only a safe request, every method call and upload being a POST written once.
- cairn/spec/client.md records why `JmapClientStdConnectOptions` keeps its name: `JmapClientStd::connect` takes it. The owned `ids: Vec<String>` arguments of the trait methods, a low finding from before the port, stay.
- io-proxy is pinned on `coroutine-v2`, allowed in deny.toml, and the lock re-locked on the family's pushed heads. The MSRV is 1.92, the family's single one.
- The CHANGELOG `[Unreleased]` folds the two `jmap_session_get` redirect entries into the true one and opens every item with a past-tense summary.

Capabilities: client, responses.
