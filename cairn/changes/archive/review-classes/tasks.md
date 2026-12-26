---
cairn: tasks
change: review-classes
---

# Tasks

- [x] Test first: `http_send_error_is_none_for_a_refusal` (src/client.rs: a blob download to `ftp://` and one with a credential holding a line break, both through io-http's real layer, and a `Transport` wrapping `UrlMissingHost`), seen failing on the code before with `BlobDownload(Send(UrlUnsupportedScheme("ftp")))`
- [x] `JmapClientError::http_send_error` returns `None` when the `HttpSendError` found is refused (`HttpSendError::is_refused`), its doc saying so
- [x] Test first: the `redirect_error_keeps_no_userinfo_nor_query` tests of send.rs, blob_upload.rs and blob_download.rs, `redirect_error_keeps_no_userinfo` of session_get.rs and `invalid_url_error_keeps_no_userinfo_nor_query` of event_source/subscribe.rs also check the `Debug` of the error, each seen failing on the code before
- [x] Hand-written `Debug` for `JmapSendError`, `JmapSessionGetError`, `JmapBlobUploadError`, `JmapBlobDownloadError` and `JmapEventSourceError`, the URL shown through `JmapUrlLog`
- [x] CHANGELOG, spec folded (client.md, requests.md), log written

## Review findings left for the owner

- None of the request-body class: io-jmap logs no request or response body at trace (the only `trace!` outside a `JmapUrlLog` is an ignored event's name).
- [ ] `cargo build --no-default-features --all-targets` fails: the unit tests of src/lib.rs, src/rfc8620.rs, src/rfc8621/email.rs, src/rfc8620/event_source.rs and src/calendars/, and every target of tests/, use io-free and io-http without the `client` feature. Not touched by this change; the plain `--no-default-features` build (the bare core) passes.
