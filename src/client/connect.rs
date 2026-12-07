//! # JMAP client connect
//!
//! [`JmapClientConnectOptions`], how the client reaches the server: TLS, proxy
//! and read timeout, naming no runtime, so an async client would take them too.
//! Gated on `std` while io-http's [`HTTP_READ_TIMEOUT`] is.

use core::time::Duration;

use io_http::client::HTTP_READ_TIMEOUT;
use pimalaya_stream::{proxy::Proxy, tls::Tls};

/// Optional settings of a client connect.
///
/// The default uses the TLS backend default, resolves the proxy from the
/// environment and waits [`HTTP_READ_TIMEOUT`] for a read.
#[derive(Clone, Debug)]
pub struct JmapClientConnectOptions {
    /// How `https` connections are secured.
    ///
    /// A non-empty `tls.rustls.alpn` replaces the ALPN protocols offered;
    /// empty, the default, offers `http/1.1`.
    pub tls: Tls,
    /// How the connections reach the server: [`Proxy::System`] resolves it
    /// from the environment, [`Proxy::None`] connects directly.
    pub proxy: Proxy,
    /// How long a read waits for the server, `None` waiting for ever.
    ///
    /// Defaults to [`HTTP_READ_TIMEOUT`] (60 s): a server gone silent fails
    /// the request as lost rather than blocking it. An Event Source
    /// subscription asks a `ping` under it.
    pub read_timeout: Option<Duration>,
}

impl Default for JmapClientConnectOptions {
    fn default() -> Self {
        Self {
            tls: Tls::default(),
            proxy: Proxy::default(),
            read_timeout: Some(HTTP_READ_TIMEOUT),
        }
    }
}
