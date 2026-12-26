---
cairn: log
change: pim-integration-tests-on-fastmail
landed: 2026-12-20
---

# The pim flow on the Fastmail token of CI

The first CI run of tests/pim.rs passed on Stalwart and, on Fastmail, every step up to the submission and its delivery, then failed on the vacation response: the session of the CI token does not advertise `urn:ietf:params:jmap:vacationresponse`. The vacation step is now required on Stalwart and skipped on Fastmail when the capability is refused as unsupported. The failed run left its two scratch mailboxes on the account; the flow now first deletes any `io-jmap-pim-<ts>` mailbox older than an hour, so a run in flight keeps its own.

Capability moved: testing.
