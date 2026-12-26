//! # io-pim backend tests
//!
//! The capabilities of [`JmapPimConfig`] through io-pim's run, against a
//! local Stalwart and against Fastmail; both ignored by default.
//!
//! ```sh
//! ./tests/stalwart.sh
//! cargo test --features pim,vcard,ical --test pim stalwart -- --ignored
//!
//! FASTMAIL_API_TOKEN="<app-password-or-token>" \
//! FASTMAIL_EMAIL="user@fastmail.com" \
//! cargo test --features pim,vcard,ical --test pim fastmail -- --ignored
//! ```
//!
//! `STALWART_URL` names a Stalwart started elsewhere than on port 8080
//! (`STALWART_PORT` of tests/stalwart.sh).
//!
//! The contacts, with the `vcard` feature, have a flow of their own, in
//! tests/contacts/mod.rs, and the calendars, with the `ical` one, theirs,
//! in tests/events/mod.rs. The flow of the mail, on two scratch mailboxes
//! it creates then deletes:
//!
//! ```text
//! MAILBOX LIST, CREATE (x2), RENAME
//!   → MESSAGE ADD, ENVELOPE LIST, MESSAGE GET
//!   → FLAG WRITE, ENVELOPE SEARCH
//!   → MESSAGE COPY, MESSAGE DELETE (from the copy's mailbox), MESSAGE MOVE
//!   → SUBMIT to the account itself (identity, drafts and sent looked up),
//!     the copy found in the sent mailbox and the delivery in the inbox,
//!     both removed
//!   → VACATION GET, SET, GET, SET (the first answer restored)
//!   → MAILBOX DELETE (x2)
//! ```
//!
//! The watch of a mailbox, on Stalwart alone, polled on a scratch mailbox
//! each run ending at its first sleep:
//!
//! ```text
//! WATCH (read) → MESSAGE ADD → WATCH (+id) → FLAG WRITE → WATCH (id+flag)
//!   → MESSAGE DELETE, a state past the server's → WATCH (-id, from a listing)
//! ```

#![cfg(feature = "pim")]

#[cfg(feature = "vcard")]
mod contacts;
#[cfg(feature = "ical")]
mod events;

use std::{
    env, mem,
    sync::{Arc, atomic::AtomicBool},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use chrono::{DateTime, Utc};
use io_free::app;
use io_jmap::pim::{JmapPimAuth, JmapPimConfig, watch::JmapPimWatchState};
use io_net_std::view::NetView;
use io_pim::{
    backends::PimBackends,
    capability::PimDomain,
    endpoint::{PimEndpoint, PimMemo},
    mail::{
        envelope::{PimEnvelopeListParams, PimEnvelopes},
        flag::{PimFlag, PimFlagOp, PimFlagWriteParams},
        mailbox::{
            PimMailboxCreateParams, PimMailboxDeleteParams, PimMailboxListParams,
            PimMailboxRenameParams, PimMailboxRole,
        },
        message::{PimMessageAddParams, PimMessageCopyParams, PimMessageDeleteParams},
        search::{PimEnvelopeSearchParams, PimSearch, PimSearchFilter, PimSearchText},
        vacation::{PimVacation, PimVacationPatch, PimVacationSetParams},
    },
    run::{PimRun, PimSent},
    watch::{PimChange, PimWatchCollection, PimWatchOptions, PimWatchParams},
};
use io_time_std::TimeHostStd;
use pimalaya_config::secret::Secret;
use secrecy::SecretString;
use url::Url;

/// The events module: the changes a watch emits, kept in order, and the
/// failures of its sessions.
mod watched {
    use io_free::app::Listen;
    use io_pim::watch::{PimChange, PimEvent, PimWatchSession};

    /// The changes emitted so far, and the failures.
    #[derive(Default)]
    pub struct Watched {
        pub changes: Vec<PimChange>,
        pub lost: Vec<String>,
    }

    impl Listen<'_> for Watched {
        type Event = PimEvent;
        type View = ();

        fn new((): ()) -> Self {
            Self::default()
        }

        fn listen(&mut self, event: PimEvent) {
            match event {
                PimEvent::Changes(batch) => self.changes.extend(batch.changes),
                PimEvent::Session(PimWatchSession::Lost { error, .. }) => {
                    self.lost.push(format!("{error:?}"));
                }
                PimEvent::Session(_) => (),
            }
        }
    }

    pub type Module<'a> = Watched;
}

