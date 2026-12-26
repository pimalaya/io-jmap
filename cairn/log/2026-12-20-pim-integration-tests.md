---
cairn: log
change: pim-integration-tests
landed: 2026-12-20
---

# The pim binding under integration tests

The `pim` module, the one Himalaya runs, had only unit tests, and the shared integration flow (tests/common.rs) never sent a message nor touched an identity or the vacation response. tests/pim.rs closes both gaps: one flow, run by `stalwart` on the container of tests/stalwart.sh and by `fastmail` on the Fastmail test account, drives every capability of `JmapPimConfig` through io-pim's `PimRun` (mailboxes listed, created, renamed and deleted; a message added, listed, read, flagged, searched, copied, deleted and moved; a submission to the account itself, the identity, drafts and sent mailboxes looked up, found in the sent mailbox then delivered to the inbox; the vacation response set, read back and restored). CI runs it in both jobs (`cargo test --features pim --test pim <server> -- --ignored`). io-process-std and pimalaya-config join the dev-dependencies, io-process-std pinned on its master.

Capability moved: testing.
