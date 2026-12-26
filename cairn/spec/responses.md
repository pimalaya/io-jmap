---
cairn: spec
capability: responses
status: current
---

# Responses

How io-jmap reads what a JMAP server answers, through the response the host gives to io-http's `HttpSend` (or the pieces of a body io-http's streaming requests give), their failures surfacing as a variant of each coroutine's own error.

### Requirement: Responses are bounded
Every request-response coroutine SHALL ask its exchange with io-http's default bounds, which io-http's layer applies: a response head over 64 KiB SHALL fail with `Send(Send(HeadersTooLarge))`, a body over 256 MiB with `Send(Send(BodyTooLarge))`, and a connection closed before the response ends with `Send(Send(Eof))`. The Event Source's body is unbounded, its frames bounded instead; a chunk of its body is a transport unit io-http decodes and hands over in pieces, with no bound of io-jmap's.

### Requirement: Method responses are decoded once
`JmapResponse` SHALL keep the result of each method response as the JSON text the server sent (`Box<RawValue>`), and every coroutine SHALL decode that text once, straight into its typed response: no generic JSON tree is built of a response, so a property the library does not model costs no allocation, and what a response holds on the heap follows its wire size, not the number of values in it. The per-object errors of a `Foo/set` stay generic values until their wrapper types them, being few and small.

#### Scenario: Emails carrying properties the library does not model
- GIVEN an `Email/get` response of 1000 emails, each an id and 20 unmodelled properties
- WHEN `jmap_email_get` decodes it
- THEN it allocates fewer than 2000 times, one string per id and the buffers, where a JSON tree took over 46000

### Requirement: Event source frames are bounded
`jmap_event_source_next` SHALL fail with `FrameTooLarge(max_frame_len)` once one line of an SSE frame, or the data of one frame, exceeds the `max_frame_len` of its `JmapEventSourceOptions`, 64 KiB by default (`JMAP_DEFAULT_MAX_FRAME_LEN`). The limit SHALL be handed to io-http's `SseFrameParser` as its `max_line_len` and its `max_event_len`, whose `LineTooLarge` and `EventTooLarge` both read as `FrameTooLarge`; io-jmap counts nothing itself. A line counts without its line end, the line in progress and a comment line included. The data of a frame counts as the caller reads it, the values of its `data` lines joined by a LF: the field names and the other fields (`event`, `id`, `retry`, unknown ones) are bounded as lines and do not add up, being replaced or dropped, not kept. A frame that fits is never refused, however many frames or comment lines the stream carries.

#### Scenario: One piece of many small frames
- GIVEN a subscription with the default limits
- WHEN the body brings one piece holding 2000 frames of 43 bytes, past 64 KiB in all
- THEN `jmap_event_source_next` gives the 2000 frames, one read asked

#### Scenario: A line that never ends
- GIVEN a subscription with the default `max_frame_len`
- WHEN the body brings pieces holding no line end, 64 KiB and one byte in all
- THEN `jmap_event_source_next` closes the stream and fails with `FrameTooLarge(65536)`

#### Scenario: Data lines with no blank line
- GIVEN a subscription whose `max_frame_len` is 64
- WHEN the body brings `data:` lines with no blank line, whose values joined by a LF reach 64 bytes, then one more `data:` line
- THEN `jmap_event_source_next` closes the stream and fails with `FrameTooLarge(64)`

### Requirement: Event source frames carry their id
`jmap_event_source_next` SHALL give each StateChange as `Change(JmapEventSourceFrame { change, id })`, `id` being the last event id the server set (RFC 8620 §7.3), kept across frames as the SSE parser keeps it, for the caller to hand back as `last_event_id` on its next connection. It SHALL read as a StateChange a frame naming the `state` event or no event, SHALL give a frame naming `ping` (RFC 8620 §7.3) as `Ping`, its data unread, and SHALL skip a frame naming any other without giving or failing; a frame it reads whose data is no StateChange still fails with `DecodeFrame`.

#### Scenario: An event the client does not know
- GIVEN a stream sending `event: other` with the data `hello`
- WHEN the frame is read
- THEN `jmap_event_source_next` reads on