app! {
    net: io_net_std;
    env: io_env_std;
    process: io_process_std;
    time: io_time_std;
    events: crate::watched;
}

/// The configuration of the App: the net view alone.
struct Config(Arc<NetView>);

impl AsRef<Arc<NetView>> for Config {
    fn as_ref(&self) -> &Arc<NetView> {
        &self.0
    }
}

/// How long a message sent to the account may take to arrive.
const DELIVERY: Duration = Duration::from_secs(60);

type Backends = PimBackends<PimEndpoint<JmapPimConfig>>;

/// How old a scratch mailbox of an earlier run is before it is removed.
const STALE: u128 = 60 * 60 * 1000;

/// The flow against the local Stalwart of tests/stalwart.sh.
#[test]
#[ignore = "requires tests/stalwart.sh and --ignored"]
fn stalwart() {
    let (app, backends) = open_stalwart();
    run(app, backends, "test@pimalaya.org");
}

/// The contact flow against the local Stalwart of tests/stalwart.sh.
#[cfg(feature = "vcard")]
#[test]
#[ignore = "requires tests/stalwart.sh and --ignored"]
fn stalwart_contacts() {
    let (app, backends) = open_stalwart();
    let allows = contacts::Allows {
        contacts: true,
        addressbooks: true,
    };
    contacts::contacts(app, backends, allows);
}

/// The calendar flow against the local Stalwart of tests/stalwart.sh.
#[cfg(feature = "ical")]
#[test]
#[ignore = "requires tests/stalwart.sh and --ignored"]
fn stalwart_calendars() {
    let (app, backends) = open_stalwart();
    events::events(app, backends, true);
}

/// The watch of a mailbox against the local Stalwart of tests/stalwart.sh.
#[test]
#[ignore = "requires tests/stalwart.sh and --ignored"]
fn stalwart_watch() {
    let (app, backends) = open_stalwart();
    watch(app, backends);
}

/// The flow against Fastmail over HTTPS.
#[test]
#[ignore = "requires FASTMAIL_API_TOKEN + FASTMAIL_EMAIL env vars and --ignored"]
fn fastmail() {
    let email = env::var("FASTMAIL_EMAIL").expect("FASTMAIL_EMAIL not set");
    let (app, backends) = open_fastmail();
    run(app, backends, &email);
}

/// The contact flow against Fastmail, which lets no client create an
/// address book; skipped when the token does not reach the contacts.
#[cfg(feature = "vcard")]
#[test]
#[ignore = "requires FASTMAIL_API_TOKEN env var and --ignored"]
fn fastmail_contacts() {
    let (app, backends) = open_fastmail();
    let allows = contacts::Allows {
        contacts: false,
        addressbooks: false,
    };
    contacts::contacts(app, backends, allows);
}

/// The calendar flow against Fastmail; skipped when the token does not
/// reach the calendars or may not create one.
#[cfg(feature = "ical")]
#[test]
#[ignore = "requires FASTMAIL_API_TOKEN env var and --ignored"]
fn fastmail_calendars() {
    let (app, backends) = open_fastmail();
    events::events(app, backends, false);
}

/// The account of the local Stalwart of tests/stalwart.sh and its secret.
fn stalwart_account() -> (JmapPimConfig, SecretString) {
    let server = env::var("STALWART_URL").unwrap_or("http://localhost:8080".into());
    let auth = JmapPimAuth::Basic {
        username: "test@pimalaya.org".into(),
    };
    let config = config(&format!("{server}/.well-known/jmap"), auth);
    (config, SecretString::from("P!malaya-test-2026"))
}

fn open_stalwart() -> (App<'static>, Backends) {
    let (config, secret) = stalwart_account();
    open(config, secret)
}

fn open_fastmail() -> (App<'static>, Backends) {
    let token = env::var("FASTMAIL_API_TOKEN").expect("FASTMAIL_API_TOKEN not set");
    let url = "https://api.fastmail.com/jmap/session";
    open(config(url, JmapPimAuth::Bearer), SecretString::from(token))
}

/// The account of the session resource `server`.
fn config(server: &str, auth: JmapPimAuth) -> JmapPimConfig {
    JmapPimConfig {
        server: Url::parse(server).unwrap(),
        alpn: Vec::new(),
        auth,
        identity_id: None,
        drafts_mailbox_id: None,
        sent_mailbox_id: None,
        profile: Default::default(),
    }
}

