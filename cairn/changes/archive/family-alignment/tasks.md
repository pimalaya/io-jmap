---
cairn: tasks
change: family-alignment
---

# Tasks

- [x] Re-lock io-http on its pushed `coroutine-v2` head (910c308)
- [x] Ruling 8: `JmapUrlLog` removed, `HttpUrlLog` at its eleven call sites; io-http a bare dependency; `debug_keeps_no_url_secret` and tests/logs.rs `logged_urls_carry_no_userinfo_nor_query` assert the new shown form, their secret assertions unchanged; `url_log_keeps_no_userinfo_query_nor_fragment` removed with the type it tested
- [x] Ruling 7b: `jmap_session_get` on `http_redirect_follow`; tests `redirects_ask_the_host_proposing_by_origin`, `host_following_another_origin_with_auth_sends_the_credential`, `host_following_another_origin_without_auth_drops_the_credential`, `host_stopping_a_same_origin_redirect_fails_it`, `redirects_bounded_whatever_the_host_decides`, `layer_answers_the_decision_with_the_proposal`; every earlier session test unchanged
- [x] Ruling 9: ALPN kept unless given; `std_client_offers_http11_unless_the_options_name_protocols`, seen failing on the old copy (`left: []`)
- [x] Ruling 10: `client` gating, `[[test]]` targets with `required-features`
- [x] Ruling 6: two-arm `http_send_error`, its two tests unchanged and passing
- [x] Ruling 11: `send_raw` to `raw`
- [x] Rulings 3, 3a, 7: trait docs
- [x] Ruling 13: both scripted hosts
- [x] CHANGELOG, README, lib.rs docs
- [x] Checks: fmt, test, clippy (all features, `--no-default-features`, `--no-default-features --features client`), doc, `--no-default-features --all-targets`
- [x] Spec folded, log written, change archived
