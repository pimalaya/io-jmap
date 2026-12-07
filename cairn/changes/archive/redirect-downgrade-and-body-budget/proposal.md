---
cairn: change
id: redirect-downgrade-and-body-budget
status: landed
created: 2026-12-07
---

# Redirects never leave https, and their bodies share the bound

## Why

The fresh review of blob-download-redirects (2026-12-07) left two points the owner then ruled to fix before io-jmap's 1.0.0:

- `jmap_session_get` followed a redirect from https to plain http whenever its host decided to: the credential went in clear, and the `InsecureUrl` check, tested on the last hop's scheme, was then skipped, so a session listing http URLs was accepted. Through io-http's layer this could not happen (the proposal is `Stop`); a host deciding itself was exposed. `jmap_blob_download` already refused it.
- Every hop of a redirect chain asked the whole `max_len`, so a hostile server could make the client read six times the blob's bound (256 MiB each by default), one redirect body after another.

## What

1. `jmap_session_get` refuses a redirect from https to another scheme with `UnexpectedRedirect(url)`, without asking the host, as `jmap_blob_download` does. io-http's `http_redirect_follow` refuses it too since io-http 3b6785f; both guards stay.
2. The bound is shared by the chain: each hop of `jmap_blob_download` and `jmap_session_get` asks what the bodies read before it left of the bound (the blob's `max_len`, io-http's default for the session), so a chain reads the bound once at most. A redirect body carries nothing the coroutines read, so a server sending a large one only spends the budget of the response it redirects to. io-http's `HttpSend` reads a body whole before the coroutine sees the status, so a separate small cap on 3xx bodies would need the streaming requests, which hosts such as the Android bridge do not answer: the shared budget bounds the total with the request the coroutines already ask.
3. Re-locked on io-http 3b6785f; serde_json to 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650).
