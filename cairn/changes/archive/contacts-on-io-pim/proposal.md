---
cairn: change
id: contacts-on-io-pim
status: landed
created: 2026-12-21
---

# Contacts on io-pim

## Why

Cardamum moves onto io-pim's endpoints (its cairn, changes/on-endpoints). `JmapPimConfig` serves the mail alone, and Cardamum's JMAP adapter still lives in the application.

## What

The contact capabilities on the same `JmapPimConfig` and the same session, behind `pim` and `vcard`, doing what Cardamum 1.0.0 does over JMAP: the same requests in the same order, the same pages, texts, codes and versions.

## Decisions

- **One configuration, one session.** Opening a session never required the mail capability; each capability asks for the account of its own domain when it runs, which a test now states.
- **The traits are implemented without `vcard`,** empty, so an enum of endpoints compiles in every build.
- **`blake3` comes with `pim`.** Placed in `vcard`, it would be built by a caller wanting the conversion alone.
- **The texts of a refusal are not sanitised,** unlike those of the mail: Cardamum 1.0.0 gives them as the server sent them in JSON and makes them safe on the terminal.
- **A refused `vCardProps` member stays an error.** Cardamum 1.0.0 does not send the write again without it, so no note is given.
- **Shared with a calendar binding** (src/pim/collection.rs): the refusal of a write, the right to create a collection, the version, the window of a query.

## Bugs of Cardamum 1.0.0 kept

- A server answering more cards than the limit asked: the last one leaves the page, the others past it stay without a body.
- An update whose vCard changes nothing still sends an empty patch.
- A delete destroys the card in every address book holding it, not in the one named alone.
