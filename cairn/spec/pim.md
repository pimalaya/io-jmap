---
cairn: spec
capability: pim
status: current
---

# io-pim binding

JMAP as a backend of io-pim's capability catalogue, behind the `pim` feature: `JmapPimConfig` serves the capabilities on the `JmapClientState` its caller lends, the session resource and the HTTP connections, opened with the secret given in clear. The mail is served by `pim` alone, the contacts with `vcard` beside it, the calendars with `ical`.

### Requirement: The binding is the configuration
With the `pim` feature, `JmapPimConfig` (the session resource URL, the ALPN protocols, a `JmapPimAuth`, the identity, drafts and sent mailbox ids a send goes through, and a `NetProfile`) SHALL implement io-pim's `PimBackend` with `type Session = JmapClientState`, keeping the session between calls (`KEEP` left true), `PimSessionOpen`, `PimCapabilities` and every capability trait in its `Send` variant, each future `Send`. Each capability SHALL take `&self`, the `JmapClientState` its caller lends (`&mut`) and the params struct of the capability, and SHALL give its output struct. The binding SHALL hold no session and ask its host no secret. `PimMailboxes::aliases` SHALL be empty, and `PimFlagged::spellings` SHALL give each flag written as its keyword (`$seen` for `\Seen`, a custom keyword as given).

#### Scenario: Flags spelled as keywords
- GIVEN the flags `\Seen`, `$Junk` and `Work` removed from an email of `inbox`
- WHEN `flag_write` runs
- THEN the `Email/set` patches `keywords/$seen` to null, the count is 1 and the spellings are `$seen`, `$junk` and `Work`

### Requirement: The session opens with the secret in clear
`PimSessionOpen::session_open(io, secret)` SHALL build a `JmapClientState` whose `Authorization` header `JmapPimAuth` makes of `secret`, given in clear (empty when none is): `Header` sends it as is, `Bearer` as an OAuth 2.0 bearer token (RFC 6750), `Basic { username }` as HTTP Basic in padded standard base64 (RFC 7617). The state SHALL offer the configured ALPN protocols and carry the configured `profile`, then read the session resource and keep it. A failed read SHALL close the state's connections, and SHALL fail coded `secret` when the server answers 401, else coded as any other request (403 `permission-denied`, 429 `rate-limited`, 507 `quota-exceeded`, else `backend`).

#### Scenario: HTTP Basic and the ALPN configured
- GIVEN a configuration authenticating with `Basic { username: "user" }`, its ALPN `h2`
- WHEN `session_open` runs with the secret `paéss`
- THEN the session resource is read with `Authorization: Basic dXNlcjpwYcOpc3M=`, and the state offers `h2` alone

#### Scenario: A credential refused
- GIVEN a server answering the session resource with 401
- WHEN `session_open` runs
- THEN it fails coded `secret` and the connection is closed

### Requirement: Every exchange connects with the configuration's profile
The session read, the method calls and the blob transfers of a session `session_open` opened SHALL connect with `JmapPimConfig::profile`, so that one catalogue serves several configurations, each on its own network settings.

#### Scenario: A profile configured
- GIVEN a configuration whose profile is `NetProfile(7)`
- WHEN `session_open` runs, then `mailbox_list` on the session it gave
- THEN both ask their connection with `NetProfile(7)`

### Requirement: The session is kept and closed
`JmapClientState` SHALL implement io-pim's `PimSession`: `handles` the connections of its HTTP layer, the streams' too, and never lost, the layer reconnecting itself. `session_keep` SHALL do nothing. `session_close` SHALL close every connection of the HTTP layer, a failure coded `session`.

#### Scenario: A session closed
- GIVEN a session opened on one connection
- WHEN `session_close` runs
- THEN its `handles` named that connection, and it is closed

### Requirement: The mailboxes listed once
A session SHALL list the mailboxes (`Mailbox/get`) the first time a mailbox name, role or id is resolved or the trash is looked for, and resolve the next ones from the list it keeps, a name missing from it refused coded `mailbox-not-found` without listing again. A `Mailbox/set` of the binding SHALL make the session forget the list, whatever the server answers. `mailbox_list` SHALL neither read the list kept nor fill it.

