---
cairn: delta
change: coroutine-v2
---

## ADDED Requirements

### Requirement: Every method is an async fn asking HttpSend
Every coroutine SHALL be a plain `async fn` on io-free, named after master's struct in snake case (`JmapMailboxGet` gives `jmap_mailbox_get`), taking `Io<V>` then the arguments of master's `new`, and SHALL bound its vocabulary by `Yields<HttpSend>` only, the Event Source by io-http's `HttpStreamIo`, so that a host answers it with io-http's layer or with an HTTP stack of its own. Every method call SHALL go through one exchange, `jmap_send`, which posts the request to the API URL and reads its response; a coroutine failing before its first request (an account missing, arguments that do not serialise, a content type or an event id refused) SHALL ask nothing. Every request SHALL carry the default `NetProfile` and the default body bound, but the blob download's (its `max_len`) and the Event Source's (unbounded, its frames bounded instead): a host serving several backends sets the profile of the backend whose coroutine it runs. No output SHALL carry `keep_alive`: connections are the host's.

#### Scenario: A platform HTTP stack
- GIVEN a host answering `HttpSend` with its own stack
- WHEN `jmap_session_get` runs
- THEN the host receives one `GET /.well-known/jmap` and the coroutine completes with the session it answered, no network request asked

### Requirement: An Event Source is read frame by frame
`jmap_event_source_open` SHALL send the subscription with `HttpStreamOpen`, its body unbounded (`max_body_len: usize::MAX`), close the stream and fail with `HttpStatus` on a non-2xx head, and give a `JmapEventSource`, `#[must_use]`. `jmap_event_source_next` SHALL read the body with `HttpStreamRead`, feed each piece to io-http's `SseFrameParser` and give the next `JmapEventSourceEvent`: a StateChange as `Change(JmapEventSourceFrame { change, id })`, a frame naming the `ping` event as `Ping`, with no read asked past it; `None` once the stream ended, the end of the stream inside a chunked or a length body counting as its end. A ping handing control back is how a caller stops between two StateChanges, at the pace it asked (`ping_seconds`), as master's shutdown flag allowed. A frame too large or whose data is no StateChange SHALL close the stream before failing. A host failure SHALL fail with `Send`, nothing more asked: `Send(Net(Interrupted))` is how a host stops a read in flight, the stream then gone. `jmap_event_source_close` SHALL close a stream not ended, and ask nothing for one that did.

#### Scenario: A host stopping a subscription
- GIVEN a subscription waiting for its next frame
- WHEN the host answers the read `Interrupted`
- THEN `jmap_event_source_next` fails with `Send(Net(Interrupted))` and asks nothing more

#### Scenario: A server sending only pings
- GIVEN a subscription whose server sends a ping every 100 ms and no StateChange
- WHEN the std client calls `event_source_next`
- THEN it returns `Ping` at the first ping, for the caller to check its stop condition

#### Scenario: A source given up unclosed
- GIVEN a source `JmapClientStd::event_source_open` gave, dropped without `event_source_close`
- WHEN the client runs its next request
- THEN it closes the stream first, and with it the connection

### Requirement: The client trait pair runs coroutines over Http
`JmapClient` and `JmapClientAsync` SHALL each require `run`, running a coroutine over io-http's `Http` vocabulary, `session`, `set_session` and `http_auth`, and SHALL give every method as a default over them, from one list expanded twice; the async twin SHALL require `Send` only, as io-http's `HttpClientAsync`, its futures `Send`. A method needing the session SHALL fail with `MissingSession` before any request when none was read. `JmapClientError::http_send_error` SHALL give the `HttpSendError` an error comes from, walking its source chain, `None` for a failure of JMAP's own, so that a caller tells a network failure from a refusal whatever the method.

#### Scenario: A method before the session
- GIVEN a client whose session was never read
- WHEN `mailbox_get` runs
- THEN it fails with `MissingSession` and no request is sent

