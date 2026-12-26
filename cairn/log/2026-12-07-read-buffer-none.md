---
cairn: log
change: read-buffer-none
landed: 2026-12-07
---

# The pumps over Http hold no read buffer

A cleanup from the coroutine-v2 audit of 2026-12-06. io-http's `Http` vocabulary has no read request, yet each pump over it here was given a `ReadBuffer::new(1, 1)` no byte ever reached. io-free has `buffer::ReadBufferNone` for such a pump since 840cad1, which allocates nothing: the example of src/lib.rs, the scripted hosts of src/script.rs and tests/script/mod.rs (`script` and `request` in each) and tests/alloc.rs now run over `ReadBufferNone::default()`. `layered` in src/script.rs pumps the network requests and keeps its buffers. The allocation guard of tests/alloc.rs counts from after its pump is built, so its count is the same. Cargo.lock takes io-free 840cad1 for the type.

Capabilities moved: none. No library code changed, only an example and test hosts, so no test was added: `cargo test --all-features` passes as it did.
