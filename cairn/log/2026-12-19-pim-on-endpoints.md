---
cairn: log
change: pim-on-endpoints
landed: 2026-12-19
---

# The pim binding on io-pim's endpoints

io-jmap follows io-pim's changes the-account-layer (the binding shape) and endpoints-by-delegation (the endpoint holding the session and the secret, the capability traits in a `Send` and a local variant), both in ~/code/pimalaya/io-pim/cairn/changes. There is no change folder here: io-pim's endpoints-by-delegation drives it. Commits, local on `coroutine-v2`, io-pim and io-http as path patches until they are pushed (io-http for `HttpLayer::handles`, its local 9f49620):

- b1bbef8 lends the session: the capabilities are implemented on `JmapPimConfig` with `type Session = JmapClientState`, `JmapPimBackend` and its `session` method are gone, and `PimSessionOpen` builds the state from the secret given in clear and reads the session resource, `session_keep` does nothing and `session_close` closes the connections. `JmapPimAuth` names how the secret becomes the header (`Header`, `Bearer`, `Basic { username }`), its `PimSecretKey` fields gone. A 401 on the session read fails coded `secret` where it yielded `PimSecretForget`; no `PimSecretGet` is asked.
- d08aa04, 39ed7dd and cf1f3f2 take the params structs and give the output structs of io-pim (mailboxes; messages and flags; envelope search and vacation). `PimMailboxes::aliases` is left empty and `PimFlagged::spellings` gives each flag as its keyword.
- 5922f68 connects every exchange with the configuration's profile: `JmapPimConfig::profile` and `JmapClientState::profile`, which `JmapClientState::run` stamps on each request it answers through its own pump, where it ran io-http's `http_layer`.
- 1bbe826 builds on io-pim's `Send` capability traits: no source change, the impls' futures already `Send`; io-process joins the patches io-pim's secret source needs.
- 7d8b92e patches pimalaya-config, io-fs and io-notify for io-pim's secret.

Spec moved:

- pim (new capability): "The binding is the configuration", "The session opens with the secret in clear", "Every exchange connects with the configuration's profile" and "The session is kept and closed" added.
- client: "The extension traits run the commands on a catalogue" answers each request with the state's `HttpLayer` on the state's profile, in place of io-http's `http_layer`, and gains the scenario "The state's profile"; "The state keeps one connection per origin" names `JmapClientState::profile`.

The capabilities themselves (search lowering, mailbox resolution, the send through the drafts and sent mailboxes, the vacation response) are described by the doc comments of src/pim.rs and its unit tests, not yet by this spec.
