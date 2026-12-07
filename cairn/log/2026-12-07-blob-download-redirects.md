---
cairn: log
change: blob-download-redirects
landed: 2026-12-07
---

# A blob download asks its host about a redirect

`jmap_blob_download` follows a redirect as the session discovery does: bounded by `Yields<HttpSend> + Yields<HttpRedirectDecide>`, it asks io-http's `http_redirect_follow`, proposing `FollowWithAuth` on the same origin and `Stop` on another, follows as the host decides (the credential only on `FollowWithAuth`), five times at most (`JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS`), each hop keeping `max_len`. A redirect from https to another scheme fails with `UnexpectedRedirect` without asking, io-http's helper following it as decided otherwise. Through io-http's layer (`JmapClientStd`), a same-origin redirect is now followed and another still fails. The docs of `JmapClient` and `JmapClientAsync` name the blob download beside the session discovery.

Tests in src/rfc8620/blob_download.rs: the host saying stop, a same-origin follow carrying the credential, a cross-origin `FollowWithoutAuth` carrying none, a credential once dropped staying dropped when a later hop returns to the API origin with `FollowWithAuth`, every redirect status (301, 302, 303, 307, 308) followed, the bound kept on every hop, the five-redirect bound, the layer replying the proposal; each fails on ab3114b. A 3xx without `Location` reading as `HttpStatus` passes there and here, pinning what was already right. The https downgrade test passes on ab3114b (nothing was followed) and fails on this code with the check removed. tests/client.rs: `blob_download_follows_a_redirect_on_its_origin_only`, through `JmapClientStd` on loopback servers, a same-origin redirect followed and a cross-origin one failing with no connection to its target; fails on ab3114b.

Capabilities moved: responses (added "A blob download follows a redirect as its host decides"; the session requirement no longer lists the download among the coroutines following none), client ("A host never follows a redirect" names the blob download), coroutines (the blob download's bound).

Left open:

- The Android bridge MUST change its `Jmap::download` (android rust/src/client/jmap.rs:178-213) in the same update as its io-jmap pin bump: past this change a cross-origin 302 reaches the bridge's `HttpRedirectDecide` answer (`Trust(CrossOrigin::Refuse)`) first, so its CDN fallback on `UnexpectedRedirect` is never reached. The bridge's decide answer must follow the CDN without the credential, its own loop going.
- Owner question: every hop reads its 3xx body up to the blob's `max_len`, so a hostile server can make the client read six times `max_len` across a redirect chain. A small cap on redirect bodies would bound it, against the spec's "every request asks the blob's `max_len`".
- `jmap_session_get` lacks the https downgrade guard this change adds: a host deciding to follow an https-to-http redirect lands the discovery on http, and the `InsecureUrl` check, which tests the last hop's scheme, is then skipped. io-http's `http_redirect_follow` refuses no downgrade at all, so every caller needs its own guard until it does.