### Requirement: Session discovery follows a redirect that stays put
`jmap_session_get` SHALL answer a redirect (301, 302, 303, 307, 308, `HttpRedirect::from_response`) by asking `HttpRedirectDecide` through io-http's `http_redirect_follow`, proposing `FollowWithAuth` when it keeps the scheme, host and port and `Stop` otherwise, and SHALL follow it as the host decides, the credential going along only on `FollowWithAuth`, five times at most whatever the host answers and whatever the connection: the host reopens it if the server closed it, each hop asking what the bodies read before it left of io-http's default body bound. A redirect from https to another scheme SHALL fail with `UnexpectedRedirect(url)` without asking the host. A redirect not followed, or a sixth one, SHALL fail with `UnexpectedRedirect(url)`. Through io-http's layer, which replies the proposal, a same-origin redirect is followed and any other fails. `jmap_send` and `jmap_blob_upload` SHALL follow none, failing with `UnexpectedRedirect(url)` (a 3xx carrying no usable location reads as its status, `HttpStatus`).

#### Scenario: A well-known URL answering with a redirect
- GIVEN a server answering `GET /.well-known/jmap` with a 301 to `/jmap/session`
- WHEN `jmap_session_get` runs on the bare authority
- THEN it sends `GET /jmap/session` with the same `Authorization` and returns that session

#### Scenario: A redirect closing the connection
- GIVEN the same redirect with `Connection: close`
- WHEN `JmapRun::jmap_session_get` runs
- THEN it follows it on a new connection

#### Scenario: A discovery redirected to plain http
- GIVEN a well-known URL over https answering with a 302 to an `http` URL
- WHEN `jmap_session_get` reads it, whatever the host would decide
- THEN it fails with `UnexpectedRedirect`, the host is not asked, and no session read over http escapes the insecure URL check

### Requirement: A blob download follows a redirect as its host decides
`jmap_blob_download` SHALL answer a redirect (301, 302, 303, 307, 308, `HttpRedirect::from_response`) by asking `HttpRedirectDecide` through io-http's `http_redirect_follow`, proposing `FollowWithAuth` when it keeps the scheme, host and port and `Stop` otherwise, and SHALL follow it as the host decides, the credential going along only on `FollowWithAuth`, five times at most (`JMAP_BLOB_DOWNLOAD_MAX_REDIRECTS`) whatever the host answers, each hop asking what the bodies read before it left of the blob's `max_len`, so a chain of redirects reads `max_len` bytes at most. A redirect from https to another scheme SHALL fail with `UnexpectedRedirect(url)` without asking the host. A redirect not followed, or a sixth one, SHALL fail with `UnexpectedRedirect(url)`. Through io-http's layer, which replies the proposal, a same-origin redirect is followed and any other fails.

#### Scenario: A blob served from another host
- GIVEN a download URL answering with a 302 to `https://cdn.example.com/blob`
- WHEN the host decides `FollowWithoutAuth`
- THEN the second request goes to the CDN without `Authorization`, and the blob is returned

#### Scenario: A redirect leaving https
- GIVEN a download URL over https answering with a 302 to an `http` URL
- WHEN `jmap_blob_download` reads it
- THEN it fails with `UnexpectedRedirect` and the host is not asked

#### Scenario: Redirect bodies filling the bound
- GIVEN a download with `max_len` 8 answering with a 302 whose body is 6 bytes, then a 200 of 4 bytes
- WHEN `jmap_blob_download` follows the redirect
- THEN the second request asks a bound of 2, and the download fails with `BodyTooLarge(2)` instead of reading 8 bytes again

### Requirement: Blob downloads take their own limit
`jmap_blob_download` SHALL ask its exchange with its `max_len` as `HttpSendParams::max_body_len`, failing with `Send(Send(BodyTooLarge(n)))` once the bodies it read exceed it, `n` the bound left to the hop that crossed it (`max_len` with no redirect). `JmapRun::jmap_blob_download` SHALL pass the `max_blob_len` of its `JmapClientState`, `HTTP_DEFAULT_MAX_BODY_LEN` (256 MiB) unless the application sets its own.

#### Scenario: A blob over the limit
- GIVEN a `jmap_blob_download` whose `max_len` is 4, over io-http's layer
- WHEN the server answers 200 with a 10-byte body
- THEN the coroutine completes with `Send(Send(BodyTooLarge(4)))`