### Requirement: The std client keeps one connection per origin
`JmapClientStd` SHALL answer the requests of `Http` with io-http's `HttpClientStd`, its `HttpLayer` keeping one connection per origin over pimalaya-stream's `NetHost`, a read waiting `read_timeout` (60 s by default), so that an upload or download URL on another host than the API needs no second client. `JmapClientStd::connect` SHALL build the client and read the session. `JmapClientStd` SHALL keep a watch on every source its `event_source_open` gave, and close the stream of one dropped before its end when its next request runs; a source opened through `run` has no watch, and keeps its connection until closed or the client is dropped. The crate SHALL pick no TLS provider.

#### Scenario: Blobs on another host
- GIVEN a session whose download URL names another host than its API URL
- WHEN the client reads the session, lists the mailboxes and downloads two blobs
- THEN it opens one connection to each host

## MODIFIED Requirements

Every requirement of the current spec naming a coroutine struct (`JmapSend`, `JmapSet`, `JmapEmailSubmissionSet`, `JmapVacationResponseSet` and the others) names its function after this change (`jmap_send`, `jmap_set`, `jmap_email_submission_set`, `jmap_vacation_response_set`), its behaviour unchanged unless a block below says otherwise; `JmapClientStd::foo` reads `JmapClient::foo`, and `JmapClientStdError` reads `JmapClientError`.

### Requirement: A blob content type stays in its header
`jmap_blob_upload` SHALL refuse a `content_type` holding a CR, LF or NUL with `InvalidContentType`, before any request is asked, these bytes being invalid in a field value (RFC 9110 §5.5). `JmapClient::blob_upload` SHALL surface it as `BlobUpload(InvalidContentType)`.

#### Scenario: A content type carrying a header line
- GIVEN the content type `text/plain\r\nX-Injected: 1`
- WHEN `jmap_blob_upload` runs
- THEN it returns `InvalidContentType` and no request is asked

### Requirement: The Host header comes from the URL
No coroutine SHALL set `Host` by hand: every request leaves it to the host's HTTP serialiser, io-http's writing the host of the request URL and its port when it is not the scheme default (RFC 9110 §7.2).

#### Scenario: A server on another port
- GIVEN the API URL `https://api.example.com:8443/jmap/`
- WHEN the request `jmap_send` asks is written by io-http
- THEN the head holds `host: api.example.com:8443`

### Requirement: A header value cannot split a request head
No request SHALL be written whose header value holds a CR, LF or NUL, the `Authorization` value included. The coroutines SHALL ask their requests as they are, and the host serialising them SHALL refuse one: io-http's layer fails it with `Send(InvalidRequest)` before connecting or writing, which every coroutine returns in its `Send` variant (the Event Source's included). The last event id SHALL still be checked by `jmap_event_source_open` itself (`InvalidLastEventId`).

#### Scenario: A credential holding a line break
- GIVEN the authorization value `Bearer t\r\nX-Injected: 1`
- WHEN `jmap_event_source_open` runs over io-http's layer
- THEN it fails with `Send(Send(InvalidRequest(InvalidHeaderValue("Authorization"))))` and nothing is written

### Requirement: An event source subscription can resume
`jmap_event_source_open` SHALL send the `last_event_id` of its `JmapEventSourceOptions` as the `Last-Event-ID` header (RFC 8620 §7.3), refusing one holding a CR, LF or NUL with `InvalidLastEventId` before any request. `JmapEventSource::subscribe_url` SHALL subscribe to `*` when `types` is empty, the value RFC 8620 §7.3 defines for every type.

#### Scenario: Reconnecting after a state event
- GIVEN the id `evt-1` given with the last frame of a closed stream
- WHEN `jmap_event_source_open` runs with `last_event_id: Some("evt-1")`
- THEN its request head holds `Last-Event-ID: evt-1`

### Requirement: Secrets stay out of Debug and logs
`JmapPushSubscriptionKeys` SHALL hold its `auth` secret as a `SecretString`, written on the wire and redacted by `Debug`, and the `Debug` of `JmapPushSubscriptionCreate` SHALL show `[REDACTED]` for its `url`, a push URL being a capability the server itself never returns (RFC 8620 §7.2.1).

