---
cairn: delta
change: contacts-on-io-pim
---

# Delta

Into cairn/spec/pim.md, but the modified requirement, in cairn/spec/testing.md.

## ADDED Requirements

### Requirement: The contacts of the account behind `vcard`
With the `pim` and `vcard` features, `JmapPimConfig` SHALL serve io-pim's address book and card capabilities (RFC 9610) on the session the mail is served on, `CAPABILITIES` stating each: the id of an address book created is the server's, an address book carries no colour, a version is compared before the write and not by the server. Without `vcard` it SHALL implement the same traits, each refused as `unsupported`, and state none of them. It SHALL serve no card search in either case.

#### Scenario: A build without `vcard`
- GIVEN io-jmap built with `pim` alone
- WHEN `card_list` runs
- THEN it fails coded `unsupported` and no request is sent

### Requirement: Each domain asks for its own account when called
`session_open` SHALL require neither the mail nor the contacts capability of the session resource. A capability SHALL look the account of its own domain up when it runs, and fail before any request when the session names none.

#### Scenario: An account without mail
- GIVEN a session resource naming an account for `urn:ietf:params:jmap:contacts` alone
- WHEN the session opens, then `addressbook_list` and `mailbox_list` run
- THEN the address books are listed, and `mailbox_list` fails with no request sent

### Requirement: Address books
`addressbook_list` SHALL give the AddressBooks in the server's order, the id standing for a missing or empty name, the default one by `isDefault`. `addressbook_create` and `addressbook_update` SHALL refuse a colour before any request, and `addressbook_create` SHALL fail coded `permission-denied` before any request when the contacts capability of the account states `mayCreateAddressBook: false`. `addressbook_delete` SHALL destroy the AddressBook with `onDestroyRemoveContents`.

#### Scenario: An account that may not create address books
- GIVEN an account stating `mayCreateAddressBook: false`
- WHEN `addressbook_create` runs
- THEN it fails coded `permission-denied` and no request is sent

### Requirement: A card page is cut over the places the query found
`card_list` SHALL ask `ContactCard/query` for the page alone and one card more, whose place alone tells that others follow, in queries no wider than the session's `maxObjectsInGet`, until the page is full, a query lists nothing, or the total (else a query short of its limit) says the listing ended. A card the query found and its get did not SHALL hold its place without an item; one without an id SHALL hold it too, with an error coded `card-unreadable`. A page of no card SHALL ask nothing. The first query of a listing failing or finding no card SHALL be followed by one `AddressBook/get`: an address book not held fails coded `addressbook-not-found`, the refusal of the query its cause, and one held gives the empty listing or the refusal.

#### Scenario: A page followed by another
- GIVEN an address book of 20 cards and a page of 3 past the first 6
- WHEN `card_list` runs
- THEN the query asks 4 cards from position 6, and the page tells that others follow

#### Scenario: An address book that does not exist
- GIVEN a server answering the query with no card
- WHEN `AddressBook/get` answers the id as `notFound`
- THEN `card_list` fails coded `addressbook-not-found`

### Requirement: A card acts within the address book named
A ContactCard SHALL be read as a vCard (`JmapContactCard::to_vcard`), and only when the `addressBookIds` of the card hold the address book named; `card_get`, `card_update` and `card_delete` SHALL otherwise fail coded `card-not-found`, nothing written. `card_update` SHALL patch the card read just before (`JmapContactCard::update_from_vcard`). `card_delete` SHALL read `addressBookIds` alone unless given a version. `card_add` SHALL refuse contents that are no UTF-8 vCard before any request.

#### Scenario: A card of another address book
- GIVEN a card whose `addressBookIds` name `b2` alone
- WHEN `card_delete` names it in `b1`
- THEN it fails coded `card-not-found` and no `ContactCard/set` is sent

### Requirement: The version of a card is the digest of its JSON
JMAP versioning no object of its own, the version of a card SHALL be the BLAKE3 digest, in lowercase hex, of the JSON serde_json writes for its `JmapContactCard`: `id`, `addressBookIds`, then the members of the card by key. It is the one Cardamum 1.0.0 prints: a version saved from it SHALL still match. An update or a delete given a version SHALL compare it, double quotes around either ignored, with the version of the card read just before, and fail coded `precondition-failed` with nothing written when they differ; a write landing between that read and the write is not caught.

