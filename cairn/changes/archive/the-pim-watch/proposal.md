---
cairn: change
id: the-pim-watch
status: landed
created: 2026-12-22
---

# The io-pim watch

## Why

io-pim's `pim_watch` (io-pim cairn/spec/watch.md) runs a backend's `PimWatch` with its retry, backoff and session events, and io-imap implements it for IMAP. Carillon's JMAP watch still holds its own rounds, event stream, backoff and the relist that follows `cannotCalculateChanges`: moving them under `PimWatch` lets every watcher of the family run JMAP collections through `pim_watch` the way it runs an IMAP mailbox. Carillon v1.0.0 is the reference: one session and one Event Source for the mail, the contacts and the calendar of an account, and a failed round tried once more on a fresh session before the session is reported lost.

## What

- `impl PimWatch for JmapPimConfig` (pim feature), watching the collections of the params, of any domain, on one session.
- The cursor `JmapPimWatchState` (serializable): one `JmapPimWatchedState` per collection, with the JMAP type, the collection id, the state and the ids held with their keywords. A failure never drops it.
- The wait: one Event Source for the types watched when `poll` is unset, pinged every `idle` (30 s by default), opened again with the id of the last event read; a sleep of `poll` between two rounds otherwise. A session with no Event Source and no poll fails coded `unsupported`.
- A round: `/changes` while `hasMoreChanges`, the ids read through `/get` in chunks of `maxObjectsInGet` (500 at most), the changes emitted as one `PimEvent::Changes` before the state advances. `cannotCalculateChanges` lists the collection again, state first, and emits the difference.
- A stale session: a round failing on a session that served a reading ends with `PimWatchEnd::Renew`, and so does an Event Source refused the credential or lost as it reopens. Opening a session belongs to `pim_watch`, a binding holding no secret.
- Codes: a network failure is `disconnected`, an HTTP 401 `secret`, a refusal of the Event Source read by its status.
- The mailbox is looked up by name, then name ignoring case, then id or role, in the watch alone: the capabilities keep their lookup.