### Requirement: Set errors keep what the server named
Every per-object `SetError` enum (`JmapMailboxSetItemError`, `JmapEmailSetItemError`, `JmapEmailImportItemError`, `JmapEmailCopyItemError`, `JmapIdentitySetItemError`, `JmapEmailSubmissionSetItemError`, `JmapAddressBookSetItemError`, `JmapCalendarSetItemError`, `JmapContactCardSetItemError`, `JmapContactCardCopyItemError`, `JmapCalendarEventSetItemError`) SHALL read a type it does not model, or a modelled type whose other properties do not fit, as `Other { type_name, description }`, carrying the `type` and `description` the server sent, and SHALL display it as `JMAP <type>[: <description>]`. A `Foo/set` error that is no SetError object at all SHALL read as `Other` with an empty `type_name`.

`JmapEmailSetItemError`, `JmapEmailCopyItemError`, `JmapEmailImportItemError` and `JmapMailboxSetItemError` SHALL model the standard types `forbidden`, `overQuota`, `tooLarge` and `rateLimit` (RFC 8620 §5.3), each with its `description`. `JmapEmailSubmissionSetItemError` SHALL carry the `invalidRecipients` list of `invalidRecipients` as `invalid_recipients`, `[]` when absent, and the `maxRecipients` of `tooManyRecipients` as `max_recipients`, `None` when absent (RFC 8621 §7.5).

`alreadyExists` SHALL carry the `existingId` the server MUST name (RFC 8620 §5.4) as `existing_id`, on `Email/import` (RFC 8621 §4.8), `Email/copy` and `ContactCard/copy`; one naming no `existingId` reads as `Other`.

#### Scenario: A duplicate import
- GIVEN a server forbidding duplicate emails
- WHEN `Email/import` answers `notCreated: {"m0": {"type": "alreadyExists", "existingId": "E1"}}`
- THEN `not_created["m0"]` is `AlreadyExists { existing_id: "E1", .. }`, displayed `JMAP alreadyExists (existing id E1)`

#### Scenario: A refused keyword update
- WHEN `Email/set` answers `notUpdated: {"e1": {"type": "forbidden", "description": "read-only mailbox"}}`
- THEN `not_updated["e1"]` is `Forbidden { description: Some("read-only mailbox") }`, displayed `JMAP forbidden: read-only mailbox`

#### Scenario: Two refused recipients
- WHEN `EmailSubmission/set` answers `notCreated: {"s0": {"type": "invalidRecipients", "invalidRecipients": ["a@x", "b@y"]}}`
- THEN `not_created["s0"]` is `InvalidRecipients { invalid_recipients: ["a@x", "b@y"], .. }`

### Requirement: A missing new state is empty
`jmap_set` and `jmap_vacation_response_set` SHALL read a `newState` the server leaves out (Stalwart, on a call that changed nothing) or sends as `null` (Fastmail, on `VacationResponse/set`) as an empty `new_state`, rather than failing a call whose changes the server applied.

So SHALL every method answering like a `Foo/set`: `jmap_email_submission_set`, `jmap_email_submission_cancel`, `jmap_email_import`, `jmap_email_copy` and `jmap_contact_card_copy` read their response through the one response type `jmap_set` reads, a call that changed nothing being the one whose `notCreated` or `notUpdated` the caller needs. `jmap_email_parse` SHALL read a `parsed: null` (RFC 8621 §4.9, no blob parsed) as an empty map, keeping `not_parsable` and `not_found`.

#### Scenario: Every submission refused
- GIVEN an `EmailSubmission/set` whose one create has no recipient
- WHEN the server answers `notCreated: {"c1": {"type": "noRecipients"}}` and no `newState`
- THEN the coroutine completes with an empty `new_state` and `not_created["c1"]` is `NoRecipients`

### Requirement: A refused vacation update is an error
`jmap_vacation_response_set` SHALL complete with `NotUpdated(JmapVacationResponseSetItemError)` when the response names the singleton under `notUpdated` (RFC 8620 §5.3), the update having one target and a success echoing nothing being otherwise indistinguishable from a refusal. The item error SHALL model `invalidProperties` and `invalidPatch` and keep any other type as `Other`, as every per-object SetError enum does. `JmapRun::jmap_vacation_response_set` SHALL return it as `VacationResponseSet(NotUpdated(..))`.

