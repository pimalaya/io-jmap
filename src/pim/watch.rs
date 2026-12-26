//! # Watch
//!
//! io-pim's watch over JMAP ([`PimWatch`]), of any number of collections
//! on one session: a mailbox read through `Email/changes` (RFC 8621), an
//! address book through `ContactCard/changes` (RFC 9610), a calendar
//! through `CalendarEvent/changes` (JMAP for Calendars), each id they name
//! read through the matching `/get` and kept while the collection holds
//! it.
//!
//! The watch holds one Event Source (RFC 8620 section 7.3) for all of them
//! until it pushes a state the cursor does not hold, or sleeps `poll`
//! between two reads. A state the server no longer reads changes from
//! (`cannotCalculateChanges`) lists its collection again and emits what
//! differs, JMAP ids outliving the state.

use core::{error::Error, time::Duration};

use alloc::{
    collections::{BTreeMap, BTreeSet},
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};

use io_free::{
    io::Io,
    vocab::{Emits, Yields},
};
use io_http::coroutine::HttpSendError;
use io_net::{NetError, NetIo};
use io_pim::{
    capability::PimDomain,
    error::{PimError, PimErrorCode},
    mail::{flag::PimFlag, mailbox::pim_mailbox_resolve},
    watch::{
        PIM_WATCH_FLOOR, PimChange, PimChanges, PimEvent, PimWatch, PimWatchCollection,
        PimWatchEnd, PimWatchParams, PimWatchSession,
    },
};
use io_time::{TimeAsk, TimeSleep};
use log::{debug, trace};
use serde::{Deserialize, Serialize};

use crate::{
    calendars::{
        calendar::get::jmap_calendar_get,
        calendar_event::{
            changes::jmap_calendar_event_changes,
            get::{JmapCalendarEventGetOptions, jmap_calendar_event_get},
            query::{
                JmapCalendarEventFilter, JmapCalendarEventQueryOptions, jmap_calendar_event_query,
            },
        },
    },
    client::{JmapClientState, error::JmapClientError},
    pim::{HTTP, JmapPimConfig, failed, role},
    rfc8620::{
        changes::JmapChangesOutput,
        error::JmapMethodError,
        event_source::{
            JmapCloseAfter, JmapStateChange,
            subscribe::{
                JmapEventSourceError, JmapEventSourceEvent, JmapEventSourceOptions,
                jmap_event_source_close, jmap_event_source_next, jmap_event_source_open,
            },
        },
        send::JmapSendError,
    },
    rfc8621::{
        email::{
            JmapEmailProperty,
            changes::jmap_email_changes,
            get::{JmapEmailGetOptions, jmap_email_get},
            query::{JmapEmailFilter, JmapEmailQueryOptions, jmap_email_query},
        },
        mailbox::{JmapMailbox, get::jmap_mailbox_get},
    },
    rfc9610::{
        address_book::get::jmap_address_book_get,
        contact_card::{
            changes::jmap_contact_card_changes,
            get::{JmapContactCardGetOptions, jmap_contact_card_get},
            query::{JmapContactCardFilter, JmapContactCardQueryOptions, jmap_contact_card_query},
        },
    },
};

/// The ping asked of the Event Source when the watch names no `idle`.
pub const JMAP_PIM_WATCH_PING: Duration = Duration::from_secs(30);

/// How many items one listing page or one `/get` asks for, at most.
const PAGE: u64 = 500;

/// How many times a collection is listed before one that keeps moving
/// under it fails the watch.
const LISTINGS: usize = 3;

/// What a JMAP watch knows of its collections, the caller's to keep.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct JmapPimWatchState {
    /// Each collection, in the order they are watched.
    pub collections: Vec<JmapPimWatchedState>,
}

/// What a JMAP watch knows of one collection: the state of its type and
/// the items it holds.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct JmapPimWatchedState {
    /// The JMAP type of its items: `Email`, `ContactCard` or
    /// `CalendarEvent`.
    pub kind: String,
    /// The id of the collection.
    pub collection: String,
    /// The state of the type the next `/changes` reads from.
    pub state: String,
    /// The id of each item the collection holds, with the keywords set of
    /// an email, none for a card or an event.
    pub items: BTreeMap<String, BTreeSet<String>>,
}

impl JmapPimWatchedState {
    /// Reconciles one item read after a change, `mail` telling an email,
    /// whose keywords moved, from a card or an event, which was edited.
    ///
    /// An item leaving the collection is removed, as a message moved out
    /// of a mailbox is: the watch follows the collection, not the account.
    fn reconcile(&mut self, mail: bool, member: Member) -> Vec<PimChange> {
        let Member {
            id,
            inside,
            keywords,
        } = member;

        if !inside {
            let removed = self.items.remove(&id).map(|_| PimChange::Removed(id));
            return removed.into_iter().collect();
        }

        let before = match self.items.insert(id.clone(), keywords.clone()) {
            None => return vec![PimChange::Added(id)],
            Some(_) if !mail => return vec![PimChange::Edited(id)],
            Some(before) => before,
        };

        flags(id, &before, &keywords)
    }

    /// Takes `listed` as the items, the changes from the ones known: the
    /// keywords moved, then the items gone, then the items new.
    fn rebase(&mut self, listed: BTreeMap<String, BTreeSet<String>>) -> Vec<PimChange> {
        let mut changes = Vec::new();
        let mut added = Vec::new();

        for (id, keywords) in &listed {
            match self.items.get(id) {
                Some(before) => changes.extend(flags(id.clone(), before, keywords)),
                None => added.push(PimChange::Added(id.clone())),
            }
        }

        let gone = self.items.keys().filter(|id| !listed.contains_key(*id));
        changes.extend(gone.map(|id| PimChange::Removed(id.clone())));
        changes.extend(added);
        self.items = listed;
        changes
    }
}

impl<V> PimWatch<V> for JmapPimConfig
where
    V: NetIo + Yields<TimeSleep> + Emits<PimEvent>,
{
    /// What the watch knows of its collections.
    type Cursor = JmapPimWatchState;

    /// Watches `params.collections` on the one session: a mailbox by its
    /// name, case ignored when none is spelled so, else its id or role; an
    /// address book or a calendar by its id or its name, case ignored. The
    /// changes are keyed by JMAP id, an email's flags spelled as its
    /// keywords.
    ///
    /// The wait is one Event Source for every type watched, its ping every
    /// `params.idle` ([`JMAP_PIM_WATCH_PING`] when `None`); with
    /// `params.poll`, a sleep. Once the server ends it or the host's read
    /// deadline passes, what changed is read, then another opens from its
    /// last event id. Without an Event Source on the session and without
    /// `poll`, or with no collection, `unsupported`. A collection the
    /// cursor does not know (a new one, or one recreated under its name) is
    /// read silently.
    ///
    /// Once the session served a reading, a later reading failing on it
    /// asks for another session, and so does an Event Source refused or
    /// lost at a reopening. Any other failure fails the watch, coded
    /// `disconnected` when the network caused it, `secret` when the
    /// credential was refused. The cursor is kept whatever the failure,
    /// JMAP ids and states outliving the session.
    async fn watch(
        &self,
        io: Io<V>,
        session: &mut JmapClientState,
        params: &PimWatchParams<'_>,
        cursor: &mut Option<JmapPimWatchState>,
    ) -> Result<PimWatchEnd, PimError> {
        match (Watch { session }).follow(io, params, cursor).await {
            Ok(()) | Err(Ended::Interrupted) => Ok(PimWatchEnd::Interrupted),
            Err(Ended::Stale(err)) => {
                debug!("JMAP watch session stale, ask for another: {err}");
                Ok(PimWatchEnd::Renew)
            }
            Err(Ended::Failed(err)) => Err(err),
        }
    }
}

/// What one item read after a change tells.
struct Member {
    /// Its id.
    id: String,
    /// Whether the watched collection holds it.
    inside: bool,
    /// The keywords set of an email, none for a card or an event.
    keywords: BTreeSet<String>,
}

/// One page of a listing.
struct Page {
    /// The ids the page named, the ones gone by the time they were read
    /// included, which is how far the next page starts.
    held: u64,
    /// How many items the collection holds, when the server counted them.
    total: Option<u64>,
    /// The items read, each with its keywords.
    items: Vec<(String, BTreeSet<String>)>,
}

/// Why a watch ends.
enum Ended {
    /// The host interrupted a read or a sleep.
    Interrupted,
    /// A failure of a session that served the watch before, which another
    /// session may not meet.
    Stale(PimError),
    /// A failure, coded.
    Failed(PimError),
}

