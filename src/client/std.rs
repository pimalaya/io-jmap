//! # JMAP std client
//!
//! [`JmapClientStd`], the blocking implementation of [`JmapClient`]:
//! io-http's [`HttpClientStd`], an [`HttpLayer`] keeping one connection per
//! origin over pimalaya-stream's [`NetHost`].
//!
//! [`HttpLayer`]: io_http::layer::HttpLayer

use core::{fmt, future::Future};

use alloc::{boxed::Box, string::String, sync::Arc, vec::Vec};

use io_http::{
    client::{HttpClient, HttpClientError, HttpClientStd},
    coroutine::http_stream_close,
    rfc9110::send::HTTP_DEFAULT_MAX_BODY_LEN,
};
use log::debug;
use pimalaya_stream::net::NetHost;
use secrecy::SecretString;
use url::Url;

use crate::{
    client::{IO, JmapClient, connect::JmapClientConnectOptions, error::JmapClientError},
    rfc8620::{
        event_source::{
            JmapCloseAfter,
            subscribe::{
                JmapEventSource, JmapEventSourceLease, JmapEventSourceOptions,
                jmap_event_source_open,
            },
        },
        session::JmapSession,
    },
};

/// Std-blocking JMAP client: io-http's [`HttpClientStd`], keeping one
/// connection per origin, plus the credential and the session.
///
/// It keeps a watch on every [`JmapEventSource`] its
/// [`JmapClient::event_source_open`] gave: one dropped unclosed (a caller
/// bailing out with `?` or `break`) has its stream closed before the next
/// request runs, its connection with it. A source opened by running
/// [`jmap_event_source_open`] through [`JmapClient::run`] has no such
/// watch, and keeps its connection until closed or the client is dropped.
pub struct JmapClientStd {
    http: HttpClientStd,
    /// The `Authorization` header value every request carries.
    pub http_auth: SecretString,
    /// The session read by [`JmapClient::session_get`], if any, shared
    /// with the coroutine of each method.
    pub session: Option<Arc<JmapSession>>,
    /// Maximum size in bytes of a blob read by
    /// [`JmapClient::blob_download`]. Defaults to
    /// [`HTTP_DEFAULT_MAX_BODY_LEN`].
    pub max_blob_len: usize,
    /// The Event Sources opened and not known to have ended.
    sources: Vec<JmapEventSourceLease>,
}

impl JmapClientStd {
    /// Builds a client sending `http_auth` with every request, its
    /// connections opened with the TLS and the proxy of `opts` as the
    /// requests need them. Nothing is sent: run
    /// [`JmapClient::session_get`] next, or use [`Self::connect`].
    pub fn new(http_auth: SecretString, opts: JmapClientConnectOptions) -> Self {
        let JmapClientConnectOptions {
            tls,
            proxy,
            read_timeout,
        } = opts;

        let alpn = tls.rustls.alpn.clone();
        let mut http = HttpClientStd::new(NetHost::new(tls, proxy));
        http.read_timeout = read_timeout;

        if !alpn.is_empty() {
            http.layer().alpn = alpn;
        }

        Self {
            http,
            http_auth,
            session: None,
            max_blob_len: HTTP_DEFAULT_MAX_BODY_LEN,
            sources: Vec::new(),
        }
    }

    /// Builds a client around an already-discovered [`JmapSession`],
    /// skipping [`JmapClient::session_get`].
    pub fn from_parts(
        http_auth: SecretString,
        session: Arc<JmapSession>,
        opts: JmapClientConnectOptions,
    ) -> Self {
        let mut client = Self::new(http_auth, opts);
        client.session = Some(session);
        client
    }

    /// Builds a client and reads the session at `url`, a base URL for
    /// `/.well-known/jmap` discovery or a direct session endpoint, `http`
    /// or `https`.
    pub fn connect(
        url: &Url,
        http_auth: SecretString,
        opts: JmapClientConnectOptions,
    ) -> Result<Self, JmapClientError> {
        let mut client = Self::new(http_auth, opts);
        client.session_get(url)?;
        Ok(client)
    }

    /// Default ALPN list for JMAP TLS handshakes: `["http/1.1"]` (JMAP rides
    /// on HTTP/1.1). Exposed so config-based callers can share one source of
    /// truth.
    pub fn default_alpn() -> Vec<String> {
        HttpClientStd::default_alpn()
    }

    /// The HTTP client answering the requests: its layer (ALPN, head limit,
    /// probe) and its read timeout are the JMAP client's.
    pub fn http(&mut self) -> &mut HttpClientStd {
        &mut self.http
    }

    /// Closes the stream of every source dropped before its end, and
    /// forgets the sources that ended.
    ///
    /// A close failing is dropped: io-http's layer forgets the stream and
    /// closes its connection either way.
    fn close_dropped_sources(&mut self) {
        let mut i = 0;

        while let Some(source) = self.sources.get(i) {
            if source.is_done() {
                self.sources.swap_remove(i);
                continue;
            }

            if !source.is_dropped() {
                i += 1;
                continue;
            }

            let stream = self.sources.swap_remove(i).stream;
            debug!("close the stream of a dropped JMAP event source");
            let _ = self.http.run(http_stream_close(IO, stream));
        }
    }
}

impl JmapClient for JmapClientStd {
    fn run<F, T, E>(&mut self, coroutine: F) -> Result<T, JmapClientError>
    where
        F: Future<Output = Result<T, E>>,
        JmapClientError: From<E>,
    {
        self.close_dropped_sources();

        let coroutine = async { Ok::<_, HttpClientError>(coroutine.await) };

        match self.http.run(coroutine) {
            Ok(output) => Ok(output?),
            Err(err) => Err(JmapClientError::Transport(Box::new(err))),
        }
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

    fn max_blob_len(&self) -> usize {
        self.max_blob_len
    }

    /// Subscribes to the session's Event Source
    /// ([`jmap_event_source_open`]), keeping a watch on the source to
    /// close its stream at the next request once dropped unclosed.
    fn event_source_open(
        &mut self,
        types: &[&str],
        ping_seconds: u64,
        close_after: JmapCloseAfter,
        opts: JmapEventSourceOptions,
    ) -> Result<JmapEventSource, JmapClientError> {
        let (session, auth) = self.context()?;
        let open =
            jmap_event_source_open(IO, &session, &auth, types, ping_seconds, close_after, opts);

        let source = self.run(open)?;
        self.sources.push(source.lease());
        Ok(source)
    }
}

impl fmt::Debug for JmapClientStd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JmapClientStd")
            .field("http_auth", &self.http_auth)
            .field("session", &self.session)
            .field("max_blob_len", &self.max_blob_len)
            .finish_non_exhaustive()
    }
}