#### Scenario: Two mailboxes resolved, then one renamed
- GIVEN a session that listed the envelopes of `Work`
- WHEN it lists those of `Inbox`, then renames `Work`, then lists those of the new name
- THEN `Mailbox/get` is sent once before the renaming and once after it

### Requirement: A page from 1, page 0 read as the first
An envelope list and an envelope search SHALL read their page from 1, page 0 read as page 1 as io-imap reads it, the `Email/query` position the page before it times the size, saturating.

#### Scenario: Page 0
- GIVEN an envelope list of page 0, size 10
- WHEN the query is sent
- THEN its position is 0, as for page 1

### Requirement: The envelope of an email
`pim::jmap_pim_envelope` SHALL give the io-pim envelope of one `Email/get` object, the one the envelope listing and search give: its id, subject, addresses, size and `hasAttachment` as the server sent them; its date the `sentAt`; its `Message-ID` the first of `messageId` that is not empty once bare, its `In-Reply-To` every id of `inReplyTo` bare; its flags the keywords set, as io-pim's `pim_flags` keeps them, a keyword spelled twice keeping its last spelling in byte order.

#### Scenario: A keyword spelled twice
- GIVEN an email whose keywords are `$Seen`, `$seen`, `Work` and `work`, all set
- WHEN `jmap_pim_envelope` reads it
- THEN its flags are `$seen` then `work`

### Requirement: The contacts of the account behind `vcard`
With the `pim` and `vcard` features, `JmapPimConfig` SHALL serve io-pim's address book and card capabilities (RFC 9610) on the session the mail is served on, `CAPABILITIES` stating each: the id of an address book created is the server's, an address book carries no colour, a version is compared before the write and not by the server. Without `vcard` it SHALL implement the same traits, each refused as `unsupported`, and state none of them. It SHALL serve no card search in either case.

#### Scenario: A build without `vcard`
- GIVEN io-jmap built with `pim` alone
- WHEN `card_list` runs
- THEN it fails coded `unsupported` and no request is sent

### Requirement: Each domain asks for its own account when called
`session_open` SHALL require none of the mail, contacts and calendars capabilities of the session resource. A capability SHALL look the account of its own domain up when it runs, and fail before any request when the session names none.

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
A write of an address book or a card the server refuses SHALL be worded `JMAP <object> <verb> rejected: <type>`, the properties named, then the description without its trailing dots, as the server sent it, and coded by the type of its SetError: `forbidden` `permission-denied`, `overQuota` `quota-exceeded`, `rateLimit` `rate-limited`, `notFound` the not found of the object, else `backend`. `JmapPimConfig::set_error_code` SHALL give that code of any `JmapSetItemError`, `notFound` left `backend`, to an application that ran the set itself. A card update or delete refused as `notFound` SHALL be a card not found with that refusal as its cause. A card add refused under `backend` or `notFound` SHALL read the address book, one not held failing coded `addressbook-not-found` with that refusal as its cause. A card write refused for the `vCardProps` member SHALL name the vCard properties it held, and SHALL NOT be sent again without it: the binding gives no note.

#### Scenario: A property JSContact has no place for
- GIVEN a vCard carrying `X-FOO` and a server refusing `vCardProps`, as Stalwart 0.16 and Fastmail do
- WHEN `card_add` runs
- THEN it fails coded `backend`, its text ending `the card carries X-FOO, which JMAP has no home for on this server`, and nothing is created

### Requirement: The calendars of the account behind `ical`
With the `pim` and `ical` features, `JmapPimConfig` SHALL serve io-pim's calendar and event capabilities (draft-ietf-jmap-calendars) on the session the mail is served on, `CAPABILITIES` stating each: the id of a calendar created is the server's, events alone are written, one `UID` a document, a version is compared before the write and not by the server, and no scheduling message is asked for, the `send_updates` of a write not being read. Without `ical` it SHALL implement the same traits, each refused as `unsupported`, and state none of them. It SHALL serve no event search in either case.

#### Scenario: A build without `ical`
- GIVEN io-jmap built with `pim` alone
- WHEN `event_list` runs
- THEN it fails coded `unsupported` and no request is sent

