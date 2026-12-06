---
cairn: log
change: pre-merge-review
landed: 2026-12-06
---

# Pre-merge review fixes

The coherence review of 2026-12-06 found io-jmap's 158 error messages printing the error they also returned as `source()`, so that a chain read each cause two or three times. Every error is now written by hand (GUIDELINES crate-008, thiserror removed) and says its own level only (crate-009). The generic coroutines' `Send` and `Method` variants read "send request" and "method call refused" and keep `JmapSendError` and `JmapMethodError` in the chain rather than going transparent, since callers downcast the chain to find them; `JmapSendError::Request` and the batched queries' method errors return the server's problem as their source.

A session fetched over https naming an `http` API, download, upload or event source URL is now refused with `JmapSessionGetError::InsecureUrl`: every request to those URLs carries the credential. The trait docs say which requests a host resends (a safe one only; a method call or an upload is written once). `JmapClientStdConnectOptions` keeps its name, `connect` taking it, now written in the spec. io-proxy is pinned on `coroutine-v2` for pimalaya-stream's `net` code, and the MSRV is 1.92, the family's single one.

Capabilities moved: client ("The std client keeps one connection per origin" names the options' reason; "A host resends only safe requests" and "An error message says its own level once" added), responses ("Request errors keep the problem the server named" shows the problem as the source; "A session fetched over https names https URLs" added).

Verified by tests: `no_error_message_repeats_its_source` and `an_https_session_naming_http_urls_is_refused`, both seen failing on the code before; six tests updated to the messages' new truth, none weakened, none renamed.

Left: re-lock io-http once its own pre-merge fixes are pushed.
