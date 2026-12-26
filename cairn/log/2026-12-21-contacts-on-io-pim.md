---
cairn: log
change: contacts-on-io-pim
landed: 2026-12-21
---

# The contacts served on io-pim's contract

`JmapPimConfig` serves io-pim's address book and card capabilities with the `vcard` feature, on the session the mail uses, as Cardamum 1.0.0 did in its own adapter: same requests, pages, texts, codes and card versions (the BLAKE3 digest of the card, checked against two values Cardamum 1.0.0 gave). Without `vcard` the traits are implemented and refuse. What a calendar binding will need too is in src/pim/collection.rs.

`AddressBook/set`, `ContactCard/set` and `ContactCard/copy` errors now implement `JmapSetItemError`, and `JmapPimConfig::set_error_code` gives the code of one by its type, so that the raw commands of an application hold no table of their own. The contact flow of tests/pim.rs passed on Stalwart 0.16, which refuses the `vCardProps` member as Fastmail does; the Fastmail case is compiled and has not run. tests/stalwart.sh takes its container name and port from `STALWART_NAME` and `STALWART_PORT`.

Capabilities moved: pim, testing.