### Requirement: A session without calendars is refused first
`pim::jmap_pim_calendars_check` SHALL refuse a session that does not advertise `urn:ietf:params:jmap:calendars` or names no account for it, coded `backend`, in the words Calendula 1.0.0 refuses one with when it opens. Every calendar capability SHALL run it before anything else, contents given included.

#### Scenario: A mail account
- GIVEN a session advertising mail alone
- WHEN `event_add` runs with contents that are no iCalendar
- THEN it fails naming `urn:ietf:params:jmap:calendars`, and no request is sent

### Requirement: Calendars
`calendar_list` SHALL give the Calendars in the server's order, the id standing for a missing or empty name, an empty description or colour being none, the default one by `isDefault`. `calendar_create` SHALL fail coded `permission-denied` before any request when the calendars capability of the account states `mayCreateCalendar: false`. `calendar_update` SHALL send the fields given alone, a null for one cleared, and nothing without any. `calendar_delete` SHALL destroy the Calendar with `onDestroyRemoveEvents`.

#### Scenario: A colour cleared
- GIVEN an update of `k1` clearing its colour alone
- WHEN `calendar_update` runs
- THEN the `Calendar/set` patches `k1` with `{"color": null}`

### Requirement: Events are listed by page or by window
`event_list` SHALL query the events of the calendar (`inCalendar`) by start then by `UID`, a series being one. A window SHALL go as `after` and `before`, its instants in UTC without a designator, the end excluded, with no limit; a page SHALL ask one event more than it holds, which tells that others follow; the events of a `UID` SHALL be every one of the calendar, the caller keeping those it wants. A query answered short SHALL be followed, from the events held, until the page is full, a query lists nothing, or the total is reached or missing. An event that does not convert SHALL be an error of the page coded `event-unreadable`, holding no place in it. A kind other than an event, and a page of none, SHALL ask nothing. A listing whose query fails or finds nothing SHALL read the calendar: one not held fails coded `calendar-not-found`, the refusal of the query its cause, and one held gives the empty listing or the refusal.

#### Scenario: A day in a zone
- GIVEN a window from `2026-09-30T22:00:00Z` to `2026-10-02T22:00:00Z`
- WHEN `event_list` runs
- THEN the filter is `after` `2026-09-30T22:00:00` and `before` `2026-10-02T22:00:00`, without a limit

#### Scenario: An event without an id amid a page of 2
- GIVEN a query answering an event, one without an id, then another, of 9
- WHEN `event_list` runs
- THEN the page holds two events and one error, and says that nothing follows

### Requirement: An event acts within the calendar named
A CalendarEvent SHALL be read as an iCalendar (`JmapCalendarEvent::to_ical`), a series as its master and its overrides, and only when its `calendarIds` hold the calendar named; `event_get`, `event_update` and `event_delete` SHALL otherwise fail coded `event-not-found`, nothing written. `event_update` SHALL patch the event read just before with what the document changes, never its `uid` nor the JMAP envelope, and send nothing for an empty patch. What the event holds and iCalendar has no word for, such as a role of a participant, SHALL ride the document it is read as (ical-rs writes it as a `JSPROP`), so that a document sent back as it was read changes nothing. `event_delete` SHALL read `calendarIds` alone unless given a version. A document SHALL be refused before any request when it does not parse, carries no `VEVENT`, holds anything but one JSCalendar event, or names a zone the time zone database does not know.

#### Scenario: A to-do
- GIVEN a document holding a `VTODO`
- WHEN `event_add` runs
- THEN it fails, its text ending `carry no VEVENT but VTODO`, and no request is sent

### Requirement: The version of an event is the digest of its JSON
The version of an event SHALL be the BLAKE3 digest, in lowercase hex, of the JSON serde_json writes for its `JmapCalendarEvent`. It is the one Calendula 1.0.0 prints: a version saved from it SHALL still match. An update or a delete given a version SHALL compare it, as it is given, with the version of the event read just before, and fail coded `precondition-failed` with nothing written when they differ; a write landing between that read and the write is not caught.

