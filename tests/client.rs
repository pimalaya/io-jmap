//! # Client tests
//!
//! The client surfaces over a scripted client, then the std client against
//! loopback servers, through pimalaya-stream's network host and io-http's
//! layer.

extern crate alloc;

mod scripted;

mod surfaces {
    use core::{future::Future, mem};

    use alloc::{borrow::ToOwned, boxed::Box, string::String, sync::Arc, vec, vec::Vec};

    use io_free::net::NetError;
    use io_http::{
        client::HttpClientError,
        coroutine::{HttpOutput, HttpSendError},
        rfc9112::send::Http11SendError,
    };
    use io_jmap::{
        client::{JmapClient, JmapClientAsync, error::JmapClientError},
        rfc8620::{
            event_source::{JmapCloseAfter, subscribe::JmapEventSourceOptions},
            session::JmapSession,
            session_get::JmapSessionGetError,
        },
    };
    use secrecy::SecretString;
    use url::Url;

    use crate::scripted::*;

    /// A client answering each request with the next canned reply, and
    /// keeping the request lines it was asked.
    struct Scripted {
        replies: Vec<HttpOutput<'static>>,
        lines: Vec<String>,
        session: Option<Arc<JmapSession>>,
        /// How many hold the session as each run starts, the client
        /// included.
        holders: Vec<usize>,
        http_auth: SecretString,
    }

    impl JmapClient for Scripted {
        fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, JmapClientError>
        where
            F: Future<Output = Result<T, E>>,
            JmapClientError: From<E>,
        {
            let holders = self.session.as_ref().map(Arc::strong_count);
            self.holders.extend(holders);

            let run = script(coroutine, mem::take(&mut self.replies));

            for request in run.requests() {
                let wire = wire(request);
                self.lines.extend(wire.lines().next().map(str::to_owned));
            }

            Ok(run.output?)
        }

        fn session(&self) -> Option<&Arc<JmapSession>> {
            self.session.as_ref()
        }

        fn set_session(&mut self, session: Arc<JmapSession>) {
            self.session = Some(session);
        }

        fn http_auth(&self) -> &SecretString {
            &self.http_auth
        }
    }

    /// Runs a session discovery on `https://mail.example.com` against
    /// `replies`, returning its result and the request lines written.
    fn session_get(
        replies: Vec<HttpOutput<'static>>,
    ) -> (Result<String, JmapClientError>, Vec<String>) {
        let mut client = Scripted {
            replies,
            lines: Vec::new(),
            session: None,
            holders: Vec::new(),
            http_auth: SecretString::from("Bearer t"),
        };
        let url: Url = "https://mail.example.com".parse().unwrap();

        let username = client
            .session_get(&url)
            .map(|session| session.username.clone());

        (username, client.lines)
    }

