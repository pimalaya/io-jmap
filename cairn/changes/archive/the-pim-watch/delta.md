---
cairn: delta
change: the-pim-watch
---

## ADDED Requirements

### Requirement: A set of collections is watched through io-pim
Capability: pim. With the `pim` feature, `JmapPimConfig` SHALL implement io-pim's `PimWatch` on every collection of `PimWatchParams::collections`, of any domain (a mailbox, an address book, a calendar), on the one session it is lent; none SHALL fail coded `unsupported`. The cursor SHALL be `JmapPimWatchState`, serializable, holding one `JmapPimWatchedState` per collection in the order of the params: the JMAP type of its items (`Email`, `ContactCard`, `CalendarEvent`), its id, the state of its type and the ids it holds with their keywords. A mailbox SHALL be resolved by its exact name, else by the first name listed equal ignoring ASCII case, else as the capabilities resolve it (by id, then role), an id being possibly one letter, which is a name too; an address book or a calendar by id or by name ignoring case. One not found SHALL fail coded `mailbox-not-found`, `addressbook-not-found` or `calendar-not-found`. Two params naming the same collection SHALL be watched once.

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
Capability: pim. With `poll` unset, the watch SHALL hold one Event Source of the session (RFC 8620 section 7.3) for the distinct types it watches, `closeafter=no`, pinged every `idle` (`JMAP_PIM_WATCH_PING`, 30 s, when unset), reopened with the id of the last event read (`Last-Event-ID`) when it ends or stays silent past the host's read deadline, and SHALL read when it pushes, for the type of a watched collection, a state its entry does not hold. With `poll` set, it SHALL sleep `poll` between two reads. A session naming no Event Source with `poll` unset SHALL fail coded `unsupported`. The source SHALL be registered on the state, so a source dropped unclosed is closed before the next command.

#### Scenario: A push of the watched state
- GIVEN a stream pushing a `Mailbox` state, then an `Email` state the cursor does not hold
- WHEN the watch of a mailbox waits
- THEN it reads on the second push only, and opens the next stream with `Last-Event-ID` of the last event read

#### Scenario: Two domains
- GIVEN a watch of a mailbox and an address book
- WHEN the server pushes a `ContactCard` state the cursor does not hold
- THEN one stream was open for both types, and the changes emitted name the address book

### Requirement: A round emits once, then advances
Capability: pim. A round SHALL read the collections in the order of the params, each through the `/changes` of its type for as long as the server answers `hasMoreChanges`, read the created and updated ids through `/get` in calls of `maxObjectsInGet` and 500 ids at most, and emit each answer's changes as one `PimEvent::Changes`, its `PimChanges` naming the domain and the collection as the params name it, before the entry takes its state, so an interrupted round emits nothing twice. An id no longer in the collection SHALL be `Removed` when the entry held it, an id the entry did not hold `Added`, a mail id it held SHALL give its keywords moved as `FlagsAdded` then `FlagsRemoved` (each keyword as `PimFlag::from_raw` reads it), and a card or an event it held `Edited`. A server answering `cannotCalculateChanges` (RFC 8620 section 5.2) SHALL make the watch list the collection again, its state first, and emit the difference with the entry: flags moved per id listed, then removals, then arrivals; JMAP ids outliving the state, the difference names the same items, an edit of a card or an event the gap hides untold.

#### Scenario: An expired state
- GIVEN a cursor holding `m1` and `m2` with `$seen`, and a server answering `cannotCalculateChanges`
- WHEN the listing names `m2` without `$seen` and `m3`
- THEN one `Changes` of `FlagsRemoved(m2, $seen)`, `Removed(m1)`, `Added(m3)` is emitted

### Requirement: A stale session is renewed, any other failure is coded
Capability: pim. Once the session served the watch a reading (every collection read, those kept caught up), a round failing on it SHALL end the watch with `PimWatchEnd::Renew`, so that `pim_watch` opens another session at once, its credential resolved again; a round failing before that SHALL fail the watch. An Event Source refused the credential or lost to the network as it opens SHALL end the watch with `Renew` when the session held one before, and fail it otherwise; any other failure of the wait SHALL fail it. The watch SHALL keep the cursor whatever the failure, JMAP ids and states outliving the session.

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

## MODIFIED Requirements

### Requirement: Tests on two levels
Capability: testing. As before, and the io-pim flow SHALL also watch a scratch mailbox on Stalwart (`stalwart_watch`, an `app!` over io-time-std and an events module beside the flow's): each watch polled and ended by its first sleep, an arrival, a flag set and a removal read from a state the server reads no changes from, each from the cursor the previous watch left.

## REMOVED Requirements