The library SHALL log a request URL as its scheme, host, port and path only, never its userinfo, query or fragment: a session, download or event source URL may carry an access token in its query, a configured one a password. An error message carrying a URL (`UnexpectedRedirect`, `InvalidUrl`) SHALL show it the same way, its field keeping the full URL, and the `Debug` of `JmapSession` SHALL show its four URLs (`apiUrl`, `downloadUrl`, `uploadUrl`, `eventSourceUrl`) the same way.

#### Scenario: A URL carrying a token
- GIVEN the URL `https://user:hunter2@api.example.com/jmap/x?token=s3cr3t`
- WHEN `jmap_session_get`, `jmap_blob_download`, `jmap_blob_upload`, `jmap_send` and `jmap_event_source_open` ask their first request with trace logging on
- THEN each logs `https://api.example.com/jmap/x`, and no record of the library holds `hunter2` or `s3cr3t`

#### Scenario: A redirect to a URL carrying a password
- GIVEN a session URL `https://alice:hunter2@api.example.com/` whose server redirects six times to `/jmap/session?token=s3cr3t`
- WHEN `jmap_session_get` fails with `UnexpectedRedirect(url)`
- THEN its message holds neither `hunter2` nor `s3cr3t`, and `url` keeps both

### Requirement: Responses are bounded
Every request-response coroutine SHALL ask its exchange with io-http's default bounds, which io-http's layer applies: a response head over 64 KiB SHALL fail with `Send(Send(HeadersTooLarge))`, a body over 256 MiB with `Send(Send(BodyTooLarge))`, and a connection closed before the response ends with `Send(Send(Eof))`. The Event Source's body is unbounded, its frames bounded instead; a chunk of its body is a transport unit io-http decodes and hands over in pieces, with no bound of io-jmap's (`JMAP_DEFAULT_MAX_CHUNK_LEN` and `ChunkTooLarge` are gone).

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
`jmap_session_get` SHALL follow a redirect (301, 302, 303, 307, 308, `HttpRedirect::from_response`) keeping the scheme, host and port, with the same credential, five times at most, whatever the connection: the host reopens it if the server closed it. It SHALL fail with `UnexpectedRedirect(url)` for a redirect to another origin or a sixth one. `jmap_send`, `jmap_blob_upload` and `jmap_blob_download` SHALL follow none, failing with `UnexpectedRedirect(url)` (a 3xx carrying no usable location reads as its status, `HttpStatus`).

#### Scenario: A well-known URL answering with a redirect
- GIVEN a server answering `GET /.well-known/jmap` with a 301 to `/jmap/session`
- WHEN `jmap_session_get` runs on the bare authority
- THEN it sends `GET /jmap/session` with the same `Authorization` and returns that session

#### Scenario: A redirect closing the connection
- GIVEN the same redirect with `Connection: close`
- WHEN `JmapClient::session_get` runs
- THEN it follows it on a new connection

### Requirement: Blob downloads take their own limit
`jmap_blob_download` SHALL ask its exchange with its `max_len` as `HttpSendParams::max_body_len`, failing with `Send(Send(BodyTooLarge(max_len)))` once the blob exceeds it. `JmapClient::blob_download` SHALL pass `max_blob_len()`, `HTTP_DEFAULT_MAX_BODY_LEN` (256 MiB) unless the client sets its own.

#### Scenario: A blob over the limit
- GIVEN a `jmap_blob_download` whose `max_len` is 4, over io-http's layer
- WHEN the server answers 200 with a 10-byte body
- THEN the coroutine completes with `Send(Send(BodyTooLarge(4)))`

## REMOVED Requirements

None: the shutdown `AtomicBool` of the Event Source, its `NotChunked`, `InvalidRequest`, `ReadHeaders` and `ReadChunks` errors, and the `max_chunk_len` bound were never requirements of their own; they go with the MODIFIED blocks above.
