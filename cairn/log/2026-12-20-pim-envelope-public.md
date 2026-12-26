---
cairn: log
change: pim-envelope-public
landed: 2026-12-20
---

# The envelope of an email made public

Made the binding's envelope of an `Email/get` object public as `pim::jmap_pim_envelope`, so that Himalaya's raw `jmap email query` prints its own `Email/get` through the one conversion the envelope listing and search use, in place of a copy of its own (owner ruling 2026-12-20). Compared line by line with Himalaya v3's copy (git 7f046588, src/jmap/backend.rs), one difference was fixed here: of a keyword the server spells twice (`$Seen` and `$seen`), v3 kept the last in byte order and the binding the first; it now keeps the last. Capability moved: pim.