#### Scenario: A version saved from Calendula 1.0.0
- GIVEN the event `{"id":"e1","calendarIds":{"k1":true},"@type":"Event","version":"2.0","uid":"u1","title":"Standup","start":"2026-10-01T09:00:00","duration":"PT30M","updated":"2026-10-01T00:00:00Z"}`, its members in any order
- WHEN it is read
- THEN its version is `b7709ae3c412df33b3e5d604a5cac569834bcb1aaab892394cf5e773b7f118c5`

### Requirement: An event write refused for the `iCalendar` member goes without it
An event add or update refused with every property it names going through an `iCalendar` member, where the conversion keeps what JSCalendar has no place for, SHALL be sent again once without that member at any depth, an update whose patch held nothing else sending nothing. It SHALL give `PimNote::MemberRefused`, on the output or on the error that ends the write, naming what the member held: a property or a component by its iCalendar name in backticks, a property JSCalendar has in another form as ``the `DTEND` form of `duration` ``. Any other refusal, or a second one, SHALL fail the write, worded as a refused collection or item write, coded `event-invalid` when the server answers `invalidProperties`; one of an update or a delete answered `notFound` SHALL be an event not found with that refusal as its cause.

#### Scenario: A server refusing the member
- GIVEN an event carrying `X-FOO` and a server refusing `iCalendar`, as Fastmail does
- WHEN `event_add` runs
- THEN a second create without the member is sent, and the note names `` `X-FOO` ``

### Requirement: A set of collections is watched through io-pim
With the `pim` feature, `JmapPimConfig` SHALL implement io-pim's `PimWatch` on every collection of `PimWatchParams::collections`, of any domain (a mailbox, an address book, a calendar), on the one session it is lent; none SHALL fail coded `unsupported`. The cursor SHALL be `JmapPimWatchState`, serializable, holding one `JmapPimWatchedState` per collection in the order of the params: the JMAP type of its items (`Email`, `ContactCard`, `CalendarEvent`), its id, the state of its type and the ids it holds with their keywords. A mailbox SHALL be resolved by its exact name, else by the first name listed equal ignoring ASCII case, else as the capabilities resolve it (by id, then role), an id being possibly one letter, which is a name too; an address book or a calendar by id or by name ignoring case. One not found SHALL fail coded `mailbox-not-found`, `addressbook-not-found` or `calendar-not-found`. Two params naming the same collection SHALL be watched once.

A collection whose type and id the cursor holds SHALL keep its entry; any other (a new one, or one recreated under its name) SHALL be read silently, its state first, then its ids page by page (`maxObjectsInGet` and 500 at most), listed again from the start when the count misses the `total` and failing coded `backend` after three listings. The cursor SHALL be replaced only once every collection was resolved and read. The watch SHALL then emit `Watching`, once, and catch up on what moved in the collections it kept.

#### Scenario: A watch resumed
- GIVEN a cursor holding `m1` in a mailbox at state `s1`
- WHEN the watch runs and `Email/changes` answers `m2` created and `m1` updated, `$seen` set
- THEN it emits `Watching`, then one `Changes` of `Added(m2)` and `FlagsAdded(m1, $seen)`, and the cursor holds `s2`

#### Scenario: A collection added
- GIVEN a cursor holding a mailbox, and params naming an address book then that mailbox
- WHEN the watch runs
- THEN the address book is read silently, `Watching` is emitted once, the mailbox catches up, and the cursor holds both in the order of the params

#### Scenario: A reading that fails
- GIVEN params naming two collections, the second failing to resolve
- WHEN the watch runs
- THEN it fails, and the cursor is as it was lent

#### Scenario: An id that spells a name
- GIVEN a mailbox named `B` and another of id `b`
- WHEN the watch is asked `b`
- THEN it watches the one named `B`