impl Ended {
    /// The same end, a failure read as one of a stale session.
    fn stale(self) -> Self {
        match self {
            Self::Failed(err) => Self::Stale(err),
            ended => ended,
        }
    }
}

impl From<PimError> for Ended {
    fn from(err: PimError) -> Self {
        Self::Failed(err)
    }
}

/// One collection followed, resolved.
struct Target<'a> {
    /// The collection, as the params name it.
    collection: PimWatchCollection<'a>,
    /// Its id.
    id: String,
    /// Whether the cursor knew it already, so that what moved since is to
    /// be read first.
    kept: bool,
}

impl Target<'_> {
    /// Whether `known` is what the cursor holds of this collection.
    fn is(&self, known: &JmapPimWatchedState) -> bool {
        known.kind == kind(self.collection.domain) && known.collection == self.id
    }
}

/// The Event Sources a watch held on its session.
#[derive(Default)]
struct Sources {
    /// The id of the last event read, a new source resuming from it.
    last_event_id: Option<String>,
    /// Whether the session held one already.
    held: bool,
    /// The next pause, zero once a source gave something.
    pause: Duration,
}

impl Sources {
    /// The pause after a source the server ended, doubled at each one that
    /// gave nothing, up to the `ping` seconds a silence may last.
    fn next_pause(&mut self, ping: u64) -> Duration {
        let ceiling = Duration::from_secs(ping).max(PIM_WATCH_FLOOR);
        let pause = self.pause.clamp(PIM_WATCH_FLOOR, ceiling);
        self.pause = pause.saturating_mul(2);
        pause
    }
}

/// A watch on the session it is lent.
struct Watch<'s> {
    session: &'s mut JmapClientState,
}

impl Watch<'_> {
    /// Reads the collections or resumes from `cursor`, then waits and
    /// reads what changed, for ever.
    async fn follow<V>(
        &mut self,
        io: Io<V>,
        params: &PimWatchParams<'_>,
        cursor: &mut Option<JmapPimWatchState>,
    ) -> Result<(), Ended>
    where
        V: NetIo + Yields<TimeSleep> + Emits<PimEvent>,
    {
        if params.collections.is_empty() {
            let text = "JMAP watch without a collection";
            return Err(PimError::new(PimErrorCode::Unsupported, text).into());
        }

        let pushed = self.session.session.as_ref();
        let pushed = pushed.is_some_and(|session| !session.event_source_url.is_empty());
        if !pushed && params.poll.is_none() {
            let text = "JMAP session without an Event Source, watch it with a poll interval";
            return Err(PimError::new(PimErrorCode::Unsupported, text).into());
        }

        let targets = self.read(io, params.collections, cursor).await?;
        let known = &mut cursor.get_or_insert_default().collections;
        debug!("watch {} JMAP collections", known.len());
        io.emit(PimEvent::Session(PimWatchSession::Watching)).await;

        for (target, known) in targets.iter().zip(known.iter_mut()) {
            if target.kept {
                self.reader(target.collection).round(io, known).await?;
            }
        }

        if let Some(interval) = params.poll {
            loop {
                if io.sleep(interval).await.is_err() {
                    return Err(Ended::Interrupted);
                }

                self.rounds(io, &targets, known).await?;
            }
        }

        let ping = params.idle.unwrap_or(JMAP_PIM_WATCH_PING).as_secs();
        let mut sources = Sources::default();

        loop {
            self.wait(io, known, ping, &mut sources).await?;
            self.rounds(io, &targets, known).await?;
        }
    }

    /// Resolves `collections`, one named twice taken once, and reads the
    /// ones `cursor` does not know; `cursor` then holds each, in order.
    ///
    /// The cursor is left alone until every collection was read.
    async fn read<'c, V: NetIo>(
        &mut self,
        io: Io<V>,
        collections: &[PimWatchCollection<'c>],
        cursor: &mut Option<JmapPimWatchState>,
    ) -> Result<Vec<Target<'c>>, Ended> {
        let mut targets: Vec<Target<'c>> = Vec::with_capacity(collections.len());
        let mut fresh = Vec::new();

        for collection in collections {
            let mut reader = self.reader(*collection);
            let id = reader.resolve(io).await?;
            let mut target = Target {
                collection: *collection,
                id,
                kept: false,
            };

            let same = |other: &Target<'_>| {
                other.collection.domain == target.collection.domain && other.id == target.id
            };
            if targets.iter().any(same) {
                continue;
            }

            let held = cursor.as_ref().map(|cursor| &cursor.collections);
            target.kept = held.is_some_and(|held| held.iter().any(|known| target.is(known)));
            if !target.kept {
                fresh.push(reader.baseline(io, target.id.clone()).await?);
            }

            targets.push(target);
        }

        let mut known = cursor.take().unwrap_or_default().collections;
        known.extend(fresh);
        let collections = targets.iter().filter_map(|target| {
            let at = known.iter().position(|known| target.is(known))?;
            Some(known.swap_remove(at))
        });
        let collections = Vec::from_iter(collections);
        *cursor = Some(JmapPimWatchState { collections });

        Ok(targets)
    }

    /// Reads what changed in each collection, in order, on a session that
    /// served a reading before.
    async fn rounds<V>(
        &mut self,
        io: Io<V>,
        targets: &[Target<'_>],
        known: &mut [JmapPimWatchedState],
    ) -> Result<(), Ended>
    where
        V: NetIo + Emits<PimEvent>,
    {
        for (target, known) in targets.iter().zip(known) {
            let round = self.reader(target.collection).round(io, known).await;
            round.map_err(Ended::stale)?;
        }

        Ok(())
    }

    /// The reader of `collection` on the session.
    fn reader<'a>(&'a mut self, collection: PimWatchCollection<'a>) -> Reader<'a> {
        Reader {
            collection,
            session: self.session,
        }
    }

    /// Holds one Event Source on the types of `known` until it pushes a
    /// state one of them does not hold, the server ends it or stays silent
    /// past the host's read deadline. The caller then reads what changed
    /// before the next one opens, from the last event id read: a server
    /// may tell nothing of what happened meanwhile. One the server ended
    /// is followed by a pause.
    ///
    /// The source is asked to stay open (`closeafter=no`) and closed on
    /// news: a server may push the states as they stand when it opens, and
    /// a state change naming no state of the types is a keep-alive. One
    /// refused or lost while it reopens is a stale session's.
    async fn wait<V: NetIo + Yields<TimeSleep>>(
        &mut self,
        io: Io<V>,
        known: &[JmapPimWatchedState],
        ping: u64,
        sources: &mut Sources,
    ) -> Result<(), Ended> {
        let kinds = BTreeSet::from_iter(known.iter().map(|known| known.kind.as_str()));
        let kinds = Vec::from_iter(kinds);

        let (session, auth) = self.session.context().map_err(failed)?;
        let opts = JmapEventSourceOptions {
            last_event_id: sources.last_event_id.clone(),
            ..Default::default()
        };
        let close_after = JmapCloseAfter::No;
        let open = jmap_event_source_open(HTTP, &session, &auth, &kinds, ping, close_after, opts);

        let mut source = match self.session.run(io, open).await {
            Ok(source) => source,
            Err(err) if silent(&err) => {
                debug!("JMAP event source silent before its head, reopen it");
                return Ok(());
            }
            Err(err) => {
                return Err(match ended(err) {
                    Ended::Failed(err) if sources.held && refreshed(err.code) => Ended::Stale(err),
                    ended => ended,
                });
            }
        };

        sources.held = true;
        self.session.sources.push(source.lease());

        loop {
            let next = jmap_event_source_next(HTTP, &mut source);

            match self.session.run(io, next).await {
                Ok(Some(JmapEventSourceEvent::Change(frame))) => {
                    trace!("JMAP state change: {:?}", frame.change);
                    sources.pause = Duration::ZERO;

                    if let Some(id) = frame.id.filter(|id| !id.is_empty()) {
                        sources.last_event_id = Some(id);
                    }

                    if moved(&frame.change, known) {
                        let close = jmap_event_source_close(HTTP, source);
                        let _ = self.session.run(io, close).await;
                        return Ok(());
                    }
                }
                Ok(Some(JmapEventSourceEvent::Ping)) => sources.pause = Duration::ZERO,
                Ok(None) => {
                    let pause = sources.next_pause(ping);
                    debug!("JMAP event source ended, reopen it in {pause:?}");
                    let slept = io.sleep(pause).await;
                    return slept.map_err(|_| Ended::Interrupted);
                }
                Err(err) if silent(&err) => {
                    debug!("JMAP event source silent, reopen it");
                    return Ok(());
                }
                Err(err) => return Err(ended(err)),
            }
        }
    }
}

