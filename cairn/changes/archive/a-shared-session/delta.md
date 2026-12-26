---
cairn: delta
change: a-shared-session
---

## ADDED Requirements

### Requirement: A method shares the session with its coroutine
The `session` accessor of `JmapClient` and `JmapClientAsync` SHALL give the session as an `Arc<JmapSession>` and `set_session` SHALL take one, `session_get` wrapping the session it read. A method needing the session SHALL hand its coroutine a clone of that `Arc` (`context`) and never a copy of the session, whose capability and account maps are JSON trees: `run` borrowing the client mutably, a coroutine cannot borrow the client's own. The coroutines SHALL keep taking `&JmapSession`. `JmapClientStd` SHALL hold its `session` as an `Option<Arc<JmapSession>>`, and `JmapClientStd::from_parts` SHALL take an `Arc<JmapSession>`. The credential is copied on each call.

#### Scenario: Two calls on one client
- GIVEN a client holding a session
- WHEN `mailbox_get` then `email_get` run
- THEN each run starts with the session held twice, by the client and by the coroutine, and the client holds the same allocation after both

## MODIFIED Requirements

## REMOVED Requirements