/// An application holding `config`, its session opened by the first
/// capability.
fn open(config: JmapPimConfig, secret: SecretString) -> (App<'static>, Backends) {
    let _ = env_logger::try_init();

    let mut backends = PimBackends::new();
    let endpoint = PimEndpoint::new(config, Some(Secret::Raw(secret)));
    backends.push("jmap", endpoint);

    let view = NetView {
        read_timeout: Some(Duration::from_secs(60)),
        ..NetView::default()
    };
    let view = Config(Arc::new(view));
    (App::new(&view), backends)
}

/// The watch of a scratch mailbox, polled, each run ended by its first
/// sleep, the host's sleeps all interrupted: a first run reads the
/// mailbox, the next ones resume from the cursor and emit an arrival, a
/// flag set, then a removal read from a listing, the cursor's state one
/// past the server's, which it reads no changes from.
fn watch(mut app: App<'static>, mut backends: Backends) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let mailbox = format!("io-jmap-pim-{ts}-w");
    stale(&mut app, &mut backends, ts);

    let params = PimMailboxCreateParams {
        name: &mailbox,
        parent: None,
    };
    let created = app.mailbox_create(&mut backends, &params);
    created.unwrap_or_else(|err| panic!("MAILBOX CREATE {mailbox}: {err}"));

    let stop = Arc::new(AtomicBool::new(true));
    app.modules.time = TimeHostStd::interruptible(stop, Duration::from_millis(100));
    let (config, secret) = stalwart_account();
    let mut endpoint = PimEndpoint::new(config, Some(Secret::Raw(secret)));
    let mut cursor = None;

    assert!(watched(&mut app, &mut endpoint, &mailbox, &mut cursor).is_empty());
    assert!(
        cursor
            .as_ref()
            .is_some_and(|known| known.collections[0].items.is_empty())
    );

    let message = format!("Subject: io-jmap pim watch {ts}\r\n\r\nHello\r\n");
    let params = PimMessageAddParams {
        mailbox: &mailbox,
        message: message.as_bytes(),
        flags: &[],
    };
    let added = app.message_add(&mut backends, &params);
    let added = added.unwrap_or_else(|err| panic!("MESSAGE ADD: {err}"));
    let id = added.id.expect("an added message has an id");
    let changes = watched(&mut app, &mut endpoint, &mailbox, &mut cursor);
    assert_eq!(vec![format!("+{id}")], changes);

    let flagged = [PimFlag::from_raw("\\Flagged")];
    let params = PimFlagWriteParams {
        mailbox: &mailbox,
        ids: &[&id],
        flags: &flagged,
        op: PimFlagOp::Add,
    };
    let written = app.flag_write(&mut backends, &params);
    written.unwrap_or_else(|err| panic!("FLAG WRITE: {err}"));
    let changes = watched(&mut app, &mut endpoint, &mailbox, &mut cursor);
    assert_eq!(vec![format!("{id}+$flagged")], changes);

    let params = PimMessageDeleteParams {
        mailbox: &mailbox,
        ids: &[&id],
        trash: Some(&mailbox),
    };
    let deleted = app.message_delete(&mut backends, &params);
    deleted.unwrap_or_else(|err| panic!("MESSAGE DELETE: {err}"));
    if let Some(known) = &mut cursor {
        known.collections[0].state = String::from("szzzzzz");
    }
    let changes = watched(&mut app, &mut endpoint, &mailbox, &mut cursor);
    assert_eq!(vec![format!("-{id}")], changes);

    let params = PimMailboxDeleteParams { mailbox: &mailbox };
    let deleted = app.mailbox_delete(&mut backends, &params);
    deleted.unwrap_or_else(|err| panic!("MAILBOX DELETE {mailbox}: {err}"));
    app.close(&mut backends).unwrap();
}

/// Runs the watch of `mailbox` on `endpoint` from `cursor` until its
/// first sleep: the changes it emitted, each named.
fn watched(
    app: &mut App<'static>,
    endpoint: &mut PimEndpoint<JmapPimConfig>,
    mailbox: &str,
    cursor: &mut Option<JmapPimWatchState>,
) -> Vec<String> {
    let mailbox = PimWatchCollection {
        domain: PimDomain::Mail,
        name: mailbox,
    };
    let params = PimWatchParams {
        collections: &[mailbox],
        poll: Some(Duration::from_secs(1)),
        idle: None,
    };
    let opts = PimWatchOptions::default();
    let watched = app.watch(endpoint, &mut PimMemo::new(), &params, cursor, opts);
    watched.unwrap_or_else(|err| panic!("WATCH {}: {err}", mailbox.name));

    let lost = mem::take(&mut app.modules.events.lost);
    assert!(lost.is_empty(), "{lost:?}");

    let changes = mem::take(&mut app.modules.events.changes);
    let changes = changes.into_iter().map(|change| match change {
        PimChange::Added(id) => format!("+{id}"),
        PimChange::Removed(id) => format!("-{id}"),
        PimChange::Edited(id) => format!("~{id}"),
        PimChange::FlagsAdded { id, flags } => format!("{id}+{}", flags[0].raw),
        PimChange::FlagsRemoved { id, flags } => format!("{id}-{}", flags[0].raw),
    });
    changes.collect()
}