/// The reads of one collection on the session.
struct Reader<'a> {
    collection: PimWatchCollection<'a>,
    session: &'a mut JmapClientState,
}

impl Reader<'_> {
    /// The id of the collection.
    async fn resolve<V: NetIo>(&mut self, io: Io<V>) -> Result<String, Ended> {
        let name = self.collection.name;
        let (session, auth) = self.session.context().map_err(failed)?;

        let (listed, code, what) = match self.collection.domain {
            PimDomain::Mail => {
                let get = jmap_mailbox_get(HTTP, &session, &auth, Default::default());
                let listed = self.session.run(io, get).await.map_err(ended)?.mailboxes;
                let found = mailbox(name, &listed)?;
                self.session.mailboxes = Some(listed);

                let text = format!("Mailbox `{name}` not found");
                let not_found = || PimError::new(PimErrorCode::MailboxNotFound, text);
                return Ok(found.ok_or_else(not_found)?);
            }
            PimDomain::Contact => {
                let get = jmap_address_book_get(HTTP, &session, &auth, Default::default());
                let listed = self.session.run(io, get).await.map_err(ended)?;
                let listed = listed.address_books.into_iter();
                let listed = Vec::from_iter(listed.map(|book| (book.id, book.name)));
                (listed, PimErrorCode::AddressbookNotFound, "Address book")
            }
            PimDomain::Calendar => {
                let get = jmap_calendar_get(HTTP, &session, &auth, Default::default());
                let listed = self.session.run(io, get).await.map_err(ended)?;
                let listed = listed.calendars.into_iter();
                let listed = Vec::from_iter(listed.map(|calendar| (calendar.id, calendar.name)));
                (listed, PimErrorCode::CalendarNotFound, "Calendar")
            }
        };

        let found = listed.into_iter().find_map(|(id, named)| {
            let id = id?;
            let named = named.is_some_and(|named| named.eq_ignore_ascii_case(name));
            (id == name || named).then_some(id)
        });

        let text = format!("{what} `{name}` not found");
        Ok(found.ok_or_else(|| PimError::new(code, text))?)
    }

    /// The collection `id` as it stands: the state read before the items,
    /// so that an item moving meanwhile is told by the first round.
    async fn baseline<V: NetIo>(
        &mut self,
        io: Io<V>,
        id: String,
    ) -> Result<JmapPimWatchedState, Ended> {
        let state = self.state(io).await?;
        let items = self.list(io, &id).await?;

        Ok(JmapPimWatchedState {
            kind: String::from(kind(self.collection.domain)),
            collection: id,
            state,
            items,
        })
    }

    /// The state of the type, read through a `/get` naming no id.
    async fn state<V: NetIo>(&mut self, io: Io<V>) -> Result<String, Ended> {
        let (session, auth) = self.session.context().map_err(failed)?;

        let state = match self.collection.domain {
            PimDomain::Mail => {
                let opts = email_options();
                let get = jmap_email_get(HTTP, &session, &auth, Vec::new(), opts);
                self.session.run(io, get).await.map(|got| got.new_state)
            }
            PimDomain::Contact => {
                let opts = JmapContactCardGetOptions {
                    ids: Some(Vec::new()),
                    properties: Some(vec![String::from("id")]),
                };
                let get = jmap_contact_card_get(HTTP, &session, &auth, opts);
                self.session.run(io, get).await.map(|got| got.new_state)
            }
            PimDomain::Calendar => {
                let opts = JmapCalendarEventGetOptions {
                    ids: Some(Vec::new()),
                    properties: Some(vec![String::from("id")]),
                    ..Default::default()
                };
                let get = jmap_calendar_event_get(HTTP, &session, &auth, opts);
                self.session.run(io, get).await.map(|got| got.new_state)
            }
        };

        state.map_err(ended)
    }

    /// Lists the items of the collection `id` page by page, until a page
    /// comes back empty or the server's total is read.
    ///
    /// An item leaving between two pages shifts the next ones and hides
    /// one, so a listing ending short of the total is read again from the
    /// start, [`LISTINGS`] times at most.
    async fn list<V: NetIo>(
        &mut self,
        io: Io<V>,
        id: &str,
    ) -> Result<BTreeMap<String, BTreeSet<String>>, Ended> {
        let limit = self.limit();

        for listing in 1..=LISTINGS {
            let mut items = BTreeMap::new();
            let mut position = 0;

            let total = loop {
                let page = self.page(io, id, position, limit).await?;

                if page.held == 0 {
                    break page.total;
                }

                position += page.held;
                items.extend(page.items);

                if page.total.is_some_and(|total| position >= total) {
                    break page.total;
                }
            };

            match total {
                Some(total) if items.len() as u64 != total => {
                    debug!(
                        "JMAP listing {listing} read {} of {total} items",
                        items.len()
                    );
                }
                _ => return Ok(items),
            }
        }

        let text = format!("The JMAP collection kept moving while it was listed {LISTINGS} times");
        Err(PimError::new(PimErrorCode::Backend, text).into())
    }

    /// One page of the items of the collection `id`, from `position`.
    async fn page<V: NetIo>(
        &mut self,
        io: Io<V>,
        id: &str,
        position: u64,
        limit: u64,
    ) -> Result<Page, Ended> {
        let (session, auth) = self.session.context().map_err(failed)?;
        let id = Some(id.to_string());

        let page =
            match self.collection.domain {
                PimDomain::Mail => {
                    let filter = JmapEmailFilter {
                        in_mailbox: id,
                        ..Default::default()
                    };
                    let opts = JmapEmailQueryOptions {
                        filter: Some(filter.into()),
                        position: Some(position),
                        limit: Some(limit),
                        properties: Some(vec![JmapEmailProperty::Id, JmapEmailProperty::Keywords]),
                        ..Default::default()
                    };
                    let query = jmap_email_query(HTTP, &session, &auth, opts);
                    self.session.run(io, query).await.map(|listed| Page {
                        held: (listed.emails.len() + listed.not_found.len()) as u64,
                        total: listed.total,
                        items: Vec::from_iter(listed.emails.into_iter().filter_map(|email| {
                            Some((email.id?, keywords(email.keywords.as_ref())))
                        })),
                    })
                }
                PimDomain::Contact => {
                    let filter = JmapContactCardFilter {
                        in_address_book: id,
                        ..Default::default()
                    };
                    let opts = JmapContactCardQueryOptions {
                        filter: Some(filter),
                        position: Some(position),
                        limit: Some(limit),
                        properties: Some(vec![String::from("id")]),
                        ..Default::default()
                    };
                    let query = jmap_contact_card_query(HTTP, &session, &auth, opts);
                    self.session.run(io, query).await.map(|listed| Page {
                        held: (listed.cards.len() + listed.not_found.len()) as u64,
                        total: listed.total,
                        items: Vec::from_iter(
                            listed
                                .cards
                                .into_iter()
                                .filter_map(|card| Some((card.id?, BTreeSet::new()))),
                        ),
                    })
                }
                PimDomain::Calendar => {
                    let filter = JmapCalendarEventFilter {
                        in_calendar: id,
                        ..Default::default()
                    };
                    let opts = JmapCalendarEventQueryOptions {
                        filter: Some(filter),
                        position: Some(position),
                        limit: Some(limit),
                        properties: Some(vec![String::from("id")]),
                        ..Default::default()
                    };
                    let query = jmap_calendar_event_query(HTTP, &session, &auth, opts);
                    self.session.run(io, query).await.map(|listed| Page {
                        held: (listed.events.len() + listed.not_found.len()) as u64,
                        total: listed.total,
                        items: Vec::from_iter(
                            listed
                                .events
                                .into_iter()
                                .filter_map(|event| Some((event.id?, BTreeSet::new()))),
                        ),
                    })
                }
            };

        page.map_err(ended)
    }

    /// How many ids one `/get` or one listing page asks for: the session's
    /// `maxObjectsInGet` (RFC 8620 section 2), [`PAGE`] at most.
    fn limit(&self) -> u64 {
        let session = self.session.session.as_ref();
        let limit = session.and_then(|session| session.core_capability().max_objects_in_get);
        limit.unwrap_or(PAGE).clamp(1, PAGE)
    }

    /// Reads what changed since the state of `known` and emits it, each
    /// answer of the server applied whole, `hasMoreChanges` read on at
    /// once. A state the server no longer reads changes from lists the
    /// collection again ([`Self::rebase`]).
    async fn round<V>(&mut self, io: Io<V>, known: &mut JmapPimWatchedState) -> Result<(), Ended>
    where
        V: NetIo + Emits<PimEvent>,
    {
        loop {
            let changes = match self.changes(io, &known.state).await {
                Ok(changes) => changes,
                Err(err) if cannot_calculate(&err) => {
                    debug!("JMAP changes cannot be calculated, list the collection again");
                    return self.rebase(io, known).await;
                }
                Err(err) => return Err(ended(err)),
            };

            if changes.new_state == known.state {
                return Ok(());
            }

            let more = changes.has_more_changes;
            self.apply(io, known, changes).await?;

            if !more {
                return Ok(());
            }
        }
    }

    /// Asks the `/changes` of the type what moved since `state`.
    async fn changes<V: NetIo>(
        &mut self,
        io: Io<V>,
        state: &str,
    ) -> Result<JmapChangesOutput, JmapClientError> {
        let (session, auth) = self.session.context()?;
        let state = state.to_string();

        match self.collection.domain {
            PimDomain::Mail => {
                let changes = jmap_email_changes(HTTP, &session, &auth, state, Default::default());
                self.session.run(io, changes).await
            }
            PimDomain::Contact => {
                let changes =
                    jmap_contact_card_changes(HTTP, &session, &auth, state, Default::default());
                self.session.run(io, changes).await
            }
            PimDomain::Calendar => {
                let changes =
                    jmap_calendar_event_changes(HTTP, &session, &auth, state, Default::default());
                self.session.run(io, changes).await
            }
        }
    }

    /// Emits one `/changes` answer and moves `known` to its state.
    ///
    /// The ids it names are read first, so that an answer failing part
    /// way leaves `known` where it was.
    async fn apply<V>(
        &mut self,
        io: Io<V>,
        known: &mut JmapPimWatchedState,
        changes: JmapChangesOutput,
    ) -> Result<(), Ended>
    where
        V: NetIo + Emits<PimEvent>,
    {
        trace!("JMAP changes: {changes:?}");

        let touched = changes.created.iter().chain(&changes.updated).cloned();
        let fetched = self
            .fetch(io, &known.collection, Vec::from_iter(touched))
            .await?;
        let mail = self.collection.domain == PimDomain::Mail;
        let mut batch = Vec::new();

        for id in changes.destroyed {
            if known.items.remove(&id).is_some() {
                batch.push(PimChange::Removed(id));
            }
        }

        for member in fetched {
            batch.extend(known.reconcile(mail, member));
        }

        if !batch.is_empty() {
            io.emit(self.changed(batch)).await;
        }

        known.state = changes.new_state;
        Ok(())
    }

    /// Lists the collection again and emits what differs from `known`,
    /// which it replaces: what the server can no longer tell through
    /// `/changes` (RFC 8620 section 5.2).
    ///
    /// A listing names ids and, for mail, keywords, so an edit of a card
    /// or an event the gap hides is not told.
    async fn rebase<V>(&mut self, io: Io<V>, known: &mut JmapPimWatchedState) -> Result<(), Ended>
    where
        V: NetIo + Emits<PimEvent>,
    {
        let state = self.state(io).await?;
        let listed = self.list(io, &known.collection).await?;
        let changes = known.rebase(listed);

        if !changes.is_empty() {
            io.emit(self.changed(changes)).await;
        }

        known.state = state;
        Ok(())
    }

    /// The event of `changes` in the collection.
    fn changed(&self, changes: Vec<PimChange>) -> PimEvent {
        PimEvent::Changes(PimChanges {
            domain: self.collection.domain,
            collection: self.collection.name.to_string(),
            changes,
        })
    }

    /// Reads `ids` through the `/get` of the type, in as many calls as
    /// [`Self::limit`] asks: whether `collection` holds each, and the
    /// keywords of an email.
    async fn fetch<V: NetIo>(
        &mut self,
        io: Io<V>,
        collection: &str,
        ids: Vec<String>,
    ) -> Result<Vec<Member>, Ended> {
        let limit = self.limit() as usize;
        let mut members = Vec::with_capacity(ids.len());

        for chunk in ids.chunks(limit) {
            let chunk = chunk.to_vec();
            members.extend(self.fetch_chunk(io, collection, chunk).await?);
        }

        Ok(members)
    }

    /// Reads `ids` through one call of the `/get` of the type.
    async fn fetch_chunk<V: NetIo>(
        &mut self,
        io: Io<V>,
        collection: &str,
        ids: Vec<String>,
    ) -> Result<Vec<Member>, Ended> {
        let (session, auth) = self.session.context().map_err(failed)?;
        let inside = |collections: &BTreeMap<String, bool>| {
            collections.get(collection).copied().unwrap_or(false)
        };

        let members = match self.collection.domain {
            PimDomain::Mail => {
                let get = jmap_email_get(HTTP, &session, &auth, ids, email_options());
                self.session.run(io, get).await.map(|got| {
                    Vec::from_iter(got.emails.into_iter().filter_map(|email| {
                        Some(Member {
                            inside: email.mailbox_ids.as_ref().is_some_and(inside),
                            keywords: keywords(email.keywords.as_ref()),
                            id: email.id?,
                        })
                    }))
                })
            }
            PimDomain::Contact => {
                let opts = JmapContactCardGetOptions {
                    ids: Some(ids),
                    properties: Some(vec![String::from("id"), String::from("addressBookIds")]),
                };
                let get = jmap_contact_card_get(HTTP, &session, &auth, opts);
                self.session.run(io, get).await.map(|got| {
                    Vec::from_iter(got.cards.into_iter().filter_map(|card| {
                        Some(Member {
                            inside: inside(&card.address_book_ids),
                            keywords: BTreeSet::new(),
                            id: card.id?,
                        })
                    }))
                })
            }
            PimDomain::Calendar => {
                let opts = JmapCalendarEventGetOptions {
                    ids: Some(ids),
                    properties: Some(vec![String::from("id"), String::from("calendarIds")]),
                    ..Default::default()
                };
                let get = jmap_calendar_event_get(HTTP, &session, &auth, opts);
                self.session.run(io, get).await.map(|got| {
                    Vec::from_iter(got.events.into_iter().filter_map(|event| {
                        Some(Member {
                            inside: inside(&event.calendar_ids),
                            keywords: BTreeSet::new(),
                            id: event.id?,
                        })
                    }))
                })
            }
        };

        members.map_err(ended)
    }
}

