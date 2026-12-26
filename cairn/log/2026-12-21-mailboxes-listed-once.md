---
cairn: log
change: mailboxes-listed-once
landed: 2026-12-21
---

# Mailboxes listed once per session

`JmapClientState` keeps the mailboxes listed to resolve a mailbox (`mailboxes`, a non-public field, under the `pim` feature), and a `Mailbox/set` of the binding forgets them. Himalaya v3.0.0 kept them in its client; on the endpoints each resolution listed again, `message delete` sending up to five `Mailbox/get`.

A mailbox made elsewhere is found once the session is opened again, which io-pim's endpoint does after a failed call, as v3.0.0 did. Capability moved: pim.
