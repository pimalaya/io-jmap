//! # Session example
//!
//! Resolve a JMAP session via the std-blocking [`JmapClientStd`].
//!
//! The example takes its TLS provider from the dev-dependency on
//! pimalaya-stream (`rustls-ring`): an application enables one on
//! pimalaya-stream itself.
//!
//! # Usage
//!
//! ```sh
//! JMAP_URL=https://api.fastmail.com/jmap/session/ \
//!   JMAP_TOKEN='Bearer <your-token>' \
//!   cargo run --example session
//! ```

use std::env;

use io_jmap::client::{JmapClient, std::JmapClientStd};
use secrecy::SecretString;
use url::Url;

fn main() {
    env_logger::init();

    let url: Url = env::var("JMAP_URL")
        .expect("JMAP_URL env var")
        .parse()
        .expect("valid JMAP_URL");

    let http_auth = SecretString::from(env::var("JMAP_TOKEN").expect("JMAP_TOKEN env var"));

    let client = JmapClientStd::connect(&url, http_auth, Default::default()).unwrap();
    let session = client.session().unwrap();

    println!("username: {}", session.username);
    println!("api url:  {}", session.api_url);
}
