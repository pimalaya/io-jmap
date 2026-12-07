---
cairn: spec
capability: client
status: current
---

# Clients

How a caller runs the methods without writing a host: the `JmapClient` and `JmapClientAsync` trait pair (`client` feature, no std), and the connect options and `JmapClientStd` over io-http's std client (`std` feature).

### Requirement: The client trait pair runs coroutines over Http
`JmapClient` and `JmapClientAsync` (src/client.rs), `JmapClientError` (src/client/error.rs) and `IO` SHALL build under the `client` feature with no std, `JmapClientConnectOptions` (src/client/connect.rs) and `JmapClientStd` (src/client/std.rs) under `std`, the options' default reading io-http's `HTTP_READ_TIMEOUT`, which io-http gates on its own `std`; no item is re-exported, so the paths are `client::error::JmapClientError`, `client::connect::JmapClientConnectOptions` and `client::std::JmapClientStd`. The pair SHALL each require `run`, running a coroutine over io-http's `Http` vocabulary, `session`, `set_session` and `http_auth`, and SHALL give every method as a default over them, from one list expanded twice, the passthrough named `raw`; the async twin SHALL require `Send` only, as io-http's `HttpClientAsync`, its futures `Send`. A method needing the session SHALL fail with `MissingSession` before any request when none was read. `JmapClientError::http_send_error` SHALL give the `HttpSendError` an exchange failed with (`Connect`, `Net`, or a `Send` reading the response), walking its source chain with io-http's `http_send_error`, `None` for a failure of JMAP's own and `None` for a request refused before any byte of it was sent (`HttpSendError::is_refused`: an unsupported scheme, a URL with no host, a head that cannot be serialised), so that a caller tells a network failure from a refusal whatever the method.

#### Scenario: A method before the session
- GIVEN a client whose session was never read
- WHEN `mailbox_get` runs
- THEN it fails with `MissingSession` and no request is sent

#### Scenario: A request refused before it was sent
- GIVEN a blob download to `ftp://mail.example.com/blob`, or one whose credential holds a line break
- WHEN io-http's layer refuses it before opening any connection
- THEN the error converted to `JmapClientError` gives `None` from `http_send_error`

### Requirement: A method shares the session with its coroutine
The `session` accessor of `JmapClient` and `JmapClientAsync` SHALL give the session as an `Arc<JmapSession>` and `set_session` SHALL take one, `session_get` wrapping the session it read. A method needing the session SHALL hand its coroutine a clone of that `Arc` (`context`) and never a copy of the session, whose capability and account maps are JSON trees: `run` borrowing the client mutably, a coroutine cannot borrow the client's own. The coroutines SHALL keep taking `&JmapSession`. `JmapClientStd` SHALL hold its `session` as an `Option<Arc<JmapSession>>`, and `JmapClientStd::from_parts` SHALL take an `Arc<JmapSession>`. The credential is copied on each call.

#### Scenario: Two calls on one client
- GIVEN a client holding a session
- WHEN `mailbox_get` then `email_get` run
- THEN each run starts with the session held twice, by the client and by the coroutine, and the client holds the same allocation after both

### Requirement: The std client keeps one connection per origin
`JmapClientStd` SHALL answer the requests of `Http` with io-http's `HttpClientStd`, its `HttpLayer` keeping one connection per origin over pimalaya-stream's `NetHost`, a read waiting `read_timeout` (60 s by default), so that an upload or download URL on another host than the API needs no second client. `JmapClientStd::connect` SHALL build the client and read the session from `JmapClientConnectOptions`: they name no runtime, holding pimalaya-stream's `Tls` and `Proxy`, which an async client would take too, and they keep "Connect" because they are what `connect` takes, as the connect options of the socket crates. `JmapClientStd` SHALL keep a watch on every source its `event_source_open` gave, and close the stream of one dropped before its end when its next request runs; a source opened through `run` has no watch, and keeps its connection until closed or the client is dropped. The crate SHALL pick no TLS provider.

#### Scenario: Blobs on another host
- GIVEN a session whose download URL names another host than its API URL
- WHEN the client reads the session, lists the mailboxes and downloads two blobs
- THEN it opens one connection to each host

### Requirement: A host never follows a redirect
A host answering the requests of `Http` SHALL hand a 3xx response back unchanged and SHALL NOT follow it itself: every request carries the `Authorization` of `http_auth`, which following would send to an origin the coroutine never chose. It SHALL answer `HttpRedirectDecide` to decide a redirect the session discovery or a blob download asks about, or leave it to io-http's layer, which replies the proposal. The docs of `JmapClient` and `JmapClientAsync` SHALL say so, with the profile the host stamps (`HttpYield::set_profile`) and the read deadline `run` owes the coroutines, which read with none of their own.

### Requirement: The std client offers HTTP/1.1
`JmapClientStd` SHALL offer `http/1.1` through ALPN, as io-http's `HttpClientStd` does, unless `tls.rustls.alpn` names protocols, which then replace it.

#### Scenario: Default options
- GIVEN the default `JmapClientConnectOptions`
- WHEN a `JmapClientStd` is built
- THEN its layer offers `http/1.1`

### Requirement: A host resends only safe requests
A host MAY send a safe request once more on a new connection when a reused one fails before any byte of the response, as io-http's layer does for a GET (the session, a blob download, the event source). It SHALL NOT send a write again: every method call and every blob upload is a POST, which, lost that way, is written once and fails with the network error that lost it, which `JmapClientError::http_send_error` finds. The docs of `JmapClient` and `JmapClientAsync` SHALL say so, its first attempt possibly having landed.

#### Scenario: A method call lost with a reused connection
- GIVEN a server closing a kept-alive connection as a method call arrives
- WHEN the layer finds the connection lost before any byte of the response
- THEN the call fails with the network error, sent once

### Requirement: An error message says its own level once
Every error SHALL be written by hand, with its own `Display` and `Error`. A `Display` SHALL never print the error it wraps, which `source()` alone returns, so that a chain walked through `source()` says each level once; a variant holding only a cause opaque to the caller (a server's set error, a type name) MAY print it. The generic coroutines' `Send` and `Method` variants SHALL keep `JmapSendError` and `JmapMethodError` in the chain, so that a caller finds them by downcasting.

#### Scenario: A lost connection under Mailbox/get
- GIVEN a `Mailbox/get` whose exchange fails to connect
- WHEN its error chain is walked through `source()`
- THEN it reads "JMAP Mailbox/get failed", "send request", "JMAP send failed", then io-http's levels, none repeating the next
