---
cairn: delta
change: family-alignment
---

## ADDED Requirements

### Requirement: A host never follows a redirect (client)
A host answering the requests of `Http` SHALL hand a 3xx response back unchanged and SHALL NOT follow it itself: every request carries the `Authorization` of `http_auth`, which following would send to an origin the coroutine never chose. It SHALL answer `HttpRedirectDecide` to decide a redirect the session discovery asks about, or leave it to io-http's layer, which replies the proposal. The docs of `JmapClient` and `JmapClientAsync` SHALL say so, with the profile the host stamps (`HttpYield::set_profile`) and the read deadline `run` owes the coroutines, which read with none of their own.

### Requirement: The std client offers HTTP/1.1 (client)
`JmapClientStd` SHALL offer `http/1.1` through ALPN, as io-http's `HttpClientStd` does, unless `tls.rustls.alpn` names protocols, which then replace it.

#### Scenario: Default options
- GIVEN the default `JmapClientStdConnectOptions`
- WHEN a `JmapClientStd` is built
- THEN its layer offers `http/1.1`

## MODIFIED Requirements

### Requirement: The client trait pair runs coroutines over Http (client)
The pair, `JmapClientError` and `IO` SHALL build under the `client` feature with no std; `JmapClientStd` and `JmapClientStdConnectOptions` under `std`. The passthrough method SHALL be `raw` (was `send_raw`). `JmapClientError::http_send_error` SHALL walk the source chain with io-http's `http_send_error`.

### Requirement: Session discovery follows a redirect that stays put (responses)
`jmap_session_get` SHALL answer a redirect (301, 302, 303, 307, 308, `HttpRedirect::from_response`) by asking `HttpRedirectDecide` through io-http's `http_redirect_follow`, proposing `FollowWithAuth` when it keeps the scheme, host and port and `Stop` otherwise, and SHALL follow it as the host decides, the credential going along only on `FollowWithAuth`, five times at most whatever the host answers. A redirect not followed, or a sixth one, SHALL fail with `UnexpectedRedirect(url)`. Through io-http's layer, which replies the proposal, a same-origin redirect is followed and any other fails, as before.

### Requirement: Secrets stay out of Debug and logs (requests)
The library SHALL print a URL through io-http's `HttpUrlLog`: its userinfo marked `[REDACTED]@`, its query values redacted behind their keys, no fragment. The scenario logs `https://[REDACTED]@api.example.com/jmap/x?token=[REDACTED]`.

### Requirement: Every method is an async fn asking HttpSend (coroutines)
`jmap_session_get` SHALL bound its vocabulary by `Yields<HttpSend> + Yields<HttpRedirectDecide>`, the other method calls by `Yields<HttpSend>` only.

## REMOVED Requirements

None.
