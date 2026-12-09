//! # Push subscription example
//!
//! Exercise the JMAP PushSubscription lifecycle (RFC 8620 §7.2) through
//! the commands of `JmapRun`, on a catalogue over io-free-hosts' net
//! module: list, create, verify, destroy.
//!
//! The example takes its TLS provider from the dev-dependency on
//! io-free-hosts (`rustls-ring`): an application picks its own there.
//!
//! # Usage
//!
//! List existing push subscriptions:
//!
//! ```sh
//! JMAP_URL=https://api.fastmail.com/jmap/session/ \
//!   JMAP_TOKEN='Bearer <your-token>' \
//!   cargo run --example push_subscription
//! ```
//!
//! Create a subscription (the server then POSTs a PushVerification object to
//! the given URL; optionally restrict pushed types with a comma-separated
//! JMAP_PUSH_TYPES, and set your own device ID with JMAP_PUSH_DEVICE_ID):
//!
//! ```sh
//! JMAP_PUSH_URL='https://push.example.com/?device=X8980fc' \
//!   JMAP_URL=… JMAP_TOKEN=… cargo run --example push_subscription
//! ```
//!
//! Verify it with the code received on the push URL:
//!
//! ```sh
//! JMAP_PUSH_ID=P1 JMAP_PUSH_CODE=b210ef734fe5f439c1ca386421359f7b \
//!   JMAP_URL=… JMAP_TOKEN=… cargo run --example push_subscription
//! ```
//!
//! Destroy it:
//!
//! ```sh
//! JMAP_PUSH_DESTROY=P1 \
//!   JMAP_URL=… JMAP_TOKEN=… cargo run --example push_subscription
//! ```

use std::{env, sync::Arc};

use io_free_hosts::net::view::NetView;
use io_jmap::{
    client::{JmapClientState, JmapRun},
    rfc8620::push_subscription::{
        get::JmapPushSubscriptionGetOptions,
        set::{
            JmapPushSubscriptionCreate, JmapPushSubscriptionSetArgs, JmapPushSubscriptionUpdate,
        },
    },
};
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
    app.jmap_session_get(&mut state, &url).unwrap();

    if let Ok(push_url) = env::var("JMAP_PUSH_URL") {
        let device_client_id =
            env::var("JMAP_PUSH_DEVICE_ID").unwrap_or_else(|_| "io-jmap-example".into());
        let types = env::var("JMAP_PUSH_TYPES")
            .ok()
            .map(|types| types.split(',').map(Into::into).collect());

        let mut args = JmapPushSubscriptionSetArgs::default();
        args.create(
            "c1",
            JmapPushSubscriptionCreate {
                device_client_id,
                url: push_url,
                types,
                ..Default::default()
            },
        );

        let out = app.jmap_push_subscription_set(&mut state, args).unwrap();

        for sub in out.created.values() {
            println!("created subscription {}, awaiting verification", sub.id);
        }
        for (client_id, err) in &out.not_created {
            println!("not created {client_id}: {}", err.r#type);
        }
    }

    if let (Ok(id), Ok(code)) = (env::var("JMAP_PUSH_ID"), env::var("JMAP_PUSH_CODE")) {
        let mut args = JmapPushSubscriptionSetArgs::default();
        args.update(
            &id,
            JmapPushSubscriptionUpdate {
                verification_code: Some(code),
                ..Default::default()
            },
        );

        let out = app.jmap_push_subscription_set(&mut state, args).unwrap();

        if out.updated.contains_key(&id) {
            println!("verified subscription {id}");
        }
        for (id, err) in &out.not_updated {
            println!("not updated {id}: {}", err.r#type);
        }
    }

    if let Ok(id) = env::var("JMAP_PUSH_DESTROY") {
        let mut args = JmapPushSubscriptionSetArgs::default();
        args.destroy(&id);

        let out = app.jmap_push_subscription_set(&mut state, args).unwrap();

        for id in &out.destroyed {
            println!("destroyed subscription {id}");
        }
        for (id, err) in &out.not_destroyed {
            println!("not destroyed {id}: {}", err.r#type);
        }
    }

    let out = app
        .jmap_push_subscription_get(&mut state, JmapPushSubscriptionGetOptions::default())
        .unwrap();

    println!("{} push subscription(s):", out.subscriptions.len());

    for sub in &out.subscriptions {
        println!(
            "- id: {}, device: {}, verified: {}, expires: {}, types: {}",
            sub.id,
            sub.device_client_id.as_deref().unwrap_or("<none>"),
            sub.verification_code.is_some(),
            sub.expires.as_deref().unwrap_or("<none>"),
            sub.types
                .as_ref()
                .map(|types| types.join(","))
                .unwrap_or_else(|| "<all>".into()),
        );
    }
}
