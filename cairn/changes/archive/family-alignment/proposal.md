---
cairn: change
id: family-alignment
status: landed
created: 2026-12-06
---

# One API shape across the io-free family

## Why

The cross-crate review of 2026-12-06 found the io-free ports drifting in shape, each drift costing an application host that implements several trait pairs one more rule to learn. The owner ruled on every item the same day: io-free's change family-alignment (~/code/pimalaya/io-free/cairn/changes/family-alignment/proposal.md, section "Owner rulings, 2026-12-06") holds the items and the rulings. io-http landed its part first (its change family-alignment, `coroutine-v2` head 910c308); io-jmap builds on it.

## What

The rulings applied here, by number:

- 3: every coroutine keeps asking the default profile; the trait docs say the host stamps it (`HttpYield::set_profile`).
- 3a: the trait docs say the coroutines read with no deadline of their own; `JmapClientStd` keeps relying on `HttpClientStd`'s deadlines (already 60 s).
- 5: nothing to change in shape: `http_auth() -> &SecretString` and constructors taking a `SecretString` were already io-jmap's. `JmapClientStdConnectOptions` keeps its name, `JmapClientStd::connect` existing (the ruling names options after a `connect` where there is one).
- 6: `JmapClientError::http_send_error` becomes the two-arm call of io-http's `http_send_error`, answering as before.
- 7: the trait docs carry the redirect paragraph adapted from io-oauth's, and the client spec the requirement that a host hands a 3xx back unchanged and never follows it.
- 7b: `jmap_session_get` asks `HttpRedirectDecide` through `http_redirect_follow`, proposing `FollowWithAuth` on the same origin and `Stop` on another, keeping its bound of five; through io-http's layer, which replies the proposal, its behaviour is unchanged.
- 8: `JmapUrlLog` goes; every URL prints through io-http's `HttpUrlLog` (query keys kept, values redacted, userinfo marked). io-http becomes a dependency of the bare crate, with no feature, since `JmapSession`'s `Debug` prints its URLs without `client`.
- 9: `JmapClientStd` no longer overwrites the layer's ALPN with the empty `tls.rustls.alpn` of the default options: it offers `http/1.1`, a non-empty list replacing it.
- 10: the `client` module (the trait pair, `JmapClientError`, `IO`) builds under `client`, with no std; `JmapClientStd` and its options stay under `std`. The integration tests declare their features, so `--no-default-features --all-targets` builds (the open task of review-classes).
- 11: `send_raw` becomes `raw`; no coroutine or method has a plural target.
- 13: the scripted hosts (src/script.rs, tests/script/mod.rs) take the family's shape: `RedirectDecide` answered with the next `decide` reply, or with the proposal as the layer does, `Run::decides`.

Rulings 4 and 12 do not concern io-jmap.
