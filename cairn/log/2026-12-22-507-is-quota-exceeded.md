---
cairn: log
change: 507-is-quota-exceeded
landed: 2026-12-22
---

# HTTP 507 is quota-exceeded

A request or session read the server answers with HTTP 507 (Insufficient Storage, RFC 4918 section 11.5) is coded `quota-exceeded` by the binding, where it fell to `backend`: Carillon v1.0.0, which read the status itself, coded a JMAP session refused with 507 so, and its move onto the endpoints lost it. Trivial fix, no proposal; the tests of the session read and of a refused request check it, and fail without it. Capability moved: pim.