/// The mail flow on the account of address `email`.
fn run(mut app: App<'static>, mut backends: Backends, email: &str) {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let a = format!("io-jmap-pim-{ts}");
    let b = format!("io-jmap-pim-{ts}-b");
    let b2 = format!("io-jmap-pim-{ts}-c");

    stale(&mut app, &mut backends, ts);
    mailboxes(&mut app, &mut backends, &a, &b, &b2);
    let id = messages(&mut app, &mut backends, ts, email, &a, &b2);
    send(&mut app, &mut backends, ts, email);
    respond(&mut app, &mut backends);

    for mailbox in [a.as_str(), b2.as_str()] {
        let params = PimMailboxDeleteParams { mailbox };
        let deleted = app.mailbox_delete(&mut backends, &params);
        deleted.unwrap_or_else(|err| panic!("MAILBOX DELETE {mailbox}: {err}"));
    }

    let listed = app.envelope_list(&mut backends, &list("inbox"));
    let listed = listed.unwrap_or_else(|err| panic!("ENVELOPE LIST inbox: {err}"));
    assert!(listed.envelopes.iter().all(|e| e.id != id));

    app.close(&mut backends).unwrap();
}

fn list(mailbox: &str) -> PimEnvelopeListParams<'_> {
    PimEnvelopeListParams {
        mailbox,
        page: 1,
        size: Some(50),
        attachment: false,
    }
}

fn subjects(envelopes: &PimEnvelopes) -> Vec<&str> {
    let subjects = envelopes.envelopes.iter();
    subjects.filter_map(|e| e.subject.as_deref()).collect()
}

fn mailboxes(app: &mut App, backends: &mut Backends, a: &str, b: &str, b2: &str) {
    let params = PimMailboxListParams {
        counts: false,
        aliases: &[],
    };
    let listed = app.mailbox_list(backends, &params);
    let listed = listed.unwrap_or_else(|err| panic!("MAILBOX LIST: {err}"));
    let roles = Vec::from_iter(listed.mailboxes.iter().filter_map(|m| m.role.clone()));
    assert!(roles.contains(&PimMailboxRole::Inbox), "{roles:?}");

    for name in [a, b] {
        let params = PimMailboxCreateParams { name, parent: None };
        let created = app.mailbox_create(backends, &params);
        let created = created.unwrap_or_else(|err| panic!("MAILBOX CREATE {name}: {err}"));
        assert!(created.id.is_some());
    }

    let params = PimMailboxRenameParams {
        mailbox: b,
        name: b2,
    };
    let renamed = app.mailbox_rename(backends, &params);
    renamed.unwrap_or_else(|err| panic!("MAILBOX RENAME: {err}"));

    let params = PimMailboxListParams {
        counts: false,
        aliases: &[],
    };
    let listed = app.mailbox_list(backends, &params).unwrap();
    let names = Vec::from_iter(listed.mailboxes.iter().map(|m| m.name.as_str()));
    assert!(names.contains(&a), "{names:?}");
    assert!(names.contains(&b2), "{names:?}");
    assert!(!names.contains(&b), "{names:?}");
}

