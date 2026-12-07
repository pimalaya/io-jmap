---
cairn: delta
change: redirect-downgrade-and-body-budget
---

## ADDED Requirements

None.

## MODIFIED Requirements

### Requirement: Session discovery follows a redirect that stays put
In responses.md: each hop asks what the bodies read before it left of io-http's default body bound, and a redirect from https to another scheme SHALL fail with `UnexpectedRedirect(url)` without asking the host. Scenario added: a discovery redirected to plain http.

### Requirement: A blob download follows a redirect as its host decides
In responses.md: each hop asks what the bodies read before it left of the blob's `max_len` (was: every request asking the blob's `max_len`), so a chain reads `max_len` bytes at most. Scenario added: redirect bodies filling the bound.

### Requirement: Blob downloads take their own limit
In responses.md: the failure is `Send(Send(BodyTooLarge(n)))`, `n` the bound left to the hop that crossed it (`max_len` with no redirect).

## REMOVED Requirements

None.
