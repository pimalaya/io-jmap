---
cairn: change
id: blob-download-redirects
status: landed
created: 2026-12-07
---

# A blob download asks its host about a redirect

## Why

`jmap_blob_download` failed every redirect with `UnexpectedRedirect`, its vocabulary bounded by `Yields<HttpSend>` alone, so a host had no say. A server may hand its blobs out from another host behind a redirect (a CDN), and the Android app follows that redirect itself in its glue (android rust/src/client/jmap.rs, `Jmap::download`), a loop of bare GETs past the credential's origin that the library could own. The wave 4 plans of 2026-12-07 found the gap; the owner asked for the fix the same day, before io-jmap's 1.0.0, since the signature changes.

## What

`jmap_blob_download` follows a redirect as `jmap_session_get` does: bounded by `Yields<HttpSend> + Yields<HttpRedirectDecide>`, it asks io-http's `http_redirect_follow`, proposing `FollowWithAuth` on the same origin and `Stop` on another, follows as the host decides (the credential going along only on `FollowWithAuth`), five times at most (`JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS`) whatever the host answers, each hop keeping the blob's `max_len`. A redirect from https to another scheme fails with `UnexpectedRedirect` without asking: io-http's `http_redirect_follow` would follow it as decided, and the credential or the blob would go in clear. A host delegating to io-http's layer, which replies the proposal (`JmapClientStd`), follows a same-origin redirect and fails another, where it failed both before. The upload is unchanged: io-http never follows the redirect of a POST.
