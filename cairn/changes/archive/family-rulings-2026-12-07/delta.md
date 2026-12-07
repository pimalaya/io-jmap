---
cairn: delta
change: family-rulings-2026-12-07
---

## ADDED Requirements

### Requirement: Public-API tests live in tests/
src/ SHALL hold only unit tests of private items; a test going through the public API SHALL live in tests/, grouped by topic into a few binaries, the scripted host in tests/scripted/mod.rs. No item SHALL be made public for a test.

## MODIFIED Requirements

### Requirement: The client trait pair runs coroutines over Http
The traits stay in src/client.rs, `JmapClientError` moves to client/error.rs (`client` feature), `JmapClientConnectOptions` to client/connect.rs and `JmapClientStd` to client/std.rs (`std` feature); no item is re-exported.

### Requirement: The std client keeps one connection per origin
`JmapClientStd::connect` takes `JmapClientConnectOptions`, renamed from `JmapClientStdConnectOptions`: the options name no runtime.

## REMOVED Requirements

None.
