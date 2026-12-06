---
cairn: delta
change: review-classes
---

## ADDED Requirements

## MODIFIED Requirements

### Requirement: The client trait pair runs coroutines over Http
`JmapClient` and `JmapClientAsync` SHALL each require `run`, running a coroutine over io-http's `Http` vocabulary, `session`, `set_session` and `http_auth`, and SHALL give every method as a default over them, from one list expanded twice; the async twin SHALL require `Send` only, as io-http's `HttpClientAsync`, its futures `Send`. A method needing the session SHALL fail with `MissingSession` before any request when none was read. `JmapClientError::http_send_error` SHALL give the `HttpSendError` an exchange failed with (`Connect`, `Net`, or a `Send` reading the response), walking its source chain, `None` for a failure of JMAP's own and `None` for a request refused before any byte of it was sent (`HttpSendError::is_refused`: an unsupported scheme, a URL with no host, a head that cannot be serialised), so that a caller tells a network failure from a refusal whatever the method.

#### Scenario: A method before the session
- GIVEN a client whose session was never read
- WHEN `mailbox_get` runs
- THEN it fails with `MissingSession` and no request is sent

#### Scenario: A request refused before it was sent
- GIVEN a blob download to `ftp://mail.example.com/blob`, or one whose credential holds a line break
- WHEN io-http's layer refuses it before opening any connection
- THEN the error converted to `JmapClientError` gives `None` from `http_send_error`

### Requirement: Secrets stay out of Debug and logs
`JmapPushSubscriptionKeys` SHALL hold its `auth` secret as a `SecretString`, written on the wire and redacted by `Debug`, and the `Debug` of `JmapPushSubscriptionCreate` SHALL show `[REDACTED]` for its `url`, a push URL being a capability the server itself never returns (RFC 8620 §7.2.1).

The library SHALL log a request URL as its scheme, host, port and path only, never its userinfo, query or fragment: a session, download or event source URL may carry an access token in its query, a configured one a password. An error carrying a URL (`UnexpectedRedirect`, `InvalidUrl`) SHALL show it the same way in its message and in its `Debug`, its field keeping the full URL, and the `Debug` of `JmapSession` SHALL show its four URLs (`apiUrl`, `downloadUrl`, `uploadUrl`, `eventSourceUrl`) the same way.

#### Scenario: A URL carrying a token
- GIVEN the URL `https://user:hunter2@api.example.com/jmap/x?token=s3cr3t`
- WHEN `jmap_session_get`, `jmap_blob_download`, `jmap_blob_upload`, `jmap_send` and `jmap_event_source_open` ask their first request with trace logging on
- THEN each logs `https://api.example.com/jmap/x`, and no record of the library holds `hunter2` or `s3cr3t`

#### Scenario: A redirect to a URL carrying a password
- GIVEN a session URL `https://alice:hunter2@api.example.com/` whose server redirects six times to `/jmap/session?token=s3cr3t`
- WHEN `jmap_session_get` fails with `UnexpectedRedirect(url)`
- THEN neither its message nor its `Debug` holds `hunter2` or `s3cr3t`, and `url` keeps both

## REMOVED Requirements
