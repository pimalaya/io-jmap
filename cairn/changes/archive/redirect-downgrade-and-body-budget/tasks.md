---
cairn: tasks
change: redirect-downgrade-and-body-budget
---

- [x] `jmap_session_get` refuses an https downgrade unasked. Check: `session_get::tests::a_redirect_leaving_https_is_refused_unasked` fails with the guard removed (the host is asked).
- [x] The chain shares the bound in `jmap_blob_download` and `jmap_session_get`. Check: `blob_download::tests::a_redirect_body_counts_against_the_bound`, `a_chain_of_redirects_reads_the_bound_at_most` (through io-http's layer) and `session_get::tests::a_redirect_body_counts_against_the_bound` fail with the budget removed; `a_followed_redirect_keeps_the_bound` unchanged (an empty redirect body leaves the bound whole).
- [x] Re-lock on io-http 3b6785f and serde_json 1.0.157. Check: `git diff Cargo.lock` moves io-http's source and serde_json alone; `cargo deny --locked check`.
- [x] Fold into cairn/spec/responses.md, log, CHANGELOG. Check: `cairn/verify.sh`.