/// Adds a message to `a` and runs the message capabilities on it; gives
/// its id, the message left in `b2`.
fn messages(
    app: &mut App,
    backends: &mut Backends,
    ts: u128,
    email: &str,
    a: &str,
    b2: &str,
) -> String {
    let subject = format!("io-jmap pim add {ts}");
    let message = format!(
        "From: {email}\r\nTo: {email}\r\nSubject: {subject}\r\n\
         Message-ID: <add-{ts}@io-jmap.test>\r\n\r\nHello\r\n"
    );
    let seen = [PimFlag::from_raw("\\Seen")];
    let params = PimMessageAddParams {
        mailbox: a,
        message: message.as_bytes(),
        flags: &seen,
    };
    let added = app.message_add(backends, &params);
    let added = added.unwrap_or_else(|err| panic!("MESSAGE ADD: {err}"));
    let id = added.id.expect("an added message has an id");

    let listed = app.envelope_list(backends, &list(a));
    let listed = listed.unwrap_or_else(|err| panic!("ENVELOPE LIST: {err}"));
    assert_eq!(vec![subject.as_str()], subjects(&listed));
    assert_eq!(id, listed.envelopes[0].id);
    assert!(has(&listed.envelopes[0].flags, &seen));

    let params = io_pim::mail::message::PimMessageGetParams {
        mailbox: a,
        id: &id,
        seen: false,
    };
    let got = app.message_get(backends, &params);
    let got = got.unwrap_or_else(|err| panic!("MESSAGE GET: {err}"));
    let raw = String::from_utf8_lossy(&got.raw);
    assert!(raw.contains(&subject), "{raw}");

    let flagged = [PimFlag::from_raw("\\Flagged")];
    let params = PimFlagWriteParams {
        mailbox: a,
        ids: &[&id],
        flags: &flagged,
        op: PimFlagOp::Add,
    };
    let written = app.flag_write(backends, &params);
    written.unwrap_or_else(|err| panic!("FLAG WRITE: {err}"));
    let listed = app.envelope_list(backends, &list(a)).unwrap();
    assert!(has(&listed.envelopes[0].flags, &flagged));
    assert!(has(&listed.envelopes[0].flags, &seen));

    let filter = PimSearchFilter::Subject(PimSearchText {
        text: format!("{ts}"),
        phrase: false,
        prefix: false,
    });
    let search = PimSearch {
        filter: Some(&filter),
        sort: None,
    };
    let params = PimEnvelopeSearchParams {
        mailbox: a,
        search: &search,
        page: 1,
        size: Some(50),
        attachment: false,
    };
    let found = app.envelope_search(backends, &params);
    let found = found.unwrap_or_else(|err| panic!("ENVELOPE SEARCH: {err}"));
    assert_eq!(vec![subject.as_str()], subjects(&found));

    let params = PimMessageCopyParams {
        from: a,
        to: b2,
        ids: &[&id],
    };
    let copied = app.message_copy(backends, &params);
    let copied = copied.unwrap_or_else(|err| panic!("MESSAGE COPY: {err}"));
    assert_eq!(1, copied.count, "{:?}", copied.errors);
    assert_eq!(
        1,
        app.envelope_list(backends, &list(b2))
            .unwrap()
            .envelopes
            .len()
    );

    let params = PimMessageDeleteParams {
        mailbox: b2,
        ids: &[&id],
        trash: Some(b2),
    };
    let deleted = app.message_delete(backends, &params);
    deleted.unwrap_or_else(|err| panic!("MESSAGE DELETE: {err}"));
    assert!(
        app.envelope_list(backends, &list(b2))
            .unwrap()
            .envelopes
            .is_empty()
    );
    assert_eq!(
        1,
        app.envelope_list(backends, &list(a))
            .unwrap()
            .envelopes
            .len()
    );

    let params = PimMessageCopyParams {
        from: a,
        to: b2,
        ids: &[&id],
    };
    let moved = app.message_move(backends, &params);
    let moved = moved.unwrap_or_else(|err| panic!("MESSAGE MOVE: {err}"));
    assert_eq!(1, moved.count, "{:?}", moved.errors);
    assert!(
        app.envelope_list(backends, &list(a))
            .unwrap()
            .envelopes
            .is_empty()
    );
    assert_eq!(
        1,
        app.envelope_list(backends, &list(b2))
            .unwrap()
            .envelopes
            .len()
    );

    id
}

/// Sends a message to the account itself, finds it in the sent mailbox
/// and, once delivered, in the inbox, then removes both.
fn send(app: &mut App, backends: &mut Backends, ts: u128, email: &str) {
    let subject = format!("io-jmap pim send {ts}");
    let message = format!(
        "From: {email}\r\nTo: {email}\r\nSubject: {subject}\r\n\
         Message-ID: <send-{ts}@io-jmap.test>\r\n\r\nHello\r\n"
    );

    let sent = app.send(backends, message.as_bytes(), None);
    let sent = sent.unwrap_or_else(|err| panic!("SUBMIT: {err}"));
    assert!(matches!(sent, PimSent::Sent), "{sent:?}");

    for mailbox in ["sent", "inbox"] {
        let id = arrived(app, backends, mailbox, &subject);
        let params = PimMessageDeleteParams {
            mailbox,
            ids: &[&id],
            trash: Some(mailbox),
        };
        let deleted = app.message_delete(backends, &params);
        deleted.unwrap_or_else(|err| panic!("MESSAGE DELETE {mailbox}: {err}"));
    }
}

