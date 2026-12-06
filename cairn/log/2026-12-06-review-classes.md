---
cairn: log
change: review-classes
landed: 2026-12-06
---

# Refusals and redirect URLs

The fresh reviews of io-gmail and io-msgraph on 2026-12-06 found two classes shared by the three API crates on io-http's `HttpSend`. `JmapClientError::http_send_error` now gives `None` for a request refused before any byte of it was sent (io-http's new `HttpSendError::is_refused`: an unsupported scheme, a URL with no host, a head that cannot be serialised), so that `Some` means a failure of the exchange itself (`Connect`, `Net`, a `Send` reading the response), as in io-gmail and io-msgraph. The `Debug` of `JmapSendError`, `JmapSessionGetError`, `JmapBlobUploadError`, `JmapBlobDownloadError` and `JmapEventSourceError` is written by hand and shows its URL through `JmapUrlLog`, without userinfo, query or fragment, as its message did; the fields keep the full URL.

Capabilities moved: client ("The client trait pair runs coroutines over Http", a refusal scenario added), requests ("Secrets stay out of Debug and logs", the `Debug` of an error carrying a URL).

Verified by tests seen failing on the code before: `http_send_error_is_none_for_a_refusal` (a download to `ftp://` and one with a credential breaking the head, through io-http's real layer), and the five redirect and invalid-URL tests now checking the `Debug` too.