#### Scenario: A date the server refuses
- GIVEN an update whose `toDate` the server does not accept
- WHEN it answers `notUpdated: {"singleton": {"type": "invalidProperties", "properties": ["toDate"]}}`
- THEN the coroutine completes with `NotUpdated(InvalidProperties { properties: ["toDate"], .. })`, displayed `JMAP VacationResponse/set failed: JMAP invalidProperties [toDate]`

### Requirement: A submission keeps the implicit Email/set answer
`jmap_email_submission_set` SHALL read, after the `EmailSubmission/set` response, the response to the `Email/set` the server runs for `onSuccessUpdateEmail` and `onSuccessDestroyEmail` (RFC 8621 §7.5), found by its name (`Email/set`, or `error`) and the call id of the submission, not by position, and SHALL hand it over as `email_set`: `None` when the server sent none, `Some(Ok(JmapEmailSetOutput))` when it answered, `Some(Err(JmapMethodError))` when that call failed whole or its response could not be read. A failed implicit call SHALL NOT fail the coroutine: the submissions in `created` were sent, and an error would read as nothing sent.

#### Scenario: Sent but not filed
- GIVEN a submission with `onSuccessUpdateEmail` moving the email to a mailbox that is gone
- WHEN the server answers `EmailSubmission/set` with `created` then `Email/set` with `notUpdated: {"e1": {"type": "notFound"}}`
- THEN the coroutine completes with the created submission and `email_set` is `Some(Ok(..))` whose `not_updated["e1"]` is `NotFound`

### Requirement: Request errors keep the problem the server named
`jmap_send`, and every method coroutine through its `Send` variant, SHALL read the body of a non-2xx answer as problem details (RFC 7807) and, when its `type` is in the `urn:ietf:params:jmap:error:` namespace, fail with `Request { status, error }`, `error` being a `JmapRequestError`: `UnknownCapability`, `NotJson` (`notJSON`), `NotRequest`, `Limit { limit }` (RFC 8620 §3.6.1), or `Other { type_name }` for a type of the namespace it does not model, each keeping the `detail`. Any other non-2xx answer (no body, a body that is no problem, a problem of another namespace such as `about:blank`) SHALL fail with `HttpStatus(status)`, so a caller keyed on a status sees it. `JmapMethodError` SHALL NOT model the four request-level types, which never arrive as a method response.

#### Scenario: Too many calls
- GIVEN a request with more calls than the server takes
- WHEN it answers 400 with `{"type": "urn:ietf:params:jmap:error:limit", "limit": "maxCallsInRequest", "detail": "Too many calls"}`
- THEN the coroutine completes with `Request { status: 400, error: Limit { limit: "maxCallsInRequest", .. } }`, displayed `JMAP send failed: HTTP 400`, its source displayed `JMAP limit (maxCallsInRequest): Too many calls`

### Requirement: A session fetched over https names https URLs
`jmap_session_get` SHALL refuse a session fetched over https (the last URL of the discovery, after its redirects) whose `apiUrl`, `downloadUrl`, `uploadUrl` or `eventSourceUrl` names a scheme other than `https`, failing with `InsecureUrl(url)`, shown through `HttpUrlLog`: every request to those URLs carries the credential, which would go in clear. Another origin stays legitimate (a server may serve its downloads from another host). A URL naming no scheme (an empty template) SHALL be left alone, never being requested. A session fetched over plain http, the caller's choice, SHALL be read as it is.

#### Scenario: An API URL downgraded
- GIVEN a session read from `https://api.example.com/.well-known/jmap` naming `http://api.example.com/jmap/` as its `apiUrl`
- WHEN `jmap_session_get` reads it
- THEN it fails with `InsecureUrl`, and no method call is sent

### Requirement: Method errors keep what the server named
`JmapMethodError` SHALL read a method error type it does not model as `Other { type_name, description }`, displayed `JMAP <type>[: <description>]`, and SHALL keep the `arguments` a server names on `invalidArguments`, displayed `JMAP invalidArguments [<arguments>]`. A method response named `error` whose arguments are no error object SHALL read as `Other` with an empty `type_name` and the parse failure as `description`.