### Requirement: The wait is the Event Source or the poll
With `poll` unset, the watch SHALL hold one Event Source of the session (RFC 8620 section 7.3) for the distinct types it watches, `closeafter=no`, pinged every `idle` (`JMAP_PIM_WATCH_PING`, 30 s, when unset), and SHALL read when it pushes, for the type of a watched collection, a state its entry does not hold. When the source ends or stays silent past the host's read deadline, the watch SHALL read what changed first, a server telling nothing of what happens while no source is open, then open another with the id of the last event read (`Last-Event-ID`). A source the server ended SHALL be followed by a pause before that reading, of `PIM_WATCH_FLOOR`, doubled for as long as the sources end with nothing read, up to the interval of the ping. With `poll` set, it SHALL sleep `poll` between two reads. A session naming no Event Source with `poll` unset SHALL fail coded `unsupported`. The source SHALL be registered on the state, so a source dropped unclosed is closed before the next command.

#### Scenario: A push of the watched state
- GIVEN a stream pushing a `Mailbox` state, then an `Email` state the cursor does not hold
- WHEN the watch of a mailbox waits
- THEN it reads on the second push only, and opens the next stream with `Last-Event-ID` of the last event read

#### Scenario: A source the server ends
- GIVEN a stream the server ends, a message arriving before another opens
- WHEN the watch waits
- THEN it pauses, reads the changes, emits the message, then opens the next stream

#### Scenario: Two domains
- GIVEN a watch of a mailbox and an address book
- WHEN the server pushes a `ContactCard` state the cursor does not hold
- THEN one stream was open for both types, and the changes emitted name the address book

### Requirement: A round emits once, then advances
A round SHALL read the collections in the order of the params, each through the `/changes` of its type for as long as the server answers `hasMoreChanges`, read the created and updated ids through `/get` in calls of `maxObjectsInGet` and 500 ids at most, and emit each answer's changes as one `PimEvent::Changes`, its `PimChanges` naming the domain and the collection as the params name it, before the entry takes its state, so an interrupted round emits nothing twice. An id no longer in the collection SHALL be `Removed` when the entry held it, an id the entry did not hold `Added`, a mail id it held SHALL give its keywords moved as `FlagsAdded` then `FlagsRemoved` (each keyword as `PimFlag::from_raw` reads it), and a card or an event it held `Edited`. A server answering `cannotCalculateChanges` (RFC 8620 section 5.2) SHALL make the watch list the collection again, its state first, and emit the difference with the entry: flags moved per id listed, then removals, then arrivals; JMAP ids outliving the state, the difference names the same items, an edit of a card or an event the gap hides untold.

#### Scenario: An expired state
- GIVEN a cursor holding `m1` and `m2` with `$seen`, and a server answering `cannotCalculateChanges`
- WHEN the listing names `m2` without `$seen` and `m3`
- THEN one `Changes` of `FlagsRemoved(m2, $seen)`, `Removed(m1)`, `Added(m3)` is emitted

### Requirement: A stale session is renewed, any other failure is coded
Once the session served the watch a reading (every collection read, those kept caught up), a round failing on it SHALL end the watch with `PimWatchEnd::Renew`, so that `pim_watch` opens another session at once, its credential resolved again; a round failing before that SHALL fail the watch. An Event Source refused the credential or lost to the network as it opens SHALL end the watch with `Renew` when the session held one before, and fail it otherwise; any other failure of the wait SHALL fail it. The watch SHALL keep the cursor whatever the failure, JMAP ids and states outliving the session.

A failure of the network (`JmapClientError::http_send_error` naming it) SHALL be coded `disconnected`, an HTTP 401 `secret`, and any other refusal as the capabilities code it (403 `permission-denied`, 429 `rate-limited`, 507 `quota-exceeded`, else `backend`), a refusal of the Event Source included. A wait the host interrupts (`NetError::Interrupted`, an interrupted sleep) SHALL end the watch with `PimWatchEnd::Interrupted`.

#### Scenario: A server gone
- GIVEN a watch whose first method call meets the end of the stream
- WHEN it runs
- THEN it fails coded `disconnected`

#### Scenario: A credential expired while watching
- GIVEN a watch whose collections were read, a later round answered HTTP 401
- WHEN the round fails
- THEN the watch ends with `Renew`, its cursor kept

#### Scenario: A session refused twice
- GIVEN a renewed session whose first round fails
- WHEN the watch runs on it
- THEN it fails, and does not ask for another session
