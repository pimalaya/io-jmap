---
cairn: delta
change: blob-download-redirects
---

## ADDED Requirements

### Requirement: A blob download follows a redirect as its host decides
In responses.md. `jmap_blob_download` SHALL answer a redirect (301, 302, 303, 307, 308, `HttpRedirect::from_response`) by asking `HttpRedirectDecide` through io-http's `http_redirect_follow`, proposing `FollowWithAuth` when it keeps the scheme, host and port and `Stop` otherwise, and SHALL follow it as the host decides, the credential going along only on `FollowWithAuth`, five times at most (`JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS`) whatever the host answers, every request asking the blob's `max_len`. A redirect from https to another scheme SHALL fail with `UnexpectedRedirect(url)` without asking the host. A redirect not followed, or a sixth one, SHALL fail with `UnexpectedRedirect(url)`. Through io-http's layer, which replies the proposal, a same-origin redirect is followed and any other fails.

#### Scenario: A blob served from another host
- GIVEN a download URL answering with a 302 to `https://cdn.example.com/blob`
- WHEN the host decides `FollowWithoutAuth`
- THEN the second request goes to the CDN without `Authorization`, and the blob is returned

#### Scenario: A redirect leaving https
- GIVEN a download URL over https answering with a 302 to an `http` URL
- WHEN `jmap_blob_download` reads it
- THEN it fails with `UnexpectedRedirect` and the host is not asked

## MODIFIED Requirements

### Requirement: Session discovery follows a redirect that stays put
In responses.md, its last sentence: `jmap_send` and `jmap_blob_upload` SHALL follow none, failing with `UnexpectedRedirect(url)` (a 3xx carrying no usable location reads as its status, `HttpStatus`); `jmap_blob_download` leaves that list.

### Requirement: A host never follows a redirect
In client.md: the host SHALL answer `HttpRedirectDecide` to decide a redirect the session discovery or a blob download asks about, or leave it to io-http's layer.

### Requirement: Every method is an async fn asking HttpSend
In coroutines.md: the session discovery and the blob download bound their vocabulary by `Yields<HttpSend> + Yields<HttpRedirectDecide>`.

## REMOVED Requirements

None.