### Requirement: A chained query keeps the query order
Every coroutine chaining a `Foo/query` into a back-referenced `Foo/get` (`jmap_mailbox_query`, `jmap_email_query`, `jmap_email_submission_query`, `jmap_calendar_event_query`, `jmap_contact_card_query`) SHALL return the fetched objects in the order of the query `ids`, an object the query did not name last, whatever order the server lists them in, and SHALL return the `/get`'s `notFound` as `not_found`, in the order the server sent it.

#### Scenario: A server listing in its own order
- GIVEN `Mailbox/query` answering `ids: ["m3", "m1", "m2"]` and `Mailbox/get` listing `m1`, `m2`, `m3`
- WHEN `jmap_mailbox_query` completes
- THEN its `mailboxes` are `m3`, `m1`, `m2`

#### Scenario: An email gone between the query and the get
- GIVEN `Email/query` answering `ids: ["e1", "e2"]` and `Email/get` listing `e1` with `notFound: ["e2"]`
- WHEN `jmap_email_query` completes
- THEN its `emails` hold `e1` and its `not_found` is `["e2"]`

### Requirement: An object that does not deserialize is reported, not fatal
`jmap_email_get`, `jmap_email_query`, `jmap_mailbox_get` and `jmap_mailbox_query` SHALL read each object of the `/get` `list` on its own. An object that does not deserialize SHALL be returned in `unparsed` as a `JmapUnparsed { id, error }`, `id` the object's `id` when it is a string and `error` the message of the deserialization failure, the other objects returned as usual. A response whose `list` is no array SHALL still fail whole, with `ParseGetResponse` from a chained query and `Get(ParseResponse)` from `jmap_email_get` and `jmap_mailbox_get`.

#### Scenario: One malformed email among two
- GIVEN an `Email/get` answering `list: [{"id": "e1", …}, {"id": "e2", "receivedAt": 42}]`
- WHEN `jmap_email_get` completes
- THEN its `emails` hold `e1` and its `unparsed` holds `{id: Some("e2"), error: …}`

### Requirement: An Event Source is read frame by frame
`jmap_event_source_open` SHALL send the subscription with `HttpStreamOpen`, its body unbounded (`max_body_len: usize::MAX`), close the stream and fail with `HttpStatus` on a non-2xx head, and give a `JmapEventSource`, `#[must_use]`. `jmap_event_source_next` SHALL read the body with `HttpStreamRead`, feed each piece to io-http's `SseFrameParser` and give the next `JmapEventSourceEvent`: a StateChange as `Change(JmapEventSourceFrame { change, id })`, a frame naming the `ping` event as `Ping`, with no read asked past it; `None` once the stream ended, the end of the stream inside a chunked or a length body counting as its end. A ping handing control back is how a caller stops between two StateChanges, at the pace it asked (`ping_seconds`). A frame too large or whose data is no StateChange SHALL close the stream before failing. A host failure SHALL fail with `Send`, nothing more asked: `Send(Net(Interrupted))` is how a host stops a read in flight, the stream then gone. `jmap_event_source_close` SHALL close a stream not ended, and ask nothing for one that did.

#### Scenario: A host stopping a subscription
- GIVEN a subscription waiting for its next frame
- WHEN the host answers the read `Interrupted`
- THEN `jmap_event_source_next` fails with `Send(Net(Interrupted))` and asks nothing more

#### Scenario: A server sending only pings
- GIVEN a subscription whose server sends a ping every 100 ms and no StateChange
- WHEN `JmapRun::jmap_event_source_next` runs
- THEN it returns `Ping` at the first ping, for the caller to check its stop condition

#### Scenario: A source given up unclosed
- GIVEN a source `JmapRun::jmap_event_source_open` gave, dropped without `jmap_event_source_close`
- WHEN the state runs its next command
- THEN it closes the stream first, and with it the connection

#### Scenario: A host following another origin
- GIVEN a server answering `GET /.well-known/jmap` with a 302 to `https://www.example.com/.well-known/jmap`, and a host answering `HttpRedirectDecide` with `FollowWithoutAuth`
- WHEN `jmap_session_get` runs
- THEN it sends the second request without `Authorization`, and with it on `FollowWithAuth`

### Requirement: The parser's own error names no type in the API
`JmapContactCardVcardError::Parse` SHALL hold the error of vcard-rs as `Box<dyn Error + Send + Sync>`, its message still printed, so that a breaking release of the parser is not one of this crate.
