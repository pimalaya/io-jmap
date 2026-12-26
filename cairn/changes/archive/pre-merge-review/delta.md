---
cairn: delta
change: pre-merge-review
---

## ADDED Requirements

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

### Requirement: A session fetched over https names https URLs
`jmap_session_get` SHALL refuse a session fetched over https (the last URL of the discovery, after its redirects) whose `apiUrl`, `downloadUrl`, `uploadUrl` or `eventSourceUrl` names a scheme other than `https`, failing with `InsecureUrl(url)`, shown through `HttpUrlLog`: every request to those URLs carries the credential, which would go in clear. Another origin stays legitimate (a server may serve its downloads from another host). A URL naming no scheme (an empty template) SHALL be left alone, never being requested. A session fetched over plain http, the caller's choice, SHALL be read as it is.

#### Scenario: An API URL downgraded
- GIVEN a session read from `https://api.example.com/.well-known/jmap` naming `http://api.example.com/jmap/` as its `apiUrl`
- WHEN `jmap_session_get` reads it
- THEN it fails with `InsecureUrl`, and no method call is sent

## MODIFIED Requirements

### Requirement: The std client keeps one connection per origin
`JmapClientStd` SHALL answer the requests of `Http` with io-http's `HttpClientStd`, its `HttpLayer` keeping one connection per origin over pimalaya-stream's `NetHost`, a read waiting `read_timeout` (60 s by default), so that an upload or download URL on another host than the API needs no second client. `JmapClientStd::connect` SHALL build the client and read the session; its options keep the name `JmapClientStdConnectOptions`, where the family's other HTTP crates name theirs `XClientStdOptions`, because they are what `connect` takes, as the connect options of the socket crates. `JmapClientStd` SHALL keep a watch on every source its `event_source_open` gave, and close the stream of one dropped before its end when its next request runs; a source opened through `run` has no watch, and keeps its connection until closed or the client is dropped. The crate SHALL pick no TLS provider.

#### Scenario: Blobs on another host
- GIVEN a session whose download URL names another host than its API URL
- WHEN the client reads the session, lists the mailboxes and downloads two blobs
- THEN it opens one connection to each host

### Requirement: Request errors keep the problem the server named
`jmap_send`, and every method coroutine through its `Send` variant, SHALL read the body of a non-2xx answer as problem details (RFC 7807) and, when its `type` is in the `urn:ietf:params:jmap:error:` namespace, fail with `Request { status, error }`, `error` being a `JmapRequestError`: `UnknownCapability`, `NotJson` (`notJSON`), `NotRequest`, `Limit { limit }` (RFC 8620 §3.6.1), or `Other { type_name }` for a type of the namespace it does not model, each keeping the `detail`. Any other non-2xx answer (no body, a body that is no problem, a problem of another namespace such as `about:blank`) SHALL fail with `HttpStatus(status)`, so a caller keyed on a status sees it. `JmapMethodError` SHALL NOT model the four request-level types, which never arrive as a method response.

#### Scenario: Too many calls
- GIVEN a request with more calls than the server takes
- WHEN it answers 400 with `{"type": "urn:ietf:params:jmap:error:limit", "limit": "maxCallsInRequest", "detail": "Too many calls"}`
- THEN the coroutine completes with `Request { status: 400, error: Limit { limit: "maxCallsInRequest", .. } }`, displayed `JMAP send failed: HTTP 400`, its source displayed `JMAP limit (maxCallsInRequest): Too many calls`

## REMOVED Requirements
