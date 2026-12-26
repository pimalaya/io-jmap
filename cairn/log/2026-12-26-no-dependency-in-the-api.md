---
cairn: log
change: no-dependency-in-the-api
landed: 2026-12-26
---

# No dependency in the API

The audit before the merge listed every type of another crate the public API names: each one makes a breaking release of that crate one of this one.

- The error of vcard-rs is boxed as `Box<dyn Error + Send + Sync>` in `JmapContactCardVcardError::Parse`, its message printed as before. No caller of the family matched on it.
- The converters keep vcard-rs in their signatures: a card is what they take and give.

Capabilities touched: responses.