/// The `Email/get` properties a watch reads.
fn email_options() -> JmapEmailGetOptions {
    let properties = vec![
        JmapEmailProperty::Id,
        JmapEmailProperty::MailboxIds,
        JmapEmailProperty::Keywords,
    ];

    JmapEmailGetOptions {
        properties: Some(properties),
        ..Default::default()
    }
}

/// The keywords set, as the server spells them.
fn keywords(keywords: Option<&BTreeMap<String, bool>>) -> BTreeSet<String> {
    let set = keywords.into_iter().flatten().filter(|(_, set)| **set);
    BTreeSet::from_iter(set.map(|(keyword, _)| keyword.clone()))
}

/// The flags set then cleared on the item `id`, each as its keyword.
fn flags(id: String, before: &BTreeSet<String>, after: &BTreeSet<String>) -> Vec<PimChange> {
    let flagged =
        |keywords: Vec<&String>| Vec::from_iter(keywords.into_iter().map(PimFlag::from_raw));
    let added = flagged(Vec::from_iter(after.difference(before)));
    let removed = flagged(Vec::from_iter(before.difference(after)));
    let mut changes = Vec::new();

    if !added.is_empty() {
        let id = id.clone();
        changes.push(PimChange::FlagsAdded { id, flags: added });
    }

    if !removed.is_empty() {
        changes.push(PimChange::FlagsRemoved { id, flags: removed });
    }

    changes
}

/// The JMAP type of the items of a collection of `domain`.
fn kind(domain: PimDomain) -> &'static str {
    match domain {
        PimDomain::Mail => "Email",
        PimDomain::Contact => "ContactCard",
        PimDomain::Calendar => "CalendarEvent",
    }
}

/// The id of the mailbox `name` names among `listed`: by name, by name
/// ignoring case, then as every capability reads it, by id or role.
///
/// The name comes first because a server may give a mailbox a one-letter
/// id, which is a name too.
fn mailbox(name: &str, listed: &[JmapMailbox]) -> Result<Option<String>, PimError> {
    let named = |same: fn(&str, &str) -> bool| {
        let found = listed
            .iter()
            .filter(|mailbox| mailbox.id.is_some())
            .find(|mailbox| mailbox.name.as_deref().is_some_and(|it| same(it, name)));
        found.and_then(|mailbox| mailbox.id.clone())
    };

    if let Some(id) = named(|it, name| it == name).or_else(|| named(str::eq_ignore_ascii_case)) {
        return Ok(Some(id));
    }

    let rows = listed.iter();
    let rows = rows.filter_map(|m| Some((m.id.as_deref()?, m.name.as_deref(), role(m))));
    pim_mailbox_resolve(name, rows)
}