    fn redirect(location: &str, extra: &[(&str, &str)]) -> HttpOutput<'static> {
        let mut headers = vec![("Location", location)];
        headers.extend_from_slice(extra);
        send_with(301, &headers)
    }

    fn session() -> HttpOutput<'static> {
        let body = br#"{
            "capabilities": {}, "accounts": {}, "primaryAccounts": {}, "username": "alice",
            "apiUrl": "https://mail.example.com/jmap/", "downloadUrl": "", "uploadUrl": "",
            "eventSourceUrl": "", "state": "s"
        }"#;

        ok(body)
    }

    #[test]
    fn session_get_follows_a_same_origin_redirect() {
        let (username, requests) = session_get(vec![redirect("/jmap/session", &[]), session()]);

        assert_eq!(username.unwrap(), "alice");
        assert_eq!(
            requests,
            [
                "GET /.well-known/jmap HTTP/1.1",
                "GET /jmap/session HTTP/1.1"
            ]
        );
    }

    #[test]
    fn session_get_refuses_a_cross_origin_redirect() {
        let location = "https://other.example.com/jmap/session";
        let (username, requests) = session_get(vec![redirect(location, &[])]);

        assert!(matches!(
            username,
            Err(JmapClientError::SessionGet(JmapSessionGetError::UnexpectedRedirect(url)))
                if url.as_str() == location
        ));
        assert_eq!(requests.len(), 1);
    }

    /// The connection is the host's: a redirect closing it is followed
    /// on a new one, which the layer opens.
    #[test]
    fn session_get_follows_a_redirect_closing_the_connection() {
        let reply = redirect("/jmap/session", &[("Connection", "close")]);
        let (username, requests) = session_get(vec![reply, session()]);

        assert_eq!(username.unwrap(), "alice");
        assert_eq!(requests.len(), 2);
    }

    #[test]
    fn session_get_stops_after_five_redirects() {
        let replies = (0..6).map(|_| redirect("/jmap/session", &[])).collect();
        let (username, requests) = session_get(replies);

        assert!(matches!(
            username,
            Err(JmapClientError::SessionGet(
                JmapSessionGetError::UnexpectedRedirect(_)
            ))
        ));
        assert_eq!(requests.len(), 6);
    }

    /// An async client whose transport is never reached.
    struct Detached {
        http_auth: SecretString,
    }

    impl JmapClientAsync for Detached {
        async fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, JmapClientError>
        where
            F: Future<Output = Result<T, E>> + Send,
            T: Send,
            E: Send,
            JmapClientError: From<E>,
        {
            drop(coroutine);
            Err(JmapClientError::MissingSession)
        }

        fn session(&self) -> Option<&Arc<JmapSession>> {
            None
        }

        fn set_session(&mut self, _session: Arc<JmapSession>) {}

        fn http_auth(&self) -> &SecretString {
            &self.http_auth
        }
    }

    fn assert_send<T: Send>(_: T) {}

    /// The futures of the async twin move onto a spawned task.
    #[test]
    fn async_methods_are_send() {
        let mut client = Detached {
            http_auth: SecretString::from("Bearer t"),
        };
        let url: Url = "https://mail.example.com".parse().unwrap();
        let opts = JmapEventSourceOptions::default();

        assert_send(client.session_get(&url));
        assert_send(client.mailbox_get(Default::default()));
        assert_send(client.email_changes("s1", Default::default()));
        assert_send(client.event_source_open(&["Email"], 30, JmapCloseAfter::State, opts));
        assert_send(client.blob_download(&url));
    }

    #[test]
    fn a_method_before_the_session_fails_without_a_request() {
        let mut client = Scripted {
            replies: Vec::new(),
            lines: Vec::new(),
            session: None,
            holders: Vec::new(),
            http_auth: SecretString::from("Bearer t"),
        };

        let err = client.mailbox_get(Default::default()).unwrap_err();

        assert!(matches!(err, JmapClientError::MissingSession));
        assert!(client.lines.is_empty());
    }

    /// A client whose session names the mail account `A`, answering with
    /// `replies`.
    fn with_session(replies: Vec<HttpOutput<'static>>) -> Scripted {
        let session = serde_json::json!({
            "username": "alice",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
            "capabilities": {},
            "apiUrl": "https://mail.example.com/jmap/",
            "downloadUrl": "",
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": "s",
        });

        Scripted {
            replies,
            lines: Vec::new(),
            session: Some(Arc::new(serde_json::from_value(session).unwrap())),
            holders: Vec::new(),
            http_auth: SecretString::from("Bearer t"),
        }
    }

    /// A method hands its coroutine the session the client holds, not a
    /// copy of it: each run starts with the coroutine holding it beside
    /// the client, which keeps the one allocation.
    #[test]
    fn a_method_shares_the_session_with_its_coroutine() {
        let mut client = with_session(vec![send(403, b"")]);
        let session = client.session.as_ref().map(Arc::as_ptr);

        client.mailbox_get(Default::default()).unwrap_err();
        client.replies = vec![send(403, b"")];
        client
            .email_get(Vec::new(), Default::default())
            .unwrap_err();

        assert_eq!(client.holders, [2, 2]);
        assert_eq!(client.session.as_ref().map(Arc::as_ptr), session);
        assert_eq!(client.session.as_ref().map(Arc::strong_count), Some(1));
    }

    /// The same network failure reads the same whatever the method, and a
    /// failure of JMAP's own reads as none.
    #[test]
    fn http_send_error_tells_the_network_from_a_refusal() {
        let connect = fail(HttpSendError::Connect(NetError::TimedOut));
        let mut client = with_session(vec![connect]);
        let err = client.mailbox_set(Default::default()).unwrap_err();
        assert!(
            matches!(err.http_send_error(), Some(HttpSendError::Connect(_))),
            "{err:?}"
        );

        let lost = fail(HttpSendError::Net(NetError::Eof));
        let mut client = with_session(vec![lost]);
        let err = client
            .email_get(Vec::new(), Default::default())
            .unwrap_err();
        assert!(
            matches!(err.http_send_error(), Some(HttpSendError::Net(_))),
            "{err:?}"
        );

        let cut = fail(HttpSendError::Send(Http11SendError::Eof));
        let mut client = with_session(vec![cut]);
        let url: Url = "https://mail.example.com/blob".parse().unwrap();
        let err = client.blob_download(&url).unwrap_err();
        assert!(
            matches!(err.http_send_error(), Some(HttpSendError::Send(_))),
            "{err:?}"
        );

        let mut client = with_session(vec![send(403, b"")]);
        let err = client.mailbox_get(Default::default()).unwrap_err();
        assert!(err.http_send_error().is_none(), "{err:?}");

        let transport = HttpClientError::Send(HttpSendError::Net(NetError::Interrupted));
        let err = JmapClientError::Transport(Box::new(transport));
        assert!(matches!(
            err.http_send_error(),
            Some(HttpSendError::Net(NetError::Interrupted))
        ));

        assert!(JmapClientError::MissingSession.http_send_error().is_none());
    }

    /// A request refused before any byte of it was sent (a scheme the
    /// layer does not speak, a credential breaking the head, a URL with no
    /// host) is no failure of the exchange, whoever refused it.
    #[test]
    fn http_send_error_is_none_for_a_refusal() {
        use io_free::io::Io;
        use io_http::{coroutine::Http, rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN};

        use io_jmap::rfc8620::blob_download::jmap_blob_download;

        let max = HTTP_DEFAULT_MAX_BODY_LEN;
        let auth = SecretString::from("Bearer t");
        let ftp: Url = "ftp://mail.example.com/blob".parse().unwrap();
        let download = jmap_blob_download(Io::<Http>::new(), &auth, &ftp, max);
        let err = JmapClientError::from(layered(download, &[]).0.unwrap_err());
        assert!(err.http_send_error().is_none(), "{err:?}");

        let injected = SecretString::from("Bearer t\r\nX-Injected: 1");
        let url: Url = "https://mail.example.com/blob".parse().unwrap();
        let download = jmap_blob_download(Io::<Http>::new(), &injected, &url, max);
        let err = JmapClientError::from(layered(download, &[]).0.unwrap_err());
        assert!(err.http_send_error().is_none(), "{err:?}");

        let transport = HttpClientError::Send(HttpSendError::UrlMissingHost);
        let err = JmapClientError::Transport(Box::new(transport));
        assert!(err.http_send_error().is_none(), "{err:?}");
    }

    /// The std client offers `http/1.1` through ALPN unless the options
    /// name protocols of their own, which replace it.
    #[cfg(feature = "std")]
    #[test]
    fn std_client_offers_http11_unless_the_options_name_protocols() {
        use alloc::string::ToString;

        use io_jmap::client::{connect::JmapClientConnectOptions, std::JmapClientStd};

        let auth = SecretString::from("Bearer t");
        let mut client = JmapClientStd::new(auth.clone(), Default::default());
        assert_eq!(client.http().layer().alpn, ["http/1.1"]);

        let mut opts = JmapClientConnectOptions::default();
        opts.tls.rustls.alpn = vec!["h2".to_string()];
        let mut client = JmapClientStd::new(auth, opts);
        assert_eq!(client.http().layer().alpn, ["h2"]);
    }

    /// Each message of a chain says its own level once: none repeats the
    /// message of the error its `source` returns (GUIDELINES crate-009).
    #[test]
    fn no_error_message_repeats_its_source() {
        use core::error::Error;

        use alloc::string::ToString;

        use io_jmap::{
            rfc8620::{
                blob_download::JmapBlobDownloadError, blob_upload::JmapBlobUploadError,
                error::JmapMethodError, event_source::JmapStateChangeParseError,
                event_source::subscribe::JmapEventSourceError, get::JmapGetError,
                send::JmapSendError, session::JmapSessionAccountError, set::JmapSetError,
            },
            rfc8621::{
                email::set::JmapEmailSetError,
                mailbox::{get::JmapMailboxGetError, query::JmapMailboxQueryError},
                vacation_response::set::JmapVacationResponseSetError,
            },
        };

        let lost = || HttpSendError::Connect(NetError::Eof);
        let send = || JmapSendError::Send(lost());
        let forbidden = || JmapMethodError::Forbidden { description: None };
        let parse = || serde_json::from_str::<u8>("x").unwrap_err();

        let errors: Vec<Box<dyn Error>> = vec![
            Box::new(send()),
            Box::new(JmapSendError::ParseResponse(parse())),
            Box::new(JmapGetError::Send(send())),
            Box::new(JmapGetError::Method(forbidden())),
            Box::new(JmapSetError::Send(send())),
            Box::new(JmapMailboxGetError::Get(JmapGetError::Send(send()))),
            Box::new(JmapMailboxGetError::Account(JmapSessionAccountError(
                "urn:ietf:params:jmap:mail".into(),
            ))),
            Box::new(JmapMailboxQueryError::Send(send())),
            Box::new(JmapMailboxQueryError::QueryMethod(forbidden())),
            Box::new(JmapEmailSetError::Set(JmapSetError::Method(forbidden()))),
            Box::new(JmapVacationResponseSetError::Send(send())),
            Box::new(JmapSessionGetError::Send(lost())),
            Box::new(JmapSessionGetError::ParseSession(parse())),
            Box::new(JmapEventSourceError::Send(lost())),
            Box::new(JmapEventSourceError::DecodeFrame(
                JmapStateChangeParseError::InvalidJson(parse()),
            )),
            Box::new(JmapBlobDownloadError::Send(lost())),
            Box::new(JmapBlobUploadError::Send(lost())),
            Box::new(JmapClientError::MailboxGet(JmapMailboxGetError::Get(
                JmapGetError::Send(send()),
            ))),
        ];

        for err in errors {
            let mut cur: Option<&dyn Error> = Some(err.as_ref());
            let mut chain = Vec::new();

            while let Some(err) = cur {
                chain.push(err.to_string());
                cur = err.source();
            }

            for pair in chain.windows(2) {
                assert!(!pair[0].contains(&pair[1]), "{chain:#?}");
            }
        }
    }
}

