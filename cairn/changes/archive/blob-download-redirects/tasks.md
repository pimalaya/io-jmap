---
cairn: tasks
change: blob-download-redirects
---

- [x] `jmap_blob_download` on `http_redirect_follow`, `JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS`, the https downgrade refused unasked, the module and trait docs (`JmapClient`, `JmapClientAsync`). Check: the coroutine builds over io-http's `Http`, which carries `RedirectDecide`, so `JmapClient::blob_download` and `JmapClientAsync::blob_download` need no change.
- [x] Tests, src/rfc8620/blob_download.rs and tests/client.rs, listed in the log entry. Check: each fails on ab3114b (a `git archive` copy with the new tests), but `a_redirect_without_location_reads_as_its_status`, which pins what was right, and `a_redirect_leaving_https_is_refused_unasked`, which fails on this code with the downgrade check removed.
- [x] Fold into cairn/spec (responses.md, client.md, coroutines.md), log, CHANGELOG **BREAKING**. Check: `cairn/verify.sh`.
