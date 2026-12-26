---
cairn: spec
capability: requests
status: current
---

# Requests

What io-jmap puts on the wire: the values it refuses or escapes before they reach a request head or a method call, and what it writes there itself.

### Requirement: A blob content type stays in its header
`jmap_blob_upload` SHALL refuse a `content_type` holding a CR, LF or NUL with `InvalidContentType`, before any request is asked, these bytes being invalid in a field value (RFC 9110 §5.5). `JmapRun::jmap_blob_upload` SHALL surface it as `BlobUpload(InvalidContentType)`.

#### Scenario: A content type carrying a header line
- GIVEN the content type `text/plain\r\nX-Injected: 1`
- WHEN `jmap_blob_upload` runs
- THEN it returns `InvalidContentType` and no request is asked

### Requirement: Email patch paths are JSON Pointers
`JmapEmailPatch` SHALL write the keyword of `SetKeyword` and `UnsetKeyword` and the mailbox id of `AddToMailbox` and `RemoveFromMailbox` as one JSON Pointer token (RFC 6901 §3), `~` as `~0` and `/` as `~1`, the way `JmapCalendarEventPatch::diff` writes a recurrence id, RFC 8621 §4.1.1 allowing both characters in a keyword.

#### Scenario: A keyword holding a slash
- GIVEN the patch `set_keyword("todo/later")`
- WHEN it is serialised
- THEN its path is `keywords/todo~1later`

### Requirement: The Host header comes from the URL
No coroutine SHALL set `Host` by hand: every request leaves it to the host's HTTP serialiser, io-http's writing the host of the request URL and its port when it is not the scheme default (RFC 9110 §7.2).

#### Scenario: A server on another port
- GIVEN the API URL `https://api.example.com:8443/jmap/`
- WHEN the request `jmap_send` asks is written by io-http
- THEN the head holds `host: api.example.com:8443`

### Requirement: A method is addressed to a named account
`JmapSession::account_for(capability)` SHALL return the primary account id the session names for the capability, and `JmapSessionAccountError(capability)` when it names none or an empty one. Every method coroutine taking a session SHALL take its `accountId` from it and fail before any request with the `Account` variant of its own error, so that no request carries an empty `accountId`. `VacationResponse/get` and `VacationResponse/set` SHALL ask for the vacation response capability, then for the mail one.

Only the primary account of a capability is reachable through these coroutines: none takes an account id of its own. A caller addressing another account edits `primary_accounts` on its copy of the session.

#### Scenario: A session without a mail account
- GIVEN a session whose `primaryAccounts` is empty
- WHEN `jmap_email_get` runs
- THEN it fails with `Account(JmapSessionAccountError("urn:ietf:params:jmap:mail"))` and no request is asked

### Requirement: An Email create omits what is unset
`JmapEmailSetArgs` SHALL serialise the emails under `create` without any member that is `null`, at every depth (body parts and addresses included): RFC 8620 §5.3 wants a server-set property omitted, and RFC 8621 §4.6 wants `charset` and `size` omitted from a body part naming a `partId`. `JmapEmail` itself keeps writing its unset properties as `null` wherever else it is serialised.

#### Scenario: A draft with a subject and a text part
- GIVEN a create whose email sets `mailboxIds`, `subject`, `from` and one `textBody` part with a `partId` and a `type`
- WHEN the arguments are serialised
- THEN the created object holds these four members only, the address without `name` and the part without `blobId`, `size` or `charset`

### Requirement: An event source subscription can resume
`jmap_event_source_open` SHALL send the `last_event_id` of its `JmapEventSourceOptions` as the `Last-Event-ID` header (RFC 8620 §7.3), refusing one holding a CR, LF or NUL with `InvalidLastEventId` before any request. `JmapEventSource::subscribe_url` SHALL subscribe to `*` when `types` is empty, the value RFC 8620 §7.3 defines for every type.

#### Scenario: Reconnecting after a state event
- GIVEN the id `evt-1` given with the last frame of a closed stream
- WHEN `jmap_event_source_open` runs with `last_event_id: Some("evt-1")`
- THEN its request head holds `Last-Event-ID: evt-1`

### Requirement: A header value cannot split a request head
No request SHALL be written whose header value holds a CR, LF or NUL, the `Authorization` value included. The coroutines SHALL ask their requests as they are, and the host serialising them SHALL refuse one: io-http's layer fails it with `Send(InvalidRequest)` before connecting or writing, which every coroutine returns in its `Send` variant (the Event Source's included). The last event id SHALL still be checked by `jmap_event_source_open` itself (`InvalidLastEventId`).

#### Scenario: A credential holding a line break
- GIVEN the authorization value `Bearer t\r\nX-Injected: 1`
- WHEN `jmap_event_source_open` runs over io-http's layer
- THEN it fails with `Send(Send(InvalidRequest(InvalidHeaderValue("Authorization"))))` and nothing is written

### Requirement: A patch can clear a nullable property
An update struct SHALL type a property its RFC makes nullable as `Option<Option<T>>`: `None` leaves it out of the patch, `Some(None)` writes `null`, `Some(Some(value))` writes the value. This holds for `parent_id` and `role` of `JmapMailboxUpdate` (RFC 8621 §2), `reply_to` and `bcc` of `JmapIdentityUpdate` (RFC 8621 §6), `description` and `share_with` of `JmapAddressBookUpdate` (RFC 9610 §2), and the five nullable properties of `JmapVacationResponseUpdate`.

#### Scenario: A mailbox moved to the top level
- GIVEN the patch `JmapMailboxUpdate { parent_id: Some(None), .. }`
- WHEN it is serialised
- THEN it reads `{"parentId": null}`

### Requirement: Secrets stay out of Debug and logs
`JmapPushSubscriptionKeys` SHALL hold its `auth` secret as a `SecretString`, written on the wire and redacted by `Debug`, and the `Debug` of `JmapPushSubscriptionCreate` SHALL show `[REDACTED]` for its `url`, a push URL being a capability the server itself never returns (RFC 8620 §7.2.1).

The library SHALL print a URL through io-http's `HttpUrlLog`: its userinfo marked `[REDACTED]@`, its query values redacted behind their keys, no fragment, since a session, download or event source URL may carry an access token in its query, a configured one a password. An error carrying a URL (`UnexpectedRedirect`, `InvalidUrl`) SHALL show it the same way in its message and in its `Debug`, its field keeping the full URL, and the `Debug` of `JmapSession` SHALL show its four URLs (`apiUrl`, `downloadUrl`, `uploadUrl`, `eventSourceUrl`) the same way.

#### Scenario: A URL carrying a token
- GIVEN the URL `https://user:hunter2@api.example.com/jmap/x?token=s3cr3t`
- WHEN `jmap_session_get`, `jmap_blob_download`, `jmap_blob_upload`, `jmap_send` and `jmap_event_source_open` ask their first request with trace logging on
- THEN each logs `https://[REDACTED]@api.example.com/jmap/x?token=[REDACTED]`, and no record of the library holds `hunter2` or `s3cr3t`

#### Scenario: A redirect to a URL carrying a password
- GIVEN a session URL `https://alice:hunter2@api.example.com/` whose server redirects six times to `/jmap/session?token=s3cr3t`
- WHEN `jmap_session_get` fails with `UnexpectedRedirect(url)`
- THEN neither its message nor its `Debug` holds `hunter2` or `s3cr3t`, and `url` keeps both
