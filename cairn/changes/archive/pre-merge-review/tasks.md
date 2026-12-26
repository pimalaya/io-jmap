---
cairn: tasks
change: pre-merge-review
---

# Tasks

- [x] Errors written by hand in the 53 error types of src/ (thiserror removed from Cargo.toml); no `Display` prints a wrapped error; the generic `Send` and `Method` variants keep their inner errors as sources; `JmapSendError::Request`, `QueryMethod` and `GetMethod` return the server's problem as their source
- [x] Test `client::tests::no_error_message_repeats_its_source`, seen failing on the code before ("JMAP send failed: HTTP send failed: connect: ..." above "HTTP send failed: connect: ...")
- [x] Tests updated to the new messages: `rfc8620::send::tests::problem_details_return_request_error` (the problem now the source), `rfc9610::contact_card::vcard::tests::invalid_vcard_is_refused` ("Invalid vCard", its parse error the source), tests/rfc8621.rs `mailbox_query_method_error`, `mailbox_query_http_error` and `email_query_method_error` (reading the whole chain), tests/calendars.rs `calendar_get_method_error` (matching `JmapGetError::Method`)
- [x] `JmapSessionGetError::InsecureUrl` and its check in `jmap_session_get`; tests `an_https_session_naming_http_urls_is_refused` (seen failing on the code before: the downgraded session was accepted), `an_http_session_keeps_its_http_urls`, `insecure_url_error_keeps_no_query`
- [x] Resend paragraph in the `JmapClient` doc, `JmapClientAsync` naming it
- [x] Request bodies checked: no trace prints one (only URLs, through `HttpUrlLog`)
- [x] io-proxy pinned on `coroutine-v2`, allowed in deny.toml; Cargo.lock re-locked (io-free, io-http, io-proxy, pimalaya-stream on their pushed heads); `rust-version` 1.92
- [x] CHANGELOG `[Unreleased]`: the redirect entries folded, every item past tense, entries for the errors, the https refusal and the MSRV
- [x] Spec folded (client.md, responses.md), log written, change archived

## Left

- [ ] Re-lock io-http once its pre-merge fixes are pushed: this lock still names io-http a9cc39d, which derives its errors.