#[cfg(feature = "std")]
mod loopback {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::{TcpListener, TcpStream},
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        },
        thread,
        time::Duration,
    };

    use io_jmap::{
        client::{JmapClient, std::JmapClientStd},
        rfc8620::event_source::{JmapCloseAfter, subscribe::JmapEventSourceOptions},
    };
    use secrecy::SecretString;
    use url::Url;

    /// Serves `listener`, handing every request on a connection to `answer`
    /// with its path, the reader past its body and the connection to write
    /// on; `answer` gives whether the connection stays open for the next
    /// request. Counts the connections.
    fn serve<A>(listener: TcpListener, accepted: Arc<AtomicUsize>, answer: A)
    where
        A: Fn(&str, &mut BufReader<TcpStream>, &mut TcpStream) -> bool + Send + Clone + 'static,
    {
        for stream in listener.incoming() {
            let stream = stream.unwrap();
            accepted.fetch_add(1, Ordering::SeqCst);
            let answer = answer.clone();

            thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut out = stream;

                loop {
                    let mut line = String::new();

                    if reader.read_line(&mut line).unwrap_or(0) == 0 {
                        break;
                    }

                    let path = line.split(' ').nth(1).unwrap_or_default().to_owned();
                    let mut len = 0;

                    loop {
                        let mut header = String::new();
                        reader.read_line(&mut header).unwrap();

                        if header == "\r\n" {
                            break;
                        }

                        if let Some(value) =
                            header.to_ascii_lowercase().strip_prefix("content-length:")
                        {
                            len = value.trim().parse().unwrap();
                        }
                    }

                    let mut body = vec![0; len];
                    reader.read_exact(&mut body).unwrap();

                    if !answer(&path, &mut reader, &mut out) {
                        break;
                    }
                }
            });
        }
    }

    /// Writes a 200 carrying the JSON `body`, the connection kept alive.
    fn json(out: &mut TcpStream, body: &str) -> bool {
        let len = body.len();
        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json";
        write!(out, "{head}\r\nContent-Length: {len}\r\n\r\n{body}").unwrap();
        true
    }

    /// Writes the head of a chunked event stream.
    fn events_head(out: &mut TcpStream) -> std::io::Result<()> {
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream";
        write!(out, "{head}\r\nTransfer-Encoding: chunked\r\n\r\n")
    }

    /// Writes one ping frame (RFC 8620 §7.3) as a chunk.
    fn events_ping(out: &mut TcpStream) -> std::io::Result<()> {
        let ping = "event: ping\ndata: {\"interval\":1}\n\n";
        write!(out, "{:x}\r\n{ping}\r\n", ping.len())
    }

    /// A session whose API and Event Source are on `base`.
    fn session(base: &str) -> String {
        serde_json::json!({
        "username": "alice",
        "accounts": {},
        "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
        "capabilities": { "urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {} },
        "apiUrl": format!("{base}/api"),
        "downloadUrl": "",
        "uploadUrl": "",
        "eventSourceUrl": format!("{base}/events?types={{types}}&closeafter={{closeafter}}&ping={{ping}}"),
        "state": "s",
    })
    .to_string()
    }

    /// An empty `Mailbox/get` response.
    fn no_mailboxes() -> String {
        serde_json::json!({
            "methodResponses": [["Mailbox/get", {
                "accountId": "A",
                "state": "m1",
                "list": [],
                "notFound": [],
            }, "c0"]],
            "sessionState": "s",
        })
        .to_string()
    }

    /// The session, a mailbox listing and two blobs on another origin: one
    /// connection per origin, each kept for the requests after.
    #[test]
    fn requests_share_one_connection_per_origin() {
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let blobs = TcpListener::bind("127.0.0.1:0").unwrap();
        let api_url = format!("http://{}", api.local_addr().unwrap());
        let blob_url = format!("http://{}", blobs.local_addr().unwrap());

        let session = serde_json::json!({
            "username": "alice",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
            "capabilities": { "urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {} },
            "apiUrl": format!("{api_url}/api"),
            "downloadUrl": format!("{blob_url}/download/{{accountId}}/{{blobId}}/{{name}}"),
            "uploadUrl": format!("{api_url}/upload/{{accountId}}"),
            "eventSourceUrl": format!("{api_url}/events"),
            "state": "s",
        })
        .to_string();
        let mailboxes = serde_json::json!({
            "methodResponses": [["Mailbox/get", {
                "accountId": "A",
                "state": "m1",
                "list": [{ "id": "M1", "name": "Inbox" }],
                "notFound": [],
            }, "c0"]],
            "sessionState": "s",
        })
        .to_string();

        let api_connections = Arc::new(AtomicUsize::new(0));
        let blob_connections = Arc::new(AtomicUsize::new(0));

        let accepted = api_connections.clone();
        thread::spawn(move || {
            serve(api, accepted, move |path, _, out| match path {
                "/.well-known/jmap" => json(out, &session),
                _ => json(out, &mailboxes),
            })
        });

        let accepted = blob_connections.clone();
        thread::spawn(move || {
            serve(blobs, accepted, |path, _, out| {
                json(out, &format!("blob at {path}"))
            })
        });

        let url: Url = api_url.parse().unwrap();
        let auth = SecretString::from("Bearer t");
        let mut client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();
        assert_eq!(client.session().unwrap().username, "alice");

        let out = client.mailbox_get(Default::default()).unwrap();
        assert_eq!(out.mailboxes[0].name.as_deref(), Some("Inbox"));

        for blob in ["B1", "B2"] {
            let session = client.session().unwrap();
            let download_url = session
                .resolve_download_url("A", blob, "x.eml", "message/rfc822")
                .unwrap();
            let data = client.blob_download(&download_url).unwrap();
            let expected = format!("blob at /download/A/{blob}/x.eml");
            assert_eq!(String::from_utf8(data).unwrap(), expected);
        }

        assert_eq!(api_connections.load(Ordering::SeqCst), 1);
        assert_eq!(blob_connections.load(Ordering::SeqCst), 1);
    }

    /// A redirect closing its connection: the layer opens a new one for the
    /// request it leads to.
    #[test]
    fn session_redirect_closing_the_connection_is_followed_on_a_new_one() {
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", api.local_addr().unwrap());
        let session = session(&base);
        let accepted = Arc::new(AtomicUsize::new(0));

        let connections = accepted.clone();
        thread::spawn(move || {
            serve(api, connections, move |path, _, out| match path {
                "/.well-known/jmap" => {
                    let head = "HTTP/1.1 301 Moved Permanently\r\nLocation: /jmap/session";
                    write!(
                        out,
                        "{head}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n"
                    )
                    .unwrap();
                    false
                }
                _ => json(out, &session),
            })
        });

        let url: Url = base.parse().unwrap();
        let auth = SecretString::from("Bearer t");
        let client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();

        assert_eq!(client.session().unwrap().username, "alice");
        assert_eq!(accepted.load(Ordering::SeqCst), 2);
    }

    /// A blob download redirected on its own origin is followed, one
    /// redirected to another origin fails unsent, as io-http's layer
    /// replies the coroutine's proposal.
    #[test]
    fn blob_download_follows_a_redirect_on_its_origin_only() {
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let other = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", api.local_addr().unwrap());
        let other_url = format!("http://{}/blob", other.local_addr().unwrap());

        let session = serde_json::json!({
            "username": "alice",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:mail": "A" },
            "capabilities": { "urn:ietf:params:jmap:core": {}, "urn:ietf:params:jmap:mail": {} },
            "apiUrl": format!("{base}/api"),
            "downloadUrl": format!("{base}/download/{{accountId}}/{{blobId}}/{{name}}"),
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": "s",
        })
        .to_string();

        let (served, seen) = mpsc::channel();
        let api_connections = Arc::new(AtomicUsize::new(0));
        let other_connections = Arc::new(AtomicUsize::new(0));

        let accepted = api_connections.clone();
        let location = other_url.clone();
        thread::spawn(move || {
            serve(api, accepted, move |path, _, out| match path {
                "/.well-known/jmap" => json(out, &session),
                "/download/A/B1/x.eml" => {
                    let head = "HTTP/1.1 302 Found\r\nLocation: /blobs/B1";
                    write!(out, "{head}\r\nContent-Length: 0\r\n\r\n").unwrap();
                    true
                }
                "/download/A/B2/x.eml" => {
                    let head = format!("HTTP/1.1 302 Found\r\nLocation: {location}");
                    write!(out, "{head}\r\nContent-Length: 0\r\n\r\n").unwrap();
                    true
                }
                _ => {
                    served.send(path.to_owned()).unwrap();
                    json(out, &format!("blob at {path}"))
                }
            })
        });

        let accepted = other_connections.clone();
        thread::spawn(move || serve(other, accepted, |_, _, out| json(out, "elsewhere")));

        let url: Url = base.parse().unwrap();
        let auth = SecretString::from("Bearer t");
        let mut client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();

        let download = |client: &JmapClientStd, blob| {
            let session = client.session().unwrap();
            let resolved = session.resolve_download_url("A", blob, "x.eml", "message/rfc822");
            resolved.unwrap()
        };

        let followed = download(&client, "B1");
        let data = client.blob_download(&followed).unwrap();
        assert_eq!(String::from_utf8(data).unwrap(), "blob at /blobs/B1");
        assert_eq!(seen.try_recv().unwrap(), "/blobs/B1");

        let refused = download(&client, "B2");
        let err = client.blob_download(&refused).unwrap_err();
        assert!(err.to_string().contains("unexpected redirect"), "{err}");
        assert_eq!(other_connections.load(Ordering::SeqCst), 0);
    }

    /// A server sending only pings: each hands control back, so that a
    /// caller checks its own stop condition at the server's pace.
    #[test]
    fn pings_hand_control_back() {
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", api.local_addr().unwrap());
        let session = session(&base);

        thread::spawn(move || {
            serve(api, Default::default(), move |path, _, out| {
                if !path.starts_with("/events") {
                    return json(out, &session);
                }

                if events_head(out).is_err() {
                    return false;
                }

                while events_ping(out).is_ok() {
                    thread::sleep(Duration::from_millis(100));
                }

                false
            })
        });

        let (tx, rx) = mpsc::channel();

        thread::spawn(move || {
            let url: Url = base.parse().unwrap();
            let auth = SecretString::from("Bearer t");
            let mut client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();
            let opts = JmapEventSourceOptions::default();
            let close_after = JmapCloseAfter::No;
            let mut source = client
                .event_source_open(&["Email"], 1, close_after, opts)
                .unwrap();

            let next = client.event_source_next(&mut source);
            let _ = tx.send(format!("{next:?}"));
            let _ = client.event_source_close(source);
        });

        let next = rx.recv_timeout(Duration::from_secs(5));
        assert_eq!(next.as_deref(), Ok("Ok(Some(Ping))"), "blocked after pings");
    }

    /// A source given up without its close, as a caller bailing out with `?`
    /// does: the client closes its connection at its next request.
    #[test]
    fn dropped_event_source_is_closed_at_the_next_request() {
        let api = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", api.local_addr().unwrap());
        let session = session(&base);
        let events_closed = Arc::new(AtomicBool::new(false));

        let closed = events_closed.clone();
        thread::spawn(move || {
            serve(api, Default::default(), move |path, reader, out| {
                if path.starts_with("/.well-known") {
                    return json(out, &session);
                }

                if !path.starts_with("/events") {
                    return json(out, &no_mailboxes());
                }

                events_head(out).unwrap();
                events_ping(out).unwrap();
                let _ = reader.read_to_end(&mut Vec::new());
                closed.store(true, Ordering::SeqCst);
                false
            })
        });

        let url: Url = base.parse().unwrap();
        let auth = SecretString::from("Bearer t");
        let mut client = JmapClientStd::connect(&url, auth, Default::default()).unwrap();
        let opts = JmapEventSourceOptions::default();
        let source = client
            .event_source_open(&["Email"], 30, JmapCloseAfter::No, opts)
            .unwrap();

        drop(source);
        client.mailbox_get(Default::default()).unwrap();

        for _ in 0..50 {
            if events_closed.load(Ordering::SeqCst) {
                return;
            }

            thread::sleep(Duration::from_millis(20));
        }

        panic!("the connection of the dropped source is still open");
    }
}