#### Scenario: A version saved from Cardamum 1.0.0
- GIVEN the card `{"id":"c1","addressBookIds":{"b1":true},"@type":"Card","name":{"full":"Jane Doe"},"uid":"abc","version":"1.0"}`, its members in any order
- WHEN it is read
- THEN its version is `b610e5e0c6b2c3165e74896ddb4dc4d5df9069443cebec18b846061b8959f112`

### Requirement: A refused collection or item write
A write of an address book or a card the server refuses SHALL be worded `JMAP <object> <verb> rejected: <type>`, the properties named, then the description without its trailing dots, as the server sent it, and coded by the type of its SetError: `forbidden` `permission-denied`, `overQuota` `quota-exceeded`, `rateLimit` `rate-limited`, `notFound` the not found of the object, else `backend`. A card update or delete refused as `notFound` SHALL be a card not found with that refusal as its cause. A card add refused under `backend` or `notFound` SHALL read the address book, one not held failing coded `addressbook-not-found` with that refusal as its cause. A card write refused for the `vCardProps` member SHALL name the vCard properties it held, and SHALL NOT be sent again without it: the binding gives no note.

#### Scenario: A property JSContact has no place for
- GIVEN a vCard carrying `X-FOO` and a server refusing `vCardProps`, as Stalwart 0.16 and Fastmail do
- WHEN `card_add` runs
- THEN it fails coded `backend`, its text ending `the card carries X-FOO, which JMAP has no home for on this server`, and nothing is created

## MODIFIED Requirements

### Requirement: Tests on two levels
A unit test SHALL live in src/, in the `#[cfg(test)] mod tests` closing the file of the item it tests, and touch no network: a pure function, a type's serde or `Display`, an error built directly, a decision lifted out of a coroutine or the client state. A test driving a coroutine of the public API by hand (each request of `Http` answered in process with a canned reply, no socket, no catalogue, no peer) SHALL live in tests/, grouped by topic into a few binaries (rfc8620, rfc8621, rfc9610, calendars), one inline module per coroutine or type, sharing the one hand driver of tests/scripted/mod.rs. A test installing a process-global instrument (tests/logs.rs, a capturing `log::set_logger`; tests/alloc.rs, a counting `#[global_allocator]`) SHALL live alone in its binary and drive by hand. The integration flow (tests/common.rs, run by tests/stalwart.rs on the Stalwart container of tests/stalwart.sh and by tests/fastmail.rs on the Fastmail test account, ignored, run by CI) SHALL run the commands of `JmapRun` on an `app!` over io-net-std and io-env-std. The io-pim flow (tests/pim.rs, behind the `pim` feature, the same two servers, ignored, run by CI) SHALL run every capability of `JmapPimConfig` through io-pim's `PimRun` on an `app!` over io-net-std, io-env-std and io-process-std: the mailbox capabilities, a message added, listed, read, flagged, searched, copied, deleted and moved, a submission to the account itself found in the sent mailbox and delivered to the inbox, and the vacation response set then restored (required on Stalwart, skipped on Fastmail, whose CI token does not carry its scope), each scratch item removed, a scratch mailbox an earlier run left removed once an hour old. With the `vcard` feature beside it, the contact flow (tests/contacts/mod.rs, run by the same binary) SHALL run every contact capability in an address book it creates and deletes on Stalwart, in the default one on Fastmail, which refuses the creation, and SHALL be skipped there when the token does not reach the contacts. No net module standing in for a server SHALL be mounted in a test catalogue, but tests/net/mod.rs for `commands_run_as_send_futures` (tests/client.rs) until an async net host serves `ServeAsync<Net, _>` (owner question). No item SHALL be made public for a test, and production code SHALL hold no test code.

#### Scenario: A test needing a private type
- GIVEN the test of `onSuccessUpdateEmail`, which serialises the private `EmailSubmissionSetRequest`
- WHEN the tests are sorted
- THEN it stays in src/rfc8621/email_submission/set.rs

#### Scenario: A session policy
- GIVEN the client state closing the streams of the Event Sources dropped unclosed
- WHEN it is tested
- THEN the choice of which leases to forget and which streams to close is the pure `jmap_event_source_take_dropped`, unit tested in src/rfc8620/event_source/subscribe.rs, not a run on a fake network
