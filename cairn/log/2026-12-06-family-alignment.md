---
cairn: log
change: family-alignment
landed: 2026-12-06
---

# The family's API shape

io-jmap applied the owner's rulings of 2026-12-06 on the family's API shape (io-free cairn/changes/family-alignment), on io-http's `coroutine-v2` head 910c308.

- `jmap_session_get` asks io-http's `HttpRedirectDecide` through `http_redirect_follow` before following a redirect, proposing `FollowWithAuth` on the same origin and `Stop` on another, five redirects at most whatever the host decides. Through io-http's layer, which replies the proposal, it behaves as before; a host may now follow `https://fastmail.com/.well-known/jmap` to `www.fastmail.com`, with or without the credential.
- `JmapUrlLog` is gone: every URL prints through io-http's `HttpUrlLog`, query keys kept with their values redacted. io-http is a dependency of the bare crate (no feature) for `JmapSession`'s `Debug`.
- The `client` module (the trait pair, `JmapClientError`, `IO`) builds under `client` with no std; the integration tests declare their features, so `--no-default-features --all-targets` builds.
- `JmapClientStd` offers `http/1.1` through ALPN by default instead of nothing.
- `send_raw` is `raw`; `http_send_error` calls io-http's walk; the trait docs say the host stamps the profile, bounds the reads and never follows a redirect.
- Both scripted hosts take the family's shape.

Capabilities moved: client (the trait pair; added: a host never follows a redirect, the std client offers HTTP/1.1), responses (session discovery and redirects), requests (secrets stay out of Debug and logs), coroutines (bounds).

Verified by the six new tests of src/rfc8620/session_get.rs and `client::tests::std_client_offers_http11_unless_the_options_name_protocols`, which failed on the old ALPN copy; every earlier test kept but `rfc8620::tests::url_log_keeps_no_userinfo_query_nor_fragment`, removed with `JmapUrlLog`.
