---
cairn: change
id: family-rulings-2026-12-07
status: landed
created: 2026-12-07
---

# The family rulings of 2026-12-07

## Why

The owner ruled on io-smtp on 2026-12-07, and several rulings reach the whole family (io-free cairn/changes/family-migration, section "Owner rulings, 2026-12-07"). io-jmap takes four of them, io-smtp being the reference.

## What

- Tests (ruling 1): src/script.rs and tests/script/mod.rs merge into tests/scripted/mod.rs; every test going through the public API leaves src/ for tests/, as inline modules of rfc8620.rs, rfc8621.rs, calendars.rs, client.rs and a new rfc9610.rs. One test reads a private type and stays in src/.
- Naming (ruling 2): `JmapClientStdConnectOptions` becomes `JmapClientConnectOptions`, the options holding pimalaya-stream's `Tls` and `Proxy` and no blocking runtime.
- Client split (ruling 3): src/client.rs keeps the trait macro, the traits, `IO` and `jmap_map`; `JmapClientError` moves to client/error.rs, the options to client/connect.rs, `JmapClientStd` to client/std.rs. No re-export.
- Layout guard (ruling 5): .github/scripts/check-rust-layout.sh passes: module headers, one `io_http` import per block, the errors first, inherent impls before trait impls, consts under the imports.

No `connect` feature: the options' default reads io-http's `HTTP_READ_TIMEOUT`, which the pinned io-http gates on its `std` (pulling pimalaya-stream's `net`), and the family dropped the crates' own read timeouts for io-http's on 2026-12-06. client/connect.rs stays behind `std` until io-http's split frees the constant; widening its gate then breaks nobody.
