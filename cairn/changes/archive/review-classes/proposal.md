---
cairn: change
id: review-classes
status: landed
created: 2026-12-06
---

# Refusals and redirect URLs, the classes the API crate reviews found

## Why

The fresh reviews of io-gmail and io-msgraph on 2026-12-06 found two defect classes shared by the three API crates on io-http's `HttpSend`, io-jmap included:

1. `JmapClientError::http_send_error` gave `Some` for a request refused before any byte of it was sent: a download URL with the `ftp` scheme gave `Some(UrlUnsupportedScheme("ftp"))`, a credential holding a line break `Some(Send(InvalidRequest(..)))`. Its doc promised that a caller tells a network failure from a refusal; a caller retrying on `Some` would retry a request that fails the same way every time.
2. The `Debug` of the errors carrying a URL (`UnexpectedRedirect(Url)` of `JmapSendError`, `JmapSessionGetError`, `JmapBlobUploadError` and `JmapBlobDownloadError`, `InvalidUrl(String)` of `JmapEventSourceError`) was derived, printing the URL's password and query, when their message already left them out.

## What

- io-http gains `HttpSendError::is_refused` (an unsupported scheme, a URL with no host, a head that cannot be serialised, an unknown stream). `JmapClientError::http_send_error` gives `None` for such an error: it gives `Some` only for a failure of the exchange itself (`Connect`, `Net`, a `Send` reading the response). io-gmail and io-msgraph apply the same rule.
- The five error enums get a hand-written `Debug` showing their URL through `JmapUrlLog`, as io-msgraph's `MsgraphSendError` does; the fields keep the full URL.

Capabilities: client (the `http_send_error` requirement), requests (secrets out of `Debug`). No coroutine and no wire byte change.
