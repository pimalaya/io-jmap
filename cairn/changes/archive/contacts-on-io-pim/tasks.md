---
cairn: tasks
change: contacts-on-io-pim
---

# Tasks

- [x] src/pim/collection.rs: the parts a domain of collections and items shares
- [x] src/pim/contact.rs: the ten contact traits, empty without `vcard`
- [x] `JmapSetItemError` on the set errors of AddressBook and ContactCard
- [x] Unit tests by hand (the driver moved to src/pim/hand.rs), the version against two fixed digests of Cardamum 1.0.0
- [x] Contact flow in tests/pim.rs, run on Stalwart 0.16; the Fastmail case compiled only
- [x] Spec folded, log written
- [ ] First CI run of the Fastmail case, whose token may lack the contacts scope
