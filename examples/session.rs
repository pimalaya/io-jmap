//! # Session example
//!
//! Resolve a JMAP session through `JmapRun::jmap_session_get`, on a
//! catalogue over io-free-hosts' net module.
//!
//! The example takes its TLS provider from the dev-dependency on
//! io-free-hosts (`rustls-ring`): an application picks its own there.
//!
//! # Usage
//!
//! ```sh
//! JMAP_URL=https://api.fastmail.com/jmap/session/ \
//!   JMAP_TOKEN='Bearer <your-token>' \
//!   cargo run --example session
//! ```

use std::{env, sync::Arc};

use io_free_hosts::net::view::NetView;
use io_jmap::client::{JmapClientState, JmapRun};
use secrecy::SecretString;
use url::Url;

io_free::app! {
    net: io_free_hosts::net::std;
    env: io_free_hosts::env::std;
}

/// The application's configuration: the net view alone, shared with the
/// net module.
struct Config(Arc<NetView>);

impl AsRef<Arc<NetView>> for Config {
    fn as_ref(&self) -> &Arc<NetView> {
        &self.0
    }
}

fn main() {
    env_logger::init();

    let url: Url = env::var("JMAP_URL")
        .expect("JMAP_URL env var")
        .parse()
        .expect("valid JMAP_URL");

    let http_auth = SecretString::from(env::var("JMAP_TOKEN").expect("JMAP_TOKEN env var"));

    let config = Config(Arc::new(NetView::default()));
    let mut app = App::new(&config);
    let mut state = JmapClientState::new(http_auth);
    let session = app.jmap_session_get(&mut state, &url).unwrap();

    println!("username: {}", session.username);
    println!("api url:  {}", session.api_url);
}