/// Whether a state change names, for the type of one of `known`, a state
/// it does not hold.
fn moved(change: &JmapStateChange, known: &[JmapPimWatchedState]) -> bool {
    change.changed.values().any(|states| {
        known.iter().any(|known| {
            let pushed = states.get(&known.kind);
            pushed.is_some_and(|pushed| *pushed != known.state)
        })
    })
}

/// Whether another session, its connection new and its credential resolved
/// again, may not meet a failure coded `code`.
fn refreshed(code: PimErrorCode) -> bool {
    matches!(code, PimErrorCode::Secret | PimErrorCode::Disconnected)
}

/// The network failure of `err`'s chain, if any.
fn net_error(err: &JmapClientError) -> Option<&NetError> {
    let mut source: Option<&(dyn Error + 'static)> = Some(err);

    while let Some(err) = source {
        if let Some(net) = err.downcast_ref() {
            return Some(net);
        }

        source = err.source();
    }

    None
}

/// Whether a read of the Event Source timed out on the host's deadline,
/// the server silent rather than unreachable.
fn silent(err: &JmapClientError) -> bool {
    let connect = matches!(err.http_send_error(), Some(HttpSendError::Connect(_)));
    !connect && matches!(net_error(err), Some(NetError::TimedOut))
}

/// Whether the server can no longer tell what changed since the state
/// asked, which asks for a listing rather than a retry.
fn cannot_calculate(err: &JmapClientError) -> bool {
    let mut source: Option<&(dyn Error + 'static)> = Some(err);

    while let Some(err) = source {
        if let Some(JmapMethodError::CannotCalculateChanges { .. }) = err.downcast_ref() {
            return true;
        }

        source = err.source();
    }

    false
}

/// Whether the server refused the session's credential to a method call
/// (HTTP 401), which may have expired since the session opened.
fn unauthorized(err: &JmapClientError) -> bool {
    let mut source: Option<&(dyn Error + 'static)> = Some(err);

    while let Some(err) = source {
        if let Some(JmapSendError::HttpStatus(401) | JmapSendError::Request { status: 401, .. }) =
            err.downcast_ref()
        {
            return true;
        }

        source = err.source();
    }

    false
}

/// How a request failing on `err` ends the watch: interrupted by the
/// host, lost to the network (`disconnected`), its credential refused once
/// the session opened (`secret`), else as every capability codes it.
fn ended(err: JmapClientError) -> Ended {
    if let Some(NetError::Interrupted) = net_error(&err) {
        return Ended::Interrupted;
    }

    if err.http_send_error().is_some() {
        return Ended::Failed(PimError::caused(PimErrorCode::Disconnected, &err));
    }

    if let JmapClientError::EventSource(JmapEventSourceError::HttpStatus(status)) = &err {
        let code = match status {
            401 => PimErrorCode::Secret,
            403 => PimErrorCode::PermissionDenied,
            429 => PimErrorCode::RateLimited,
            507 => PimErrorCode::QuotaExceeded,
            _ => PimErrorCode::Backend,
        };
        return Ended::Failed(PimError::caused(code, &err));
    }

    if unauthorized(&err) {
        return Ended::Failed(PimError::caused(PimErrorCode::Secret, &err));
    }

    Ended::Failed(failed(err))
}

#[cfg(test)]
mod tests {
    use core::pin::pin;

    use alloc::{
        collections::{BTreeMap, BTreeSet, VecDeque},
        format,
        string::{String, ToString},
        sync::Arc,
        vec,
        vec::Vec,
    };

    use io_free::{
        buffer::{Handle, ReadBuffer},
        io::Io,
        pump::{Pump, PumpState},
        vocab,
    };
    use io_net::{NetAnswer, NetError, NetOutput, NetRead, NetYield};
    use io_pim::{
        capability::PimDomain,
        error::PimError,
        watch::{PimChange, PimEvent, PimWatch, PimWatchCollection, PimWatchEnd, PimWatchParams},
    };
    use io_time::{TimeInterrupted, TimeSleep};
    use serde_json::{Value, json};

    use crate::{
        client::JmapClientState,
        pim::{
            JmapPimConfig,
            hand::{account, http, ok},
            watch::*,
        },
    };

    vocab! {
        Watching, WatchingYield, WatchingOutput {
            Net(group io_net::net_group),
            Sleep(TimeSleep),
        }
        events: PimEvent
    }

    /// What a watch run by hand gave: its output, what it wrote, and the
    /// events it emitted, each named.
    struct Watched {
        output: Result<PimWatchEnd, PimError>,
        written: String,
        events: Vec<String>,
    }

    const CONTACTS: &str = "urn:ietf:params:jmap:contacts";

    const GATE: PimWatchCollection<'static> = PimWatchCollection {
        domain: PimDomain::Mail,
        name: "Gate",
    };

    const HOME: PimWatchCollection<'static> = PimWatchCollection {
        domain: PimDomain::Contact,
        name: "Home",
    };

    /// Watches [`GATE`] alone, as [`watch_all`] does.
    fn watch(
        config: &JmapPimConfig,
        state: &mut JmapClientState,
        poll: bool,
        reads: &[Vec<u8>],
        cursor: &mut Option<JmapPimWatchState>,
    ) -> Watched {
        watch_all(config, state, &[GATE], poll, reads, cursor)
    }

    /// Watches `collections` on `state` over [`Watching`], polling when `poll`,
    /// each read answered with the next of `reads` and each sleep let
    /// through while reads are left; past them, a read or a sleep is
    /// interrupted.
    fn watch_all(
        config: &JmapPimConfig,
        state: &mut JmapClientState,
        collections: &[PimWatchCollection<'_>],
        poll: bool,
        reads: &[Vec<u8>],
        cursor: &mut Option<JmapPimWatchState>,
    ) -> Watched {
        let params = PimWatchParams {
            collections,
            poll: poll.then_some(core::time::Duration::from_secs(1)),
            idle: None,
        };
        let io = Io::<Watching>::new();
        let watch = pin!(PimWatch::watch(config, io, state, &params, cursor));
        let mut buffer = ReadBuffer::new(1024, 64 * 1024);
        let mut pump = Pump::<Watching, _, _>::new(watch, &mut buffer);
        let mut reads = VecDeque::from_iter(reads.iter());
        let (mut written, mut events) = (Vec::new(), Vec::new());

        let output = loop {
            let (request, mut answer) = match pump.resume_with(|event| events.push(named(event))) {
                PumpState::Yielded { request, answer } => (request, answer),
                PumpState::Complete(output) => break output,
            };

            match request {
                WatchingYield::Sleep(_) if reads.is_empty() => {
                    answer.reply(WatchingOutput::Sleep(Err(TimeInterrupted)));
                }
                WatchingYield::Sleep(_) => {
                    written.extend_from_slice(b"<sleep>\r\n");
                    answer.reply(WatchingOutput::Sleep(Ok(())));
                }
                WatchingYield::Net(NetYield::Connect(_)) => {
                    answer.reply(WatchingOutput::Net(NetOutput::Connect(Ok(Handle(0)))));
                }
                WatchingYield::Net(NetYield::Write(params)) => {
                    written.extend_from_slice(&params.bytes);
                    answer.reply(WatchingOutput::Net(NetOutput::Write(Ok(()))));
                }
                WatchingYield::Net(NetYield::Read(params)) => match reads.pop_front() {
                    Some(chunk) => {
                        let spare = answer.spare(params.handle).expect("read buffer full");
                        spare[..chunk.len()].copy_from_slice(chunk);
                        answer.filled(params.handle, chunk.len());
                    }
                    None => answer.fail::<NetRead>(NetError::Interrupted),
                },
                WatchingYield::Net(NetYield::Close(_)) => {
                    written.extend_from_slice(b"<close>\r\n");
                    answer.reply(WatchingOutput::Net(NetOutput::Close(Ok(()))));
                }
                _ => panic!("a watch asks no other request"),
            }
        };

        let written = String::from_utf8(written).unwrap();
        Watched {
            output,
            written,
            events,
        }
    }

    /// An event in short, the changes of any collection but [`GATE`] told
    /// with its domain and name.
    fn named(event: PimEvent) -> String {
        match event {
            PimEvent::Session(session) => format!("{session:?}"),
            PimEvent::Changes(batch) => {
                let prefix = match (batch.domain, batch.collection.as_str()) {
                    (PimDomain::Mail, "Gate") => String::new(),
                    (domain, name) => format!("{domain:?} {name}: "),
                };
                let changes = batch.changes.iter().map(|change| match change {
                    PimChange::Added(id) => format!("+{id}"),
                    PimChange::Removed(id) => format!("-{id}"),
                    PimChange::Edited(id) => format!("~{id}"),
                    PimChange::FlagsAdded { id, flags } => {
                        let flags = flags.iter().map(|flag| flag.raw.as_str());
                        format!("{id}+{}", Vec::from_iter(flags).join(","))
                    }
                    PimChange::FlagsRemoved { id, flags } => {
                        let flags = flags.iter().map(|flag| flag.raw.as_str());
                        format!("{id}-{}", Vec::from_iter(flags).join(","))
                    }
                });
                format!("{prefix}{}", Vec::from_iter(changes).join(" "))
            }
        }
    }

    /// The mailboxes of the account: `Gate`, of id `box`.
    fn mailboxes() -> Vec<u8> {
        let list = json!([{ "id": "box", "name": "Gate" }]);
        let args = json!({ "accountId": "A", "state": "m", "list": list, "notFound": [] });
        ok(&[("Mailbox/get", args)])
    }

    /// An `Email/get` answering `list` at `state`.
    fn emails(state: &str, list: Value) -> Vec<u8> {
        let args = json!({ "accountId": "A", "state": state, "list": list, "notFound": [] });
        ok(&[("Email/get", args)])
    }

    /// An `Email/query` of the mailbox answering `list`.
    fn listed(list: Value) -> Vec<u8> {
        let ids = Vec::from_iter(
            list.as_array()
                .unwrap()
                .iter()
                .map(|email| email["id"].clone()),
        );
        let total = ids.len();
        let query = json!({
            "accountId": "A",
            "queryState": "q",
            "position": 0,
            "ids": ids,
            "total": total,
        });
        let get = json!({ "accountId": "A", "state": "s", "list": list, "notFound": [] });
        ok(&[("Email/query", query), ("Email/get", get)])
    }

    /// An `Email/changes` from `old` to `new`.
    fn changed(old: &str, new: &str, created: &[&str], updated: &[&str]) -> Vec<u8> {
        let args = json!({
            "accountId": "A",
            "oldState": old,
            "newState": new,
            "hasMoreChanges": false,
            "created": created,
            "updated": updated,
            "destroyed": [],
        });
        ok(&[("Email/changes", args)])
    }

    /// The head of an Event Source.
    fn stream() -> Vec<u8> {
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec()
    }

    /// An event of an Event Source, `kind` at `state`.
    fn pushed(id: &str, kind: &str, state: &str) -> Vec<u8> {
        let data = json!({ "@type": "StateChange", "changed": { "A": { kind: state } } });
        let frame = format!("id: {id}\nevent: state\ndata: {data}\n\n");
        format!("{:x}\r\n{frame}\r\n", frame.len()).into_bytes()
    }

    /// The address books of the account: `Home`, of id `home`.
    fn books() -> Vec<u8> {
        let list = json!([{ "id": "home", "name": "Home" }]);
        let args = json!({ "accountId": "A", "state": "b", "list": list, "notFound": [] });
        ok(&[("AddressBook/get", args)])
    }

    /// A `ContactCard/get` answering the cards `ids` of `home` at `state`.
    fn cards(state: &str, ids: &[&str]) -> Vec<u8> {
        let list = ids
            .iter()
            .map(|id| json!({ "id": id, "addressBookIds": { "home": true } }));
        let list = Vec::from_iter(list);
        let args = json!({ "accountId": "A", "state": state, "list": list, "notFound": [] });
        ok(&[("ContactCard/get", args)])
    }

    /// A `ContactCard/query` finding no card.
    fn no_cards() -> Vec<u8> {
        let query = json!({
            "accountId": "A",
            "queryState": "q",
            "position": 0,
            "ids": [],
            "total": 0,
        });
        let get = json!({ "accountId": "A", "state": "c", "list": [], "notFound": [] });
        ok(&[("ContactCard/query", query), ("ContactCard/get", get)])
    }

    /// A `/changes` of `kind` from `old` to `new`, `created` new.
    fn moved_on(kind: &str, old: &str, new: &str, created: &[&str]) -> Vec<u8> {
        let args = json!({
            "accountId": "A",
            "oldState": old,
            "newState": new,
            "hasMoreChanges": false,
            "created": created,
            "updated": [],
            "destroyed": [],
        });
        ok(&[(&format!("{kind}/changes"), args)])
    }

    /// An email of the mailbox `box` with `keywords` set.
    fn email(id: &str, keywords: &[&str]) -> Value {
        let keywords = BTreeMap::from_iter(keywords.iter().map(|keyword| (*keyword, true)));
        json!({ "id": id, "mailboxIds": { "box": true }, "keywords": keywords })
    }

    /// What a watch of [`GATE`] alone knows.
    fn known(state: &str, items: &[(&str, &[&str])]) -> JmapPimWatchState {
        JmapPimWatchState {
            collections: vec![entry("Email", "box", state, items)],
        }
    }

    fn entry(
        kind: &str,
        collection: &str,
        state: &str,
        items: &[(&str, &[&str])],
    ) -> JmapPimWatchedState {
        let items = items.iter().map(|(id, keywords)| {
            let keywords = BTreeSet::from_iter(keywords.iter().map(ToString::to_string));
            (id.to_string(), keywords)
        });

        JmapPimWatchedState {
            kind: kind.to_string(),
            collection: collection.to_string(),
            state: state.to_string(),
            items: BTreeMap::from_iter(items),
        }
    }

    /// Given no cursor, a polling watch reads the mailbox and emits no
    /// change; a later read emits the arrival and the keyword set, keyed
    /// by JMAP id, and moves the cursor; an interrupted sleep ends it.
    #[test]
    fn a_watch_reads_the_mailbox_then_emits_what_changed() {
        let (config, mut state) = account(&[]);
        let mut cursor = None;
        let reads = [
            mailboxes(),
            emails("s1", json!([])),
            listed(json!([email("m1", &[])])),
            changed("s1", "s2", &["m2"], &["m1"]),
            emails("s2", json!([email("m2", &[]), email("m1", &["$seen"])])),
        ];
        let watched = watch(&config, &mut state, true, &reads, &mut cursor);

        assert!(watched.output.is_ok(), "{:?}", watched.output);
        assert_eq!(["Watching", "+m2 m1+$seen"], watched.events[..]);
        assert_eq!(
            Some(known("s2", &[("m1", &["$seen"]), ("m2", &[])])),
            cursor
        );
    }

    /// A state the server no longer reads changes from lists the mailbox
    /// again and emits the difference: the keywords moved, the emails
    /// gone, then the emails new.
    #[test]
    fn an_expired_state_lists_again_and_emits_the_difference() {
        let (config, mut state) = account(&[]);
        let mut cursor = Some(known("s0", &[("m1", &[]), ("m2", &["$seen"])]));
        let expired = ok(&[("error", json!({ "type": "cannotCalculateChanges" }))]);
        let reads = [
            mailboxes(),
            expired,
            emails("s5", json!([])),
            listed(json!([email("m2", &[]), email("m3", &[])])),
        ];
        let watched = watch(&config, &mut state, true, &reads, &mut cursor);

        assert!(watched.output.is_ok(), "{:?}", watched.output);
        assert_eq!(["Watching", "m2-$seen -m1 +m3"], watched.events[..]);
        assert_eq!(Some(known("s5", &[("m2", &[]), ("m3", &[])])), cursor);
    }

    /// A cursor of another mailbox id, the mailbox recreated under its
    /// name, is replaced by a new reading, no change emitted.
    #[test]
    fn a_recreated_mailbox_is_read_again_silently() {
        let (config, mut state) = account(&[]);
        let mut old = known("s0", &[("m1", &[])]);
        old.collections[0].collection = String::from("old");
        let mut cursor = Some(old);
        let reads = [
            mailboxes(),
            emails("s1", json!([])),
            listed(json!([email("m9", &[])])),
        ];
        let watched = watch(&config, &mut state, true, &reads, &mut cursor);

        assert!(watched.output.is_ok(), "{:?}", watched.output);
        assert_eq!(["Watching"], watched.events[..]);
        assert_eq!(Some(known("s1", &[("m9", &[])])), cursor);
    }

    /// The Event Source is held until it pushes an email state the cursor
    /// does not hold, then closed for a read, and opened again from the
    /// last event id.
    #[test]
    fn a_push_watch_reads_on_a_state_it_does_not_hold() {
        let (config, mut state) = account(&[]);
        let mut cursor = None;
        let ping = b"event: ping\ndata: {}\n\n";
        let ping = format!("{:x}\r\n{}\r\n", ping.len(), String::from_utf8_lossy(ping));
        let reads = [
            mailboxes(),
            emails("s1", json!([])),
            listed(json!([])),
            stream(),
            pushed("e1", "Email", "s1"),
            ping.into_bytes(),
            pushed("e2", "Email", "s2"),
            changed("s1", "s2", &["m1"], &[]),
            emails("s2", json!([email("m1", &[])])),
        ];
        let watched = watch(&config, &mut state, false, &reads, &mut cursor);

        assert!(watched.output.is_ok(), "{:?}", watched.output);
        assert_eq!(["Watching", "+m1"], watched.events[..]);
        assert_eq!("s2", cursor.unwrap().collections[0].state);

        let opened = watched.written.matches("GET /events").count();
        assert_eq!(2, opened, "{}", watched.written);
        assert!(watched.written.contains("Last-Event-ID: e2"));
    }

    /// Sources that give nothing are asked less and less often, but as
    /// often as the server is asked to ping.
    #[test]
    fn a_pause_doubles_up_to_the_ping() {
        let mut sources = Sources::default();
        let pauses = Vec::from_iter((0..6).map(|_| sources.next_pause(30).as_secs()));
        assert_eq!([2, 4, 8, 16, 30, 30], pauses[..]);

        sources.pause = Duration::ZERO;
        assert_eq!(2, sources.next_pause(30).as_secs());
        assert_eq!(2, sources.next_pause(0).as_secs());
    }

    /// What moves while no source is open is read before the next one, a
    /// server telling nothing of it, and one the server ended is not asked
    /// again at once.
    #[test]
    fn a_source_the_server_ended_is_followed_by_a_pause_and_a_round() {
        let (config, mut state) = account(&[]);
        let mut cursor = Some(known("s1", &[]));
        let reads = [
            mailboxes(),
            changed("s1", "s1", &[], &[]),
            stream(),
            b"0\r\n\r\n".to_vec(),
            changed("s1", "s2", &["m1"], &[]),
            emails("s2", json!([email("m1", &[])])),
            stream(),
        ];
        let watched = watch(&config, &mut state, false, &reads, &mut cursor);

        assert!(watched.output.is_ok(), "{:?}", watched.output);
        assert_eq!(["Watching", "+m1"], watched.events[..]);

        let opened = Vec::from_iter(watched.written.split("GET /events"));
        assert_eq!(3, opened.len(), "{}", watched.written);
        assert!(opened[1].contains("<sleep>"), "{}", watched.written);
        assert!(opened[1].contains("Email/changes"), "{}", watched.written);
    }

    /// A round asks `Email/changes` again for as long as the server has
    /// more, each answer emitted on its own.
    #[test]
    fn a_round_reads_every_answer_the_server_splits() {
        let (config, mut state) = account(&[]);
        let mut cursor = Some(known("s1", &[]));
        let mut first = changed("s1", "s2", &["m1", "m2"], &[]);
        let more = String::from_utf8(first.clone()).unwrap();
        let more = more.replace("\"hasMoreChanges\":false", "\"hasMoreChanges\":true ");
        first = more.into_bytes();
        let reads = [
            mailboxes(),
            first,
            emails("s2", json!([email("m1", &[]), email("m2", &[])])),
            changed("s2", "s3", &["m3"], &[]),
            emails("s3", json!([email("m3", &[])])),
        ];
        let watched = watch(&config, &mut state, true, &reads, &mut cursor);

        assert!(watched.output.is_ok(), "{:?}", watched.output);
        assert_eq!(["Watching", "+m1 +m2", "+m3"], watched.events[..]);
        assert_eq!("s3", cursor.unwrap().collections[0].state);

        let round = watched.written.split("<sleep>").next().unwrap();
        assert_eq!(2, round.matches("Email/changes").count(), "{round}");
    }

    /// The ids a round reads are asked for in calls of the session's
    /// `maxObjectsInGet` at most.
    #[test]
    fn a_round_reads_its_ids_in_calls_the_server_takes() {
        let (config, mut state) = account(&[]);
        let mut session = state.session.as_deref().unwrap().clone();
        let core = json!({ "maxObjectsInGet": 2 });
        session
            .capabilities
            .insert(String::from("urn:ietf:params:jmap:core"), core);
        state.session = Some(Arc::new(session));
        let mut cursor = Some(known("s1", &[]));
        let reads = [
            mailboxes(),
            changed("s1", "s2", &["m1", "m2", "m3"], &[]),
            emails("s2", json!([email("m1", &[]), email("m2", &[])])),
            emails("s2", json!([email("m3", &[])])),
        ];
        let watched = watch(&config, &mut state, true, &reads, &mut cursor);

        assert!(watched.output.is_ok(), "{:?}", watched.output);
        assert_eq!(["Watching", "+m1 +m2 +m3"], watched.events[..]);
        assert!(watched.written.contains(r#""ids":["m1","m2"]"#));
        assert!(watched.written.contains(r#""ids":["m3"]"#));
    }

    /// A listing ending short of the total the server answered is read
    /// again from the start.
    #[test]
    fn a_listing_short_of_its_total_is_read_again() {
        let (config, mut state) = account(&[]);
        let mut cursor = None;
        let short = String::from_utf8(listed(json!([email("m1", &[])]))).unwrap();
        let short = short.replace("\"total\":1", "\"total\":2");
        let past = String::from_utf8(listed(json!([]))).unwrap();
        let past = past.replace("\"total\":0", "\"total\":2");
        let reads = [
            mailboxes(),
            emails("s1", json!([])),
            short.into_bytes(),
            past.into_bytes(),
            listed(json!([email("m1", &[]), email("m2", &[])])),
        ];
        let watched = watch(&config, &mut state, true, &reads, &mut cursor);

        assert!(watched.output.is_ok(), "{:?}", watched.output);
        assert_eq!(["Watching"], watched.events[..]);
        assert_eq!(Some(known("s1", &[("m1", &[]), ("m2", &[])])), cursor);
    }

    /// A connection lost fails the watch `disconnected`.
    #[test]
    fn a_lost_connection_fails_disconnected() {
        let (config, mut state) = account(&[]);
        let watched = watch(&config, &mut state, true, &[Vec::new()], &mut None);

        assert_eq!("disconnected", watched.output.unwrap_err().code.name());
        assert!(watched.events.is_empty());
    }

    /// A refusal fails the watch coded as every capability codes it.
    #[test]
    fn a_refusal_fails_with_its_code() {
        let (config, mut state) = account(&[]);
        let reads = [http("403 Forbidden", "")];
        let watched = watch(&config, &mut state, true, &reads, &mut None);

        let code = watched.output.unwrap_err().code;
        assert_eq!("permission-denied", code.name());
    }

    /// A credential refused before the session served a reading fails the
    /// watch coded `secret`.
    #[test]
    fn a_credential_refused_at_once_fails_secret() {
        let (config, mut state) = account(&[]);
        let reads = [http("401 Unauthorized", "")];
        let watched = watch(&config, &mut state, true, &reads, &mut None);

        assert_eq!("secret", watched.output.unwrap_err().code.name());
    }

    /// Two domains are watched on one session: `Watching` told once, both
    /// types asked of one Event Source, each batch naming its collection.
    #[test]
    fn two_domains_share_one_event_source() {
        let (config, mut state) = account(&[CONTACTS]);
        let mut cursor = None;
        let reads = [
            mailboxes(),
            emails("s1", json!([])),
            listed(json!([])),
            books(),
            cards("c1", &[]),
            no_cards(),
            stream(),
            pushed("e1", "ContactCard", "c2"),
            moved_on("Email", "s1", "s1", &[]),
            moved_on("ContactCard", "c1", "c2", &["card"]),
            cards("c2", &["card"]),
        ];
        let collections = [GATE, HOME];
        let watched = watch_all(
            &config,
            &mut state,
            &collections,
            false,
            &reads,
            &mut cursor,
        );

        assert_eq!(PimWatchEnd::Interrupted, watched.output.unwrap());
        assert_eq!(["Watching", "Contact Home: +card"], watched.events[..]);
        let expected = vec![
            entry("Email", "box", "s1", &[]),
            entry("ContactCard", "home", "c2", &[("card", &[])]),
        ];
        assert_eq!(expected, cursor.unwrap().collections);

        let opened = watched.written.split("GET /events").skip(1);
        let opened = opened.filter_map(|rest| rest.lines().next());
        let opened = Vec::from_iter(opened);
        assert_eq!(2, opened.len(), "one before the push, one after");
        for line in opened {
            let both = line.contains("ContactCard") && line.contains("Email");
            assert!(both, "{line}");
        }
    }

    /// A collection the cursor knows catches up while a new one beside it
    /// is read silently, `Watching` coming before what moved; the same
    /// collection named twice is watched once.
    #[test]
    fn a_kept_collection_catches_up_beside_a_new_one() {
        let (config, mut state) = account(&[CONTACTS]);
        let mut cursor = Some(known("s1", &[]));
        let reads = [
            books(),
            cards("c1", &[]),
            no_cards(),
            mailboxes(),
            mailboxes(),
            changed("s1", "s2", &["m1"], &[]),
            emails("s2", json!([email("m1", &[])])),
        ];
        let named = PimWatchCollection {
            name: "gate",
            ..GATE
        };
        let collections = [HOME, GATE, named];
        let watched = watch_all(&config, &mut state, &collections, true, &reads, &mut cursor);

        assert_eq!(PimWatchEnd::Interrupted, watched.output.unwrap());
        assert_eq!(["Watching", "+m1"], watched.events[..]);
        let expected = vec![
            entry("ContactCard", "home", "c1", &[]),
            entry("Email", "box", "s2", &[("m1", &[])]),
        ];
        assert_eq!(expected, cursor.unwrap().collections);
    }

    /// A round failing once the session served a reading asks for another
    /// session, the cursor kept, whatever the failure.
    #[test]
    fn a_round_failing_after_a_reading_renews_the_session() {
        for status in ["401 Unauthorized", "500 Internal Server Error"] {
            let (config, mut state) = account(&[]);
            let mut cursor = None;
            let reads = [
                mailboxes(),
                emails("s1", json!([])),
                listed(json!([email("m1", &[])])),
                http(status, ""),
            ];
            let watched = watch(&config, &mut state, true, &reads, &mut cursor);

            assert_eq!(PimWatchEnd::Renew, watched.output.unwrap(), "{status}");
            assert_eq!(Some(known("s1", &[("m1", &[])])), cursor);
        }
    }

    /// A round failing on a session that served no reading yet fails the
    /// watch, the cursor kept, so that no session is renewed twice in a
    /// row.
    #[test]
    fn a_catch_up_failing_on_a_fresh_session_fails() {
        let (config, mut state) = account(&[]);
        let mut cursor = Some(known("s1", &[("m1", &[])]));
        let reads = [mailboxes(), http("500 Internal Server Error", "")];
        let watched = watch(&config, &mut state, true, &reads, &mut cursor);

        assert_eq!("backend", watched.output.unwrap_err().code.name());
        assert_eq!(Some(known("s1", &[("m1", &[])])), cursor);
    }

    /// An Event Source refused the credential asks for another session
    /// when the session held one before, and fails the watch otherwise.
    #[test]
    fn an_event_source_refused_renews_only_at_a_reopening() {
        let baseline = || [mailboxes(), emails("s1", json!([])), listed(json!([]))];

        let (config, mut state) = account(&[]);
        let mut reads = Vec::from(baseline());
        reads.push(http("401 Unauthorized", ""));
        let watched = watch(&config, &mut state, false, &reads, &mut None);
        assert_eq!("secret", watched.output.unwrap_err().code.name());

        let (config, mut state) = account(&[]);
        let mut cursor = None;
        let mut reads = Vec::from(baseline());
        reads.push(stream());
        reads.push(b"0\r\n\r\n".to_vec());
        reads.push(changed("s1", "s1", &[], &[]));
        reads.push(http("401 Unauthorized", ""));
        let watched = watch(&config, &mut state, false, &reads, &mut cursor);
        assert_eq!(PimWatchEnd::Renew, watched.output.unwrap());
        assert_eq!(Some(known("s1", &[])), cursor);

        let (config, mut state) = account(&[]);
        let mut reads = Vec::from(baseline());
        reads.push(stream());
        reads.push(b"0\r\n\r\n".to_vec());
        reads.push(changed("s1", "s1", &[], &[]));
        reads.push(http("500 Internal Server Error", ""));
        let watched = watch(&config, &mut state, false, &reads, &mut None);
        assert_eq!("backend", watched.output.unwrap_err().code.name());
    }

    /// A collection failing to resolve leaves the cursor as it was, what
    /// was read before it dropped.
    #[test]
    fn a_failed_reading_leaves_the_cursor_untouched() {
        let (config, mut state) = account(&[CONTACTS]);
        let mut old = known("s0", &[("m0", &[])]);
        old.collections[0].collection = String::from("old");
        let mut cursor = Some(old.clone());
        let reads = [
            mailboxes(),
            emails("s1", json!([])),
            listed(json!([])),
            http("503 Service Unavailable", ""),
        ];
        let collections = [GATE, HOME];
        let watched = watch_all(&config, &mut state, &collections, true, &reads, &mut cursor);

        assert_eq!("backend", watched.output.unwrap_err().code.name());
        assert_eq!(Some(old), cursor);
        assert!(watched.events.is_empty());
    }

    /// An Event Source refused is coded by its HTTP status.
    #[test]
    fn an_event_source_refused_is_coded_by_its_status() {
        let codes = [401, 403, 429, 507, 500].map(|status| {
            let err = JmapEventSourceError::HttpStatus(status);
            match ended(JmapClientError::EventSource(err)) {
                Ended::Failed(err) => err.code.name(),
                _ => "none",
            }
        });
        let expected = [
            "secret",
            "permission-denied",
            "rate-limited",
            "quota-exceeded",
            "backend",
        ];

        assert_eq!(expected, codes);
    }

    /// No collection is nothing to watch.
    #[test]
    fn a_watch_of_nothing_is_unsupported() {
        let (config, mut state) = account(&[]);
        let watched = watch_all(&config, &mut state, &[], true, &[], &mut None);

        assert_eq!("unsupported", watched.output.unwrap_err().code.name());
        assert!(watched.written.is_empty());
    }

    /// A mailbox is found by its exact name, then its name ignoring case,
    /// then its id, then its role: an id may spell another's name.
    #[test]
    fn a_mailbox_is_found_by_name_before_id_and_role() {
        let listed = json!([
            { "id": "b", "name": "work" },
            { "id": "c", "name": "Work" },
            { "id": "d", "name": "B" },
            { "id": "e", "name": "Eingang", "role": "inbox" },
        ]);
        let listed: Vec<JmapMailbox> = serde_json::from_value(listed).unwrap();
        let found = ["Work", "WORK", "b", "c", "INBOX", "none"].map(|name| {
            let id = mailbox(name, &listed).unwrap();
            id.unwrap_or_default()
        });

        assert_eq!(["c", "b", "d", "c", "e", ""], found);
    }

    /// A session without an Event Source is watched only with a poll
    /// interval.
    #[test]
    fn a_watch_without_event_source_nor_poll_is_unsupported() {
        let (config, mut state) = account(&[]);
        let mut session = state.session.as_deref().unwrap().clone();
        session.event_source_url = String::new();
        state.session = Some(Arc::new(session));
        let watched = watch(&config, &mut state, false, &[], &mut None);

        assert_eq!("unsupported", watched.output.unwrap_err().code.name());
        assert!(watched.written.is_empty());
    }

    fn member(id: &str, inside: bool) -> Member {
        Member {
            id: id.to_string(),
            inside,
            keywords: BTreeSet::new(),
        }
    }

    /// A card or an event named again inside the collection is an edit;
    /// leaving it, a removal; outside and unknown, nothing.
    #[test]
    fn a_card_named_again_is_an_edit_and_one_leaving_is_removed() {
        let mut known = entry("ContactCard", "home", "s", &[("c1", &[]), ("c2", &[])]);
        let changes = [member("c1", true), member("c2", false), member("c3", false)];
        let changes = changes.map(|member| known.reconcile(false, member));
        let changes = changes.map(|changes| {
            let changes = changes.iter().map(|change| format!("{change:?}"));
            Vec::from_iter(changes).join(" ")
        });

        assert_eq!(["Edited(\"c1\")", "Removed(\"c2\")", ""], changes);
        assert_eq!(vec!["c1"], Vec::from_iter(known.items.keys()));
    }

    /// The domain names the JMAP type the Event Source and the reads ask.
    #[test]
    fn the_domain_names_the_type_watched() {
        let kinds = [PimDomain::Mail, PimDomain::Contact, PimDomain::Calendar].map(kind);

        assert_eq!(["Email", "ContactCard", "CalendarEvent"], kinds);
    }
}
