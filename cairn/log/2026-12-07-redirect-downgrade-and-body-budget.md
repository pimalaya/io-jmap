---
cairn: log
change: redirect-downgrade-and-body-budget
landed: 2026-12-07
---

# Redirects never leave https, and their bodies share the bound

`jmap_session_get` refuses a redirect from https to another scheme without asking its host, as `jmap_blob_download` does, so a session read over http can no longer slip past the `InsecureUrl` check through a host that would follow it. A redirect chain of `jmap_blob_download` and `jmap_session_get` now shares its body bound: each hop asks what the bodies read before it left, so a hostile server can no longer make the client read the bound once per hop (six times `max_len`). Re-locked on io-http 3b6785f, whose `http_redirect_follow` refuses the downgrade itself (the two guards stay), and serde_json 1.0.157 (RUSTSEC-2026-0649, RUSTSEC-2026-0650).

Tests: `session_get::tests::a_redirect_leaving_https_is_refused_unasked`, `a_redirect_body_counts_against_the_bound` (session and blob), `blob_download::tests::a_chain_of_redirects_reads_the_bound_at_most`, each failing on a copy with its rule removed.

## Capabilities moved

- [responses](../spec/responses.md): *Session discovery follows a redirect that stays put* (downgrade refused, shared bound, new scenario), *A blob download follows a redirect as its host decides* (shared bound, new scenario), *Blob downloads take their own limit* (the bound left in `BodyTooLarge`).

## Left open

- A separate small cap on 3xx bodies needs io-http's streaming requests (head before body); the shared budget bounds the total without them.