/// The id of the message of `subject` in `mailbox`, waited for.
fn arrived(app: &mut App, backends: &mut Backends, mailbox: &str, subject: &str) -> String {
    let start = Instant::now();

    loop {
        let listed = app.envelope_list(backends, &list(mailbox));
        let listed = listed.unwrap_or_else(|err| panic!("ENVELOPE LIST {mailbox}: {err}"));
        let mut envelopes = listed.envelopes.into_iter();

        if let Some(found) = envelopes.find(|e| e.subject.as_deref() == Some(subject)) {
            return found.id;
        }

        assert!(start.elapsed() < DELIVERY, "`{subject}` not in {mailbox}");
        thread::sleep(Duration::from_secs(2));
    }
}

/// Sets the vacation response, reads it back, then restores the first.
fn respond(app: &mut App, backends: &mut Backends) {
    let first = app.vacation_get(backends, &Default::default());
    let first = first.unwrap_or_else(|err| panic!("VACATION GET: {err}"));

    let patch = PimVacationPatch {
        enabled: Some(true),
        subject: Some(Some("io-jmap pim".into())),
        text: Some(Some("Away".into())),
        ..Default::default()
    };
    let set = app.vacation_set(backends, &PimVacationSetParams { patch: &patch });
    set.unwrap_or_else(|err| panic!("VACATION SET: {err}"));

    let read = app.vacation_get(backends, &Default::default()).unwrap();
    assert!(read.enabled);
    assert_eq!(Some("io-jmap pim"), read.subject.as_deref());
    assert_eq!(Some("Away"), read.text.as_deref());

    let patch = restore(&first);
    let set = app.vacation_set(backends, &PimVacationSetParams { patch: &patch });
    set.unwrap_or_else(|err| panic!("VACATION RESTORE: {err}"));

    let read = app.vacation_get(backends, &Default::default()).unwrap();
    assert_eq!(first.enabled, read.enabled);
    assert_eq!(first.subject, read.subject);
    assert_eq!(first.text, read.text);
}

/// The patch giving back `vacation`.
fn restore(vacation: &PimVacation) -> PimVacationPatch {
    let date = |date: &Option<String>| {
        let date = date.as_deref()?;
        let date = DateTime::parse_from_rfc3339(date).expect("an RFC 3339 date");
        Some(date.with_timezone(&Utc))
    };

    PimVacationPatch {
        enabled: Some(vacation.enabled),
        start: Some(date(&vacation.start)),
        end: Some(date(&vacation.end)),
        subject: Some(vacation.subject.clone()),
        text: Some(vacation.text.clone()),
        html: Some(vacation.html.clone()),
    }
}

/// Whether `flags` carry every keyword of `wanted`, whatever the backend's
/// spelling.
fn has(flags: &[PimFlag], wanted: &[PimFlag]) -> bool {
    let keywords = Vec::from_iter(flags.iter().filter_map(|flag| flag.iana));
    wanted
        .iter()
        .all(|w| w.iana.is_some_and(|w| keywords.contains(&w)))
}

/// Deletes the scratch mailboxes an earlier run left, older than [`STALE`]
/// so that a run in flight keeps its own.
fn stale(app: &mut App, backends: &mut Backends, ts: u128) {
    let params = PimMailboxListParams {
        counts: false,
        aliases: &[],
    };
    let listed = app.mailbox_list(backends, &params);
    let listed = listed.unwrap_or_else(|err| panic!("MAILBOX LIST: {err}"));

    for mailbox in listed.mailboxes {
        let Some(rest) = mailbox.name.strip_prefix("io-jmap-pim-") else {
            continue;
        };
        let stamp = rest.split('-').next().and_then(|s| s.parse::<u128>().ok());
        if stamp.is_some_and(|stamp| stamp + STALE < ts) {
            let params = PimMailboxDeleteParams {
                mailbox: &mailbox.id,
            };
            let deleted = app.mailbox_delete(backends, &params);
            deleted.unwrap_or_else(|err| panic!("MAILBOX DELETE {}: {err}", mailbox.name));
        }
    }
}
