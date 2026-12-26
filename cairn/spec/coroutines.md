---
cairn: spec
capability: coroutines
status: current
---

# Coroutines

How io-jmap's methods are shaped: plain `async fn`s on io-free asking io-http's exchange request `HttpSend` (the Event Source the streaming requests), so that a host answers HTTP once, with io-http's layer or a stack of its own.

### Requirement: Every method is an async fn asking HttpSend
Every coroutine SHALL be a plain `async fn` on io-free, named after the JMAP type and method in snake case (`jmap_mailbox_get`), taking `Io<V>` then its arguments, and SHALL bound its vocabulary by `Yields<HttpSend>` only, the session discovery and the blob download by `Yields<HttpSend> + Yields<HttpRedirectDecide>`, the Event Source by io-http's `HttpStreamIo`, so that a host answers it with io-http's layer or with an HTTP stack of its own. Every method call SHALL go through one exchange, `jmap_send`, which posts the request to the API URL and reads its response; a coroutine failing before its first request (an account missing, arguments that do not serialise, a content type or an event id refused) SHALL ask nothing. Every request SHALL carry the default `NetProfile` and the default body bound, but the blob download's (its `max_len`) and the Event Source's (unbounded, its frames bounded instead): a host serving several backends sets the profile of the backend whose coroutine it runs. No output SHALL carry `keep_alive`: connections are the host's.

#### Scenario: A platform HTTP stack
- GIVEN a host answering `HttpSend` with its own stack
- WHEN `jmap_session_get` runs
- THEN the host receives one `GET /.well-known/jmap` and the coroutine completes with the session it answered, no network request asked
