//! # Calendars
//!
//! The calendar capabilities of [`JmapPimConfig`]
//! (draft-ietf-jmap-calendars): it lists, creates, updates and deletes the
//! Calendars of the account, and lists, reads, adds, updates and deletes
//! their CalendarEvents as iCalendars, converted through JSCalendar.
//!
//! A series is one CalendarEvent holding its overrides, so one item. A
//! CalendarEvent belongs to the account and may be in several Calendars:
//! every read of one checks its `calendarIds`, so a read, an update or a
//! delete acts only on an event the calendar named holds.
//!
//! JMAP guards no single write with a version: the one a caller gives is
//! compared with the digest of the event read just before the write, a
//! write landing in between not caught. A write refused for the
//! `iCalendar` member alone, where what JSCalendar has no place for is
//! kept, goes again once without it, and says so in a note.
//!
//! No server is asked to send a scheduling message: the `send_updates` of
//! a write is not read. It searches no event: a caller lists them and
//! matches them itself.

use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    vec,
    vec::Vec,
};

use io_free::io::Io;
use io_net::NetIo;
use io_pim::{
    calendar::{
        PimCalendarCreate, PimCalendarDelete, PimCalendarList, PimCalendarUpdate, PimComponentKind,
        PimEventAdd, PimEventAddParams, PimEventDelete, PimEventDeleteParams, PimEventGet,
        PimEventList, PimEventListParams, PimEventScope, PimEventSearch, PimEventUpdate,
        PimEventUpdateParams, PimEventWindow,
    },
    collection::{
        PimCollection, PimCollectionCreateParams, PimCollectionCreated, PimCollectionDeleteParams,
        PimCollectionDeleted, PimCollectionListParams, PimCollectionUpdateParams,
        PimCollectionUpdated, PimCollections, PimItem, PimItemAdded, PimItemDeleteParams,
        PimItemDeleted, PimItemGetParams, PimItemRead, PimItemUpdateParams, PimItemUpdated,
        PimItems, PimNote,
    },
    error::{PimError, PimErrorCode, Result},
};

use crate::{
    calendars::{
        JMAP_CALENDARS_CAPABILITY,
        calendar::{
            JmapCalendar,
            get::{JmapCalendarGetOptions, jmap_calendar_get},
            set::{
                JmapCalendarCreate, JmapCalendarSetArgs, JmapCalendarSetItemError,
                JmapCalendarSetOutput, JmapCalendarUpdate, jmap_calendar_set,
            },
        },
        calendar_event::{
            JmapCalendarEvent,
            get::{JmapCalendarEventGetOptions, jmap_calendar_event_get},
            query::{
                JmapCalendarEventFilter, JmapCalendarEventQueryOptions,
                JmapCalendarEventSortComparator, JmapCalendarEventSortProperty,
                jmap_calendar_event_query,
            },
            set::{
                JmapCalendarEventSetArgs, JmapCalendarEventSetItemError,
                JmapCalendarEventSetOutput, jmap_calendar_event_set,
            },
        },
    },
    client::JmapClientState,
    pim::{
        HTTP, JmapPimConfig, backend,
        collection::{CREATE_ID, may_create, query_window, rejected, version},
        failed, jmap_pim_calendars_check,
        jscalendar::{
            MEMBER, members_strip, names_member_alone, patch_members_strip, to_event, to_patch,
        },
    },
    rfc8620::error::JmapSetItemError,
};

/// The Calendars of the account, those of `ids` when given
/// (`Calendar/get`), in the server's order.
async fn calendars<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    ids: Option<Vec<String>>,
) -> Result<Vec<JmapCalendar>> {
    let (session, auth) = state.context().map_err(failed)?;
    let opts = JmapCalendarGetOptions {
        ids,
        ..Default::default()
    };
    let get = jmap_calendar_get(HTTP, &session, &auth, opts);
    let output = state.run(io, get).await.map_err(failed)?;
    Ok(output.calendars)
}

/// Whether the account holds the Calendar `id`.
async fn calendar_held<V: NetIo>(io: Io<V>, state: &mut JmapClientState, id: &str) -> Result<bool> {
    let ids = Some(vec![id.to_string()]);
    let calendars = calendars(io, state, ids).await?;
    Ok(calendars.iter().any(|held| held.id.as_deref() == Some(id)))
}

/// Creates, updates and destroys Calendars (`Calendar/set`).
async fn calendar_set<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    args: JmapCalendarSetArgs,
) -> Result<JmapCalendarSetOutput> {
    let (session, auth) = state.context().map_err(failed)?;
    let set = jmap_calendar_set(HTTP, &session, &auth, args);
    state.run(io, set).await.map_err(failed)
}

/// The events `filter` keeps, the `take` after the first `skip`, by start
/// then by `UID`, a series being one (`CalendarEvent/query` and its
/// `CalendarEvent/get`).
///
/// A query answered short is followed while its `total` says more match,
/// from the events held: one the query found and the get did not is asked
/// again.
async fn events_query<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    filter: &JmapCalendarEventFilter,
    skip: usize,
    take: Option<usize>,
) -> Result<Vec<JmapCalendarEvent>> {
    let (session, auth) = state.context().map_err(failed)?;
    let mut events = Vec::new();

    loop {
        let (position, limit) = query_window(skip, take, None, events.len());
        if limit == Some(0) {
            return Ok(events);
        }

        let sort = |property| JmapCalendarEventSortComparator {
            property,
            is_ascending: Some(true),
        };
        let opts = JmapCalendarEventQueryOptions {
            filter: Some(filter.clone()),
            sort: Some(vec![
                sort(JmapCalendarEventSortProperty::Start),
                sort(JmapCalendarEventSortProperty::Uid),
            ]),
            position: Some(position),
            limit,
            ..Default::default()
        };
        let query = jmap_calendar_event_query(HTTP, &session, &auth, opts);
        let output = state.run(io, query).await.map_err(failed)?;

        let listed = (output.events.len() + output.not_found.len()) as u64;
        events.extend(output.events);

        if query_done(position, listed, output.total) {
            return Ok(events);
        }
    }
}

/// The CalendarEvent `id`, its `properties` alone when given, not found
/// unless the Calendar `calendar` holds it.
async fn event_held<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    calendar: &str,
    id: &str,
    properties: Option<Vec<String>>,
) -> Result<JmapCalendarEvent> {
    let (session, auth) = state.context().map_err(failed)?;
    let opts = JmapCalendarEventGetOptions {
        ids: Some(vec![id.to_string()]),
        properties,
        ..Default::default()
    };
    let get = jmap_calendar_event_get(HTTP, &session, &auth, opts);
    let output = state.run(io, get).await.map_err(failed)?;

    let event = output.events.into_iter().next();
    let held = event.filter(|event| event.calendar_ids.get(calendar) == Some(&true));
    held.ok_or_else(|| {
        let text = event_missing(calendar, id);
        PimError::new(PimErrorCode::EventNotFound, text)
    })
}

/// Creates, updates and destroys CalendarEvents (`CalendarEvent/set`).
async fn event_set<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    args: JmapCalendarEventSetArgs,
) -> Result<JmapCalendarEventSetOutput> {
    let (session, auth) = state.context().map_err(failed)?;
    let set = jmap_calendar_event_set(HTTP, &session, &auth, args);
    state.run(io, set).await.map_err(failed)
}

/// Refused when the session lent serves no calendars, before any request.
fn calendars_check(state: &JmapClientState) -> Result<()> {
    let (session, _) = state.context().map_err(failed)?;
    jmap_pim_calendars_check(&session)
}

impl<V: NetIo> PimCalendarList<V> for JmapPimConfig {
    /// The Calendars in the server's order, the id standing for a missing
    /// name, the default one as the server states it.
    async fn calendar_list(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        _params: &PimCollectionListParams,
    ) -> Result<PimCollections> {
        calendars_check(state)?;

        let calendars = calendars(io, state, None).await?;
        let collections = calendars.into_iter().map(|calendar| {
            let given = |text: Option<String>| text.filter(|text| !text.is_empty());
            let id = calendar.id.unwrap_or_default();

            PimCollection {
                name: given(calendar.name).unwrap_or_else(|| id.clone()),
                id,
                description: given(calendar.description),
                color: given(calendar.color),
                default: calendar.is_default,
            }
        });

        Ok(PimCollections {
            collections: collections.collect(),
        })
    }
}

impl<V: NetIo> PimCalendarCreate<V> for JmapPimConfig {
    /// Creates a Calendar, the server minting its id; refused before any
    /// request when the account states that it may not create one.
    async fn calendar_create(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimCollectionCreateParams<'_>,
    ) -> Result<PimCollectionCreated> {
        calendars_check(state)?;

        let may = state.session.as_deref().and_then(|session| {
            may_create(session, JMAP_CALENDARS_CAPABILITY, "mayCreateCalendar")
        });

        if may == Some(false) {
            let text = "The JMAP account may not create calendars (`mayCreateCalendar`)";
            return Err(PimError::new(PimErrorCode::PermissionDenied, text));
        }

        let calendar = JmapCalendarCreate {
            name: Some(params.name.to_string()),
            description: params.description.map(ToString::to_string),
            color: params.color.map(ToString::to_string),
            ..Default::default()
        };
        let args = JmapCalendarSetArgs {
            create: Some(BTreeMap::from([(CREATE_ID.to_string(), calendar)])),
            ..Default::default()
        };
        let mut output = calendar_set(io, state, args).await?;

        if let Some(err) = output.not_created.get(CREATE_ID) {
            return Err(calendar_rejected("create", err));
        }

        let created = output.created.remove(CREATE_ID);
        let id = created
            .and_then(|calendar| calendar.id)
            .ok_or_else(|| backend("JMAP Calendar/set answered no id for the calendar created"))?;

        Ok(PimCollectionCreated {
            id,
            ..Default::default()
        })
    }
}

impl<V: NetIo> PimCalendarUpdate<V> for JmapPimConfig {
    /// Patches the fields given, a cleared one as a null, and asks nothing
    /// without any.
    async fn calendar_update(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimCollectionUpdateParams<'_>,
    ) -> Result<PimCollectionUpdated> {
        calendars_check(state)?;

        let PimCollectionUpdateParams {
            id,
            name,
            description,
            color,
        } = *params;

        if name.is_none() && description.is_none() && color.is_none() {
            return Ok(PimCollectionUpdated);
        }

        let patch = JmapCalendarUpdate {
            name: name.map(ToString::to_string),
            description: description.map(|text| text.map(ToString::to_string)),
            color: color.map(|color| color.map(ToString::to_string)),
            ..Default::default()
        };
        let args = JmapCalendarSetArgs {
            update: Some(BTreeMap::from([(id.to_string(), patch)])),
            ..Default::default()
        };
        let output = calendar_set(io, state, args).await?;

        match output.not_updated.get(id) {
            Some(err) => Err(calendar_rejected("update", err)),
            None => Ok(PimCollectionUpdated),
        }
    }
}

impl<V: NetIo> PimCalendarDelete<V> for JmapPimConfig {
    /// Destroys the Calendar, and with it the events no other one holds.
    async fn calendar_delete(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimCollectionDeleteParams<'_>,
    ) -> Result<PimCollectionDeleted> {
        calendars_check(state)?;

        let args = JmapCalendarSetArgs {
            destroy: Some(vec![params.id.to_string()]),
            on_destroy_remove_events: Some(true),
            ..Default::default()
        };
        let output = calendar_set(io, state, args).await?;

        match output.not_destroyed.get(params.id) {
            Some(err) => Err(calendar_rejected("destroy", err)),
            None => Ok(PimCollectionDeleted),
        }
    }
}

impl<V: NetIo> PimEventList<V> for JmapPimConfig {
    /// The page or the window alone, one event more telling whether others
    /// follow a page. The events of a `UID` are every one of the calendar,
    /// and a kind other than an event lists nothing, unasked.
    ///
    /// A query that fails or finds nothing reads the Calendar, so that an
    /// unknown one is not found rather than empty.
    async fn event_list(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimEventListParams<'_>,
    ) -> Result<PimItems> {
        calendars_check(state)?;

        let calendar = params.calendar;
        let (skip, take, window) = match params.scope {
            PimEventScope::Page { skip, take } => (skip, take, PimEventWindow::default()),
            PimEventScope::Window(window) => (0, None, window),
            PimEventScope::Uid(_) => (0, None, PimEventWindow::default()),
        };
        let other = params
            .kind
            .is_some_and(|kind| kind != PimComponentKind::Event);

        if other || take == Some(0) {
            return Ok(PimItems::default());
        }

        let filter = filter(calendar, &window);
        let asked = take.map(|take| take.saturating_add(1));
        let queried = events_query(io, state, &filter, skip, asked).await;
        let found = matches!(&queried, Ok(events) if !events.is_empty());

        if !found && !calendar_held(io, state, calendar).await? {
            let (code, text) = (
                PimErrorCode::CalendarNotFound,
                format!("Calendar `{calendar}` not found"),
            );
            return Err(match queried {
                Ok(_) => PimError::new(code, text),
                Err(err) => err.wrap(code, text),
            });
        }

        Ok(page(calendar, queried?, take))
    }
}

impl<V: NetIo> PimEventGet<V> for JmapPimConfig {
    async fn event_get(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimItemGetParams<'_>,
    ) -> Result<PimItemRead> {
        calendars_check(state)?;

        let PimItemGetParams { collection, id } = *params;
        let event = event_held(io, state, collection, id, None).await;
        let item = event.and_then(|event| convert(collection, &event));
        let item = item.map_err(|err| match err.code {
            PimErrorCode::EventNotFound => err,
            code => {
                let text = format!("Read item `{id}` from calendar `{collection}`");
                err.wrap(code, text)
            }
        })?;

        Ok(PimItemRead {
            item,
            ..Default::default()
        })
    }
}

impl<V: NetIo> PimEventAdd<V> for JmapPimConfig {
    /// Creates the event in the calendar, the server minting its id.
    async fn event_add(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimEventAddParams<'_>,
    ) -> Result<PimItemAdded> {
        calendars_check(state)?;

        let mut event = to_event(params.item.contents)?;
        event.calendar_ids = BTreeMap::from([(params.item.collection.to_string(), true)]);
        let mut notes = Vec::new();

        loop {
            let args = JmapCalendarEventSetArgs {
                create: Some(BTreeMap::from([(CREATE_ID.to_string(), event.clone())])),
                ..Default::default()
            };
            let mut output = match event_set(io, state, args).await {
                Ok(output) => output,
                Err(err) => return Err(err.noted(notes)),
            };

            let Some(err) = output.not_created.get(CREATE_ID) else {
                let created = output.created.remove(CREATE_ID);
                return match created.and_then(|event| event.id) {
                    Some(id) => Ok(PimItemAdded {
                        id,
                        etag: None,
                        notes,
                    }),
                    None => {
                        let text = "JMAP CalendarEvent/set answered no id for the event created";
                        Err(backend(text).noted(notes))
                    }
                };
            };

            if !goes_again(err, &notes) {
                return Err(event_rejected("create", err).noted(notes));
            }

            notes.push(member_refused(members_strip(&mut event.event)));
        }
    }
}

impl<V: NetIo> PimEventUpdate<V> for JmapPimConfig {
    /// Patches the event read just before: the members the iCalendar
    /// changes, an override at a time, and a null for each one it drops.
    /// Nothing is asked for an empty patch.
    async fn event_update(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimEventUpdateParams<'_>,
    ) -> Result<PimItemUpdated> {
        calendars_check(state)?;

        let PimItemUpdateParams { collection, id, .. } = params.item;
        let staged = to_event(params.item.contents)?;
        let base = event_held(io, state, collection, id, None).await?;
        version_check(id, &base, params.item.if_match)?;

        let mut patch = to_patch(&staged, &base);
        let mut notes = Vec::new();

        while !patch.0.is_empty() {
            let args = JmapCalendarEventSetArgs {
                update: Some(BTreeMap::from([(id.to_string(), patch.clone())])),
                ..Default::default()
            };
            let output = match event_set(io, state, args).await {
                Ok(output) => output,
                Err(err) => return Err(err.noted(notes)),
            };

            let Some(err) = output.not_updated.get(id) else {
                break;
            };

            if !goes_again(err, &notes) {
                return Err(event_refused("update", collection, id, err).noted(notes));
            }

            notes.push(member_refused(patch_members_strip(&mut patch)));
        }

        Ok(PimItemUpdated { etag: None, notes })
    }
}

impl<V: NetIo> PimEventDelete<V> for JmapPimConfig {
    /// Destroys the event, a whole series, whatever other calendar holds
    /// it, read first: its `calendarIds` alone, or whole to compare a
    /// version.
    async fn event_delete(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimEventDeleteParams<'_>,
    ) -> Result<PimItemDeleted> {
        calendars_check(state)?;

        let PimItemDeleteParams {
            collection,
            id,
            if_match,
        } = params.item;

        let properties = match if_match {
            Some(_) => None,
            None => Some(vec![String::from("calendarIds")]),
        };
        let current = event_held(io, state, collection, id, properties).await?;
        version_check(id, &current, if_match)?;

        let args = JmapCalendarEventSetArgs {
            destroy: Some(vec![id.to_string()]),
            ..Default::default()
        };
        let output = event_set(io, state, args).await?;

        match output.not_destroyed.get(id) {
            Some(err) => Err(event_refused("destroy", collection, id, err)),
            None => Ok(PimItemDeleted::default()),
        }
    }
}

impl<V: NetIo> PimEventSearch<V> for JmapPimConfig {}

/// The filter of the events of `calendar` in `window`.
///
/// Its bounds are read in the `timeZone` of the query, left to its default,
/// `Etc/UTC`: the instants go as they are, without a designator.
fn filter(calendar: &str, window: &PimEventWindow<'_>) -> JmapCalendarEventFilter {
    let [after, before] = [window.start, window.end]
        .map(|bound| Some(bound?.format("%Y-%m-%dT%H:%M:%S").to_string()));

    JmapCalendarEventFilter {
        in_calendar: Some(calendar.to_string()),
        after,
        before,
        ..Default::default()
    }
}

/// Whether a listing stops on a query from `position` that listed `listed`
/// of a `total`: on one listing nothing, at the end of the total, or
/// without a total.
fn query_done(position: u64, listed: u64, total: Option<u64>) -> bool {
    listed == 0 || total.is_none_or(|total| position.saturating_add(listed) >= total)
}

/// The page of `take` items over the `events` read one past it.
///
/// An event that does not convert is an error of the page and holds no
/// place in it, as Calendula 1.0.0 counts: a page holding one may say that
/// nothing follows when something does.
fn page(calendar: &str, events: Vec<JmapCalendarEvent>, take: Option<usize>) -> PimItems {
    let mut page = PimItems::default();

    for event in events {
        match convert(calendar, &event) {
            Ok(item) => page.items.push(item),
            Err(err) => {
                let text = "Cannot convert the JMAP event to iCalendar";
                let err = err.wrap(PimErrorCode::EventUnreadable, text);
                page.errors.push((event.id, err));
            }
        }
    }

    if let Some(take) = take
        && page.items.len() > take
    {
        page.more = true;
        let past = page.items.split_off(take);
        let past = |id: &String| past.iter().any(|item| item.id == *id);
        page.items.retain(|item| !past(&item.id));
        page.errors.retain(|(id, _)| !id.as_ref().is_some_and(past));
    }

    page
}

/// The CalendarEvent `event` as an item of `calendar`, its contents an
/// iCalendar; it fails on an event without an id.
fn convert(calendar: &str, event: &JmapCalendarEvent) -> Result<PimItem> {
    let id = event.id.clone();
    let id = id.ok_or_else(|| backend("JMAP CalendarEvent is missing its id"))?;
    let ical = event.to_ical().map_err(|err| {
        let text = "Cannot read the JMAP event as JSCalendar";
        PimError::wrapped(PimErrorCode::Backend, text, &err)
    })?;

    Ok(PimItem {
        id,
        collection: calendar.to_string(),
        etag: version(event),
        contents: Some(ical.into_bytes()),
        summary: None,
    })
}

/// Refused when `if_match` names another version than the one of `event`,
/// read just before the write.
fn version_check(id: &str, event: &JmapCalendarEvent, if_match: Option<&str>) -> Result<()> {
    if if_match.is_none() || version(event).as_deref() == if_match {
        return Ok(());
    }

    let text = format!("Item `{id}` changed on the JMAP server since it was read");
    Err(PimError::new(PimErrorCode::PreconditionFailed, text))
}

/// Whether a write refused with `err` goes again without the [`MEMBER`]:
/// once, and when the refusal names nothing else.
fn goes_again(err: &JmapCalendarEventSetItemError, notes: &[PimNote]) -> bool {
    notes.is_empty() && names_member_alone(err.properties())
}

/// The note of a write going without the [`MEMBER`], which held `lost`.
fn member_refused(lost: Vec<String>) -> PimNote {
    PimNote::MemberRefused {
        member: MEMBER.to_string(),
        lost,
    }
}

/// The refusal of the write `verb` on a Calendar.
fn calendar_rejected(verb: &str, err: &JmapCalendarSetItemError) -> PimError {
    let what = format!("JMAP Calendar {verb}");
    rejected(&what, err, PimErrorCode::CalendarNotFound)
}

/// The refusal of the write `verb` of a CalendarEvent, invalid when the
/// server found fault with its properties.
fn event_rejected(verb: &str, err: &JmapCalendarEventSetItemError) -> PimError {
    let what = format!("JMAP CalendarEvent {verb}");
    let mut refusal = rejected(&what, err, PimErrorCode::EventNotFound);

    if err.type_name() == "invalidProperties" {
        refusal.code = PimErrorCode::EventInvalid;
    }

    refusal
}

/// The refusal of the write `verb` on the event `id`, not found in
/// `calendar` when the server answered so.
fn event_refused(
    verb: &str,
    calendar: &str,
    id: &str,
    err: &JmapCalendarEventSetItemError,
) -> PimError {
    let refusal = event_rejected(verb, err);

    match refusal.code {
        PimErrorCode::EventNotFound => {
            refusal.wrap(PimErrorCode::EventNotFound, event_missing(calendar, id))
        }
        _ => refusal,
    }
}

/// The text of the event `id` missing from `calendar`.
fn event_missing(calendar: &str, id: &str) -> String {
    format!("Item `{id}` not found in calendar `{calendar}`")
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;

    use chrono::{DateTime, Utc};
    use io_pim::collection::PimItemAddParams;
    use serde_json::{Value, json};

    use crate::pim::{calendar::*, hand::*};

    const ICAL: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//EN\r\n\
        BEGIN:VEVENT\r\nUID:u1\r\nDTSTAMP:20261001T000000Z\r\nDTSTART:20261001T090000\r\n\
        DURATION:PT30M\r\nSUMMARY:Standup\r\nX-FOO:bar\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";
    const TODO: &str = "BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//t//EN\r\n\
        BEGIN:VTODO\r\nUID:t\r\nDTSTAMP:20261001T000000Z\r\nEND:VTODO\r\nEND:VCALENDAR\r\n";

    /// A configuration and a session serving calendars, `rights` what the
    /// account may.
    fn calendars(rights: Value) -> (JmapPimConfig, JmapClientState) {
        let (config, mut state) = account(&[JMAP_CALENDARS_CAPABILITY]);
        let mut session = serde_json::to_value(state.session.as_deref().unwrap()).unwrap();
        session["accounts"]["A"] = json!({
            "name": "alice",
            "isPersonal": true,
            "isReadOnly": false,
            "accountCapabilities": { JMAP_CALENDARS_CAPABILITY: rights },
        });
        state.session = Some(Arc::new(serde_json::from_value(session).unwrap()));
        (config, state)
    }

    /// The method calls of each request `written`.
    fn calls(written: &str) -> Vec<Value> {
        let requests = written.split("POST /api").skip(1);
        let bodies = requests.map(|request| request.split_once("\r\n\r\n").unwrap().1);
        let bodies = bodies.map(|body| serde_json::from_str::<Value>(body).unwrap());
        bodies.map(|mut body| body["methodCalls"].take()).collect()
    }

    fn get(method: &str, list: Value) -> Vec<u8> {
        let args = json!({ "accountId": "A", "state": "s", "list": list, "notFound": [] });
        ok(&[(method, args)])
    }

    fn set(method: &str, mut output: Value) -> Vec<u8> {
        output["accountId"] = json!("A");
        output["newState"] = json!("s");
        ok(&[(method, output)])
    }

    fn query(list: Value, not_found: Value, total: Option<u64>) -> Vec<u8> {
        let mut queried = json!({
            "accountId": "A",
            "queryState": "s",
            "canCalculateChanges": false,
            "position": 0,
            "ids": [],
        });
        if let Some(total) = total {
            queried["total"] = json!(total);
        }
        let got = json!({ "accountId": "A", "state": "s", "list": list, "notFound": not_found });
        ok(&[("CalendarEvent/query", queried), ("CalendarEvent/get", got)])
    }

    fn event(id: &str) -> Value {
        json!({
            "id": id,
            "calendarIds": { "k1": true },
            "@type": "Event",
            "version": "2.0",
            "uid": "u1",
            "title": "Standup",
            "start": "2026-10-01T09:00:00",
            "duration": "PT30M",
            "updated": "2026-10-01T00:00:00Z",
        })
    }

    fn event_get(event: Value) -> Vec<u8> {
        get("CalendarEvent/get", json!([event]))
    }

    fn event_set(output: Value) -> Vec<u8> {
        set("CalendarEvent/set", output)
    }

    /// The version of `event`.
    fn etag(event: Value) -> String {
        let event: JmapCalendarEvent = serde_json::from_value(event).unwrap();
        version(&event).unwrap()
    }

    fn list(
        kind: Option<PimComponentKind>,
        scope: PimEventScope<'_>,
        reads: &[Vec<u8>],
    ) -> (Result<PimItems>, Vec<Value>) {
        let (config, mut state) = calendars(json!({}));
        let params = PimEventListParams {
            calendar: "k1",
            kind,
            scope,
        };
        let (listed, written) = hand(reads, config.event_list(IO, &mut state, &params));
        (listed, calls(&written))
    }

    fn page_of(skip: usize, take: usize) -> PimEventScope<'static> {
        let take = Some(take);
        PimEventScope::Page { skip, take }
    }

    fn ids(page: &PimItems) -> Vec<&str> {
        page.items.iter().map(|item| item.id.as_str()).collect()
    }

    fn add(contents: &str, reads: &[Vec<u8>]) -> (Result<PimItemAdded>, Vec<Value>) {
        let (config, mut state) = calendars(json!({}));
        let params = PimEventAddParams {
            item: PimItemAddParams {
                collection: "k1",
                contents: contents.as_bytes(),
            },
            name: Some("ignored"),
            send_updates: None,
        };
        let (added, written) = hand(reads, config.event_add(IO, &mut state, &params));
        (added, calls(&written))
    }

    fn update(
        contents: &str,
        if_match: Option<&str>,
        reads: &[Vec<u8>],
    ) -> (Result<PimItemUpdated>, Vec<Value>) {
        let (config, mut state) = calendars(json!({}));
        let params = PimEventUpdateParams {
            item: PimItemUpdateParams {
                collection: "k1",
                id: "e1",
                contents: contents.as_bytes(),
                if_match,
                read: None,
            },
            send_updates: None,
        };
        let (updated, written) = hand(reads, config.event_update(IO, &mut state, &params));
        (updated, calls(&written))
    }

    fn delete(if_match: Option<&str>, reads: &[Vec<u8>]) -> (Result<PimItemDeleted>, Vec<Value>) {
        let (config, mut state) = calendars(json!({}));
        let params = PimEventDeleteParams {
            item: PimItemDeleteParams {
                collection: "k1",
                id: "e1",
                if_match,
            },
            send_updates: None,
        };
        let (deleted, written) = hand(reads, config.event_delete(IO, &mut state, &params));
        (deleted, calls(&written))
    }

    /// The versions Calendula 1.0.0 printed for these events, read from a
    /// server answering them as they are written here.
    #[test]
    fn a_version_is_the_one_calendula_1_printed() {
        assert_eq!(
            "b7709ae3c412df33b3e5d604a5cac569834bcb1aaab892394cf5e773b7f118c5",
            etag(event("e1"))
        );

        let full = json!({
            "@type": "Event",
            "version": "2.0",
            "id": "e2",
            "uid": "fixed",
            "calendarIds": { "k1": true },
            "isDraft": false,
            "isOrigin": true,
            "utcStart": "2026-10-01T07:00:00Z",
            "utcEnd": "2026-10-01T07:30:00Z",
            "baseEventId": null,
            "title": "Zo\u{eb} \u{65e5}\u{672c} \u{1f600}",
            "start": "2026-10-01T09:00:00",
            "timeZone": "Europe/Paris",
            "duration": "PT30M",
            "priority": 5,
            "showWithoutTime": false,
            "recurrenceRule": {
                "@type": "RecurrenceRule",
                "frequency": "weekly",
                "until": "2026-12-31T09:00:00",
            },
            "recurrenceOverrides": {
                "2026-10-08T09:00:00": { "start": "2026-10-08T10:00:00", "title": "Later" },
                "2026-10-15T09:00:00": { "excluded": true },
            },
            "participants": {
                "p1": {
                    "@type": "Participant",
                    "name": "Ada",
                    "calendarAddress": "mailto:ada@example.org",
                    "roles": { "attendee": true },
                },
            },
            "example.org:custom": { "kept": 1.5 },
            "color": "#ff0000",
        });
        assert_eq!(
            "a21dab87a3d77f3e3b33059c085ec8eee34eeacadc3fbeca2203a006373a074f",
            etag(full)
        );
    }

    /// Whatever the call, a session without calendars is refused before
    /// any request, and before the contents given are read.
    #[test]
    fn a_session_without_calendars_is_refused_first() {
        let text = "The JMAP session does not advertise `urn:ietf:params:jmap:calendars` with an \
                    account for it: this server or account serves no calendars";
        let (config, mut state) = account(&[]);
        let err = jmap_pim_calendars_check(state.session.as_deref().unwrap()).unwrap_err();
        assert_eq!(("backend", text), (err.code.name(), &*err.text));
        assert!(err.sources.is_empty());

        let run = config.calendar_list(IO, &mut state, &PimCollectionListParams);
        let (listed, written) = hand(&[], run);
        assert_eq!(text, refusal(listed).text);
        assert!(written.is_empty());

        let params = PimEventAddParams {
            item: PimItemAddParams {
                collection: "k1",
                contents: b"junk",
            },
            name: None,
            send_updates: None,
        };
        let (added, _) = hand(&[], config.event_add(IO, &mut state, &params));
        assert_eq!(text, refusal(added).text);

        let mut session = state.session.as_deref().unwrap().clone();
        let capability = JMAP_CALENDARS_CAPABILITY.to_string();
        session.capabilities.insert(capability.clone(), json!({}));
        assert!(jmap_pim_calendars_check(&session).is_err());
        session
            .primary_accounts
            .insert(capability, String::from("A"));
        assert!(jmap_pim_calendars_check(&session).is_ok());
    }

    #[test]
    fn calendars_come_in_order_with_their_colour_and_the_default_one() {
        let (config, mut state) = calendars(json!({}));
        let listed = json!([
            { "id": "k2", "name": "Work", "color": "#ff0000", "isDefault": true },
            { "id": "k1", "name": "", "description": "", "color": "" },
        ]);
        let run = config.calendar_list(IO, &mut state, &PimCollectionListParams);
        let (listed, _) = hand(&[get("Calendar/get", listed)], run);
        let expected = vec![
            PimCollection {
                id: String::from("k2"),
                name: String::from("Work"),
                color: Some(String::from("#ff0000")),
                default: true,
                ..Default::default()
            },
            PimCollection {
                id: String::from("k1"),
                name: String::from("k1"),
                ..Default::default()
            },
        ];
        assert_eq!(expected, listed.unwrap().collections);
    }

    fn create(rights: Value, reads: &[Vec<u8>]) -> (Result<PimCollectionCreated>, Vec<Value>) {
        let (config, mut state) = calendars(rights);
        let params = PimCollectionCreateParams {
            id: Some("ignored"),
            name: "Work",
            description: None,
            color: Some("#ff0000"),
        };
        let run = config.calendar_create(IO, &mut state, &params);
        let (created, written) = hand(reads, run);
        (created, calls(&written))
    }

    #[test]
    fn a_calendar_is_created_unless_the_account_or_the_server_refuses() {
        let (created, sent) = create(json!({ "mayCreateCalendar": false }), &[]);
        let err = refusal(created);
        assert_eq!("permission-denied", err.code.name());
        let text = "The JMAP account may not create calendars (`mayCreateCalendar`)";
        assert_eq!(text, err.text);
        assert!(sent.is_empty());

        let output = json!({ "created": { "c0": { "id": "k9" } } });
        let (created, sent) = create(json!({}), &[set("Calendar/set", output)]);
        assert_eq!("k9", created.unwrap().id);
        let calendar = json!({ "name": "Work", "color": "#ff0000" });
        assert_eq!(json!({ "c0": calendar }), sent[0][0][1]["create"]);

        let refused = json!({ "type": "forbidden", "description": "Not here." });
        let output = json!({ "notCreated": { "c0": refused } });
        let (created, _) = create(json!({}), &[set("Calendar/set", output)]);
        let err = refusal(created);
        assert_eq!("permission-denied", err.code.name());
        let text = "JMAP Calendar create rejected: forbidden: Not here";
        assert_eq!(text, err.text);

        let (created, _) = create(json!({}), &[set("Calendar/set", json!({}))]);
        let text = "JMAP Calendar/set answered no id for the calendar created";
        assert_eq!(text, refusal(created).text);
    }

    #[test]
    fn a_calendar_update_clears_a_colour_and_asks_nothing_without_a_field() {
        let (config, mut state) = calendars(json!({}));
        let mut params = PimCollectionUpdateParams {
            id: "k1",
            name: None,
            description: None,
            color: None,
        };
        let (updated, written) = hand(&[], config.calendar_update(IO, &mut state, &params));
        assert!(updated.is_ok());
        assert!(written.is_empty());

        params.color = Some(None);
        let output = json!({ "notUpdated": { "k1": { "type": "notFound" } } });
        let run = config.calendar_update(IO, &mut state, &params);
        let (updated, written) = hand(&[set("Calendar/set", output)], run);
        let update = json!({ "k1": { "color": null } });
        assert_eq!(update, calls(&written)[0][0][1]["update"]);
        let err = refusal(updated);
        assert_eq!("calendar-not-found", err.code.name());
        assert_eq!("JMAP Calendar update rejected: notFound", err.text);
    }

    #[test]
    fn a_calendar_is_deleted_with_its_events() {
        let (config, mut state) = calendars(json!({}));
        let params = PimCollectionDeleteParams { id: "k1" };
        let run = config.calendar_delete(IO, &mut state, &params);
        let output = json!({ "destroyed": ["k1"] });
        let (deleted, written) = hand(&[set("Calendar/set", output)], run);
        assert!(deleted.is_ok());
        let args = json!({ "accountId": "A", "destroy": ["k1"], "onDestroyRemoveEvents": true });
        assert_eq!(args, calls(&written)[0][0][1]);
    }

    /// The bounds go as UTC instants, the end one excluded by the server,
    /// without a limit.
    #[test]
    fn a_window_is_asked_of_the_query() {
        let at = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
        let window = PimEventWindow {
            start: Some(at("2026-09-30T22:00:00Z")),
            end: Some(at("2026-10-02T22:00:00Z")),
            ..Default::default()
        };
        let read = query(json!([event("e1")]), json!([]), Some(1));
        let (listed, sent) = list(None, PimEventScope::Window(window), &[read]);
        assert_eq!(["e1"], *ids(&listed.unwrap()));
        assert_eq!(
            json!({
                "accountId": "A",
                "calculateTotal": true,
                "filter": {
                    "after": "2026-09-30T22:00:00",
                    "before": "2026-10-02T22:00:00",
                    "inCalendar": "k1",
                },
                "position": 0,
                "sort": [
                    { "isAscending": true, "property": "start" },
                    { "isAscending": true, "property": "uid" },
                ],
            }),
            sent[0][0][1]
        );
    }

    #[test]
    fn a_kind_other_than_an_event_and_an_empty_page_ask_nothing() {
        let todo = Some(PimComponentKind::Todo);
        for (kind, scope) in [(todo, page_of(0, 5)), (None, page_of(0, 0))] {
            let (listed, sent) = list(kind, scope, &[]);
            assert!(listed.unwrap().items.is_empty());
            assert!(sent.is_empty());
        }
    }

    /// One event more than the page is asked, which tells that others
    /// follow; a short answer is followed while the total says so.
    #[test]
    fn a_page_is_followed_to_one_event_past_it() {
        let reads = [
            query(json!([event("e1")]), json!([]), Some(9)),
            query(json!([event("e2"), event("e3")]), json!([]), Some(9)),
        ];
        let (page, sent) = list(Some(PimComponentKind::Event), page_of(4, 2), &reads);
        let page = page.unwrap();
        assert!(page.more);
        assert_eq!(["e1", "e2"], *ids(&page));
        assert_eq!(Some(etag(event("e1"))), page.items[0].etag);

        let asked = |i: usize| {
            (
                sent[i][0][1]["position"].clone(),
                sent[i][0][1]["limit"].clone(),
            )
        };
        assert_eq!((json!(4), json!(3)), asked(0));
        assert_eq!((json!(5), json!(2)), asked(1));
    }

    #[test]
    fn a_listing_stops_without_a_total_or_on_an_empty_answer() {
        let read = query(json!([event("e1")]), json!([]), None);
        let (page, _) = list(None, page_of(0, 5), &[read]);
        assert!(!page.unwrap().more);

        let reads = [
            query(json!([event("e1")]), json!([]), Some(3)),
            query(json!([]), json!([]), Some(3)),
        ];
        let (page, _) = list(None, page_of(0, 5), &reads);
        assert_eq!(["e1"], *ids(&page.unwrap()));
    }

    /// The count of Calendula 1.0.0: an event that does not convert holds
    /// no place, so a listing may end while events follow it.
    #[test]
    fn an_event_that_does_not_convert_holds_no_place() {
        let mut nameless = event("x");
        nameless.as_object_mut().unwrap().remove("id");

        let read = query(
            json!([event("e1"), nameless, event("e2")]),
            json!([]),
            Some(9),
        );
        let (page, _) = list(None, page_of(0, 2), &[read]);
        let page = page.unwrap();
        assert!(!page.more);
        assert_eq!(["e1", "e2"], *ids(&page));
        let (id, err) = &page.errors[0];
        assert_eq!((1, &None), (page.errors.len(), id));
        assert_eq!("event-unreadable", err.code.name());
        assert_eq!("Cannot convert the JMAP event to iCalendar", err.text);
        assert_eq!(["JMAP CalendarEvent is missing its id"], *err.sources);
    }

    /// An empty calendar lists nothing, an unknown one is not found, the
    /// failure of its query beneath when it had one.
    #[test]
    fn an_unknown_calendar_is_not_found() {
        let empty = || query(json!([]), json!([]), Some(0));
        let held = get("Calendar/get", json!([{ "id": "k1", "name": "K" }]));
        let (listed, sent) = list(None, page_of(0, 5), &[empty(), held]);
        assert!(listed.unwrap().items.is_empty());
        assert_eq!(json!(["k1"]), sent[1][0][1]["ids"]);

        let missing = || get("Calendar/get", json!([]));
        let (listed, _) = list(None, page_of(0, 5), &[empty(), missing()]);
        let err = refusal(listed);
        assert_eq!("calendar-not-found", err.code.name());
        assert_eq!("Calendar `k1` not found", err.text);
        assert!(err.sources.is_empty());

        let failed = ok(&[("error", json!({ "type": "invalidArguments" }))]);
        let (listed, _) = list(None, page_of(0, 5), &[failed, missing()]);
        let err = refusal(listed);
        assert_eq!("calendar-not-found", err.code.name());
        assert_eq!("Calendar `k1` not found", err.text);
        assert!(!err.sources.is_empty());
    }

    #[test]
    fn an_event_reads_as_its_document_and_only_from_a_calendar_holding_it() {
        let (config, mut state) = calendars(json!({}));
        let params = PimItemGetParams {
            collection: "k1",
            id: "e1",
        };
        let run = config.event_get(IO, &mut state, &params);
        let item = hand(&[event_get(event("e1"))], run).0.unwrap().item;
        assert_eq!(Some(etag(event("e1"))), item.etag);
        let contents = String::from_utf8(item.contents.unwrap()).unwrap();
        assert!(contents.contains("SUMMARY:Standup"), "{contents}");

        let mut elsewhere = event("e1");
        elsewhere["calendarIds"] = json!({ "k2": true });
        let run = config.event_get(IO, &mut state, &params);
        let err = refusal(hand(&[event_get(elsewhere)], run).0);
        assert_eq!("event-not-found", err.code.name());
        assert_eq!("Item `e1` not found in calendar `k1`", err.text);
        assert!(err.sources.is_empty());

        let mut nameless = event("e1");
        nameless.as_object_mut().unwrap().remove("id");
        let run = config.event_get(IO, &mut state, &params);
        let err = refusal(hand(&[event_get(nameless)], run).0);
        assert_eq!("backend", err.code.name());
        assert_eq!("Read item `e1` from calendar `k1`", err.text);
        assert_eq!(["JMAP CalendarEvent is missing its id"], *err.sources);
    }

    #[test]
    fn an_event_is_added_to_its_calendar() {
        let output = json!({ "created": { "c0": { "id": "e9" } } });
        let (added, sent) = add(ICAL, &[event_set(output)]);
        let added = added.unwrap();
        assert_eq!(("e9", None), (&*added.id, added.etag));
        assert!(added.notes.is_empty());
        let created = &sent[0][0][1]["create"]["c0"];
        assert_eq!(json!({ "k1": true }), created["calendarIds"]);
        assert_eq!("Standup", created["title"]);
        assert!(created.get("iCalendar").is_some(), "{created}");

        let (added, _) = add(ICAL, &[event_set(json!({}))]);
        let text = "JMAP CalendarEvent/set answered no id for the event created";
        assert_eq!(text, refusal(added).text);

        let (added, sent) = add(TODO, &[]);
        assert!(refusal(added).text.ends_with("no VEVENT but VTODO"));
        assert!(sent.is_empty());
    }

    /// A refusal of the member alone sends the event again without it,
    /// once, what it held in a note, which a later failure carries.
    #[test]
    fn an_add_goes_again_without_the_member_refused() {
        let refused = |property: &str| {
            let err = json!({ "type": "invalidProperties", "properties": [property] });
            event_set(json!({ "notCreated": { "c0": err } }))
        };
        let noted = |notes: &[PimNote]| match notes {
            [PimNote::MemberRefused { member, lost }] => {
                assert_eq!("iCalendar", member);
                assert_eq!(["`X-FOO`"], **lost);
            }
            _ => panic!("expected one note of the member refused"),
        };

        let created = event_set(json!({ "created": { "c0": { "id": "e9" } } }));
        let (added, sent) = add(ICAL, &[refused("iCalendar"), created]);
        noted(&added.unwrap().notes);
        assert_eq!(2, sent.len());
        assert!(sent[1][0][1]["create"]["c0"].get("iCalendar").is_none());

        let (added, sent) = add(ICAL, &[refused("iCalendar"), refused("iCalendar")]);
        let err = refusal(added);
        assert_eq!(2, sent.len());
        assert_eq!("event-invalid", err.code.name());
        let text = "JMAP CalendarEvent create rejected: invalidProperties (`iCalendar`)";
        assert_eq!(text, err.text);
        noted(err.notes());

        let (added, sent) = add(ICAL, &[refused("title")]);
        let err = refusal(added);
        assert_eq!((1, 0), (sent.len(), err.notes().len()));
        assert_eq!("event-invalid", err.code.name());
    }

    /// An update patches one override and one participant alone.
    #[test]
    fn an_update_patches_what_changed_of_a_series() {
        let mut base = event("e1");
        base["timeZone"] = json!("Europe/Paris");
        base["recurrenceRule"] = json!({ "@type": "RecurrenceRule", "frequency": "weekly" });
        base["recurrenceOverrides"] = json!({
            "2026-10-08T09:00:00": { "start": "2026-10-08T10:00:00", "title": "Later" },
            "2026-10-15T09:00:00": { "excluded": true },
        });
        base["participants"] = json!({
            "p1": {
                "@type": "Participant",
                "name": "Ada",
                "calendarAddress": "mailto:ada@example.org",
            },
        });
        let typed: JmapCalendarEvent = serde_json::from_value(base.clone()).unwrap();
        let ical = typed.to_ical().unwrap();
        assert!(ical.contains("CN=Ada"), "{ical}");

        let etag = etag(base.clone());
        let (updated, sent) = update(&ical, Some(&etag), &[event_get(base.clone())]);
        assert!(updated.is_ok());
        assert_eq!(1, sent.len());

        let edited = ical.replace("SUMMARY:Later", "SUMMARY:Moved");
        let reads = [
            event_get(base.clone()),
            event_set(json!({ "updated": { "e1": null } })),
        ];
        let (updated, sent) = update(&edited, None, &reads);
        assert!(updated.unwrap().notes.is_empty());
        let patch = sent[1][0][1]["update"]["e1"].as_object().unwrap();
        assert_eq!(1, patch.len(), "{patch:?}");
        let (pointer, value) = patch.iter().next().unwrap();
        assert!(pointer.starts_with("recurrenceOverrides"), "{pointer}");
        assert!(value.to_string().contains("Moved"), "{value}");

        let edited = ical.replace("CN=Ada", "CN=Grace");
        let reads = [
            event_get(base),
            event_set(json!({ "updated": { "e1": null } })),
        ];
        let (updated, sent) = update(&edited, None, &reads);
        assert!(updated.is_ok());
        let patch = sent[1][0][1]["update"]["e1"].as_object().unwrap();
        assert!(patch.keys().all(|key| key.starts_with("participants")));
        assert!(!patch.is_empty());
    }

    #[test]
    fn an_update_goes_again_without_the_member_refused() {
        let refused = |kind: &str, property: &str| {
            let err = json!({ "type": kind, "properties": [property] });
            event_set(json!({ "notUpdated": { "e1": err } }))
        };
        let edited = ICAL.replace("SUMMARY:Standup", "SUMMARY:Daily");
        let reads = [
            event_get(event("e1")),
            refused("invalidProperties", "iCalendar"),
            event_set(json!({ "updated": { "e1": null } })),
        ];
        let (updated, sent) = update(&edited, None, &reads);
        assert_eq!(1, updated.unwrap().notes.len());
        let patch = |i: usize| &sent[i][0][1]["update"]["e1"];
        assert!(patch(1).get("iCalendar").is_some());
        assert_eq!(&json!({ "title": "Daily" }), patch(2));

        let reads = [
            event_get(event("e1")),
            refused("invalidProperties", "iCalendar"),
        ];
        let (updated, sent) = update(ICAL, None, &reads);
        assert_eq!(1, updated.unwrap().notes.len());
        assert_eq!(2, sent.len());

        let reads = [event_get(event("e1")), refused("notFound", "")];
        let (updated, _) = update(&edited, None, &reads);
        let err = refusal(updated);
        assert_eq!("event-not-found", err.code.name());
        assert_eq!("Item `e1` not found in calendar `k1`", err.text);
        let source = "JMAP CalendarEvent update rejected: notFound";
        assert_eq!([source], *err.sources);
    }

    /// The version is compared as given, a quoted one being another, and
    /// nothing is written when it is.
    #[test]
    fn a_write_is_refused_on_another_version() {
        let quoted = format!("\"{}\"", etag(event("e1")));
        let stale = |err: PimError| {
            assert_eq!("precondition-failed", err.code.name());
            let text = "Item `e1` changed on the JMAP server since it was read";
            assert_eq!(text, err.text);
        };
        let (updated, sent) = update(ICAL, Some(&quoted), &[event_get(event("e1"))]);
        stale(refusal(updated));
        assert_eq!(1, sent.len());
        let (deleted, sent) = delete(Some("old"), &[event_get(event("e1"))]);
        stale(refusal(deleted));
        assert_eq!(1, sent.len());
    }

    /// A delete reads the calendars of the event alone, and whole only to
    /// compare a version.
    #[test]
    fn an_event_is_deleted_from_a_calendar_holding_it() {
        let destroyed = || event_set(json!({ "destroyed": ["e1"] }));
        let held = event_get(json!({ "id": "e1", "calendarIds": { "k1": true } }));
        let (deleted, sent) = delete(None, &[held, destroyed()]);
        assert!(deleted.is_ok());
        assert_eq!(json!(["calendarIds"]), sent[0][0][1]["properties"]);
        assert_eq!(json!(["e1"]), sent[1][0][1]["destroy"]);

        let etag = etag(event("e1"));
        let (deleted, sent) = delete(Some(&etag), &[event_get(event("e1")), destroyed()]);
        assert!(deleted.is_ok());
        assert!(sent[0][0][1].get("properties").is_none());

        let refused = json!({ "notDestroyed": { "e1": { "type": "forbidden" } } });
        let (deleted, _) = delete(None, &[event_get(event("e1")), event_set(refused)]);
        let err = refusal(deleted);
        assert_eq!("permission-denied", err.code.name());
        let text = "JMAP CalendarEvent destroy rejected: forbidden";
        assert_eq!(text, err.text);

        let (deleted, sent) = delete(None, &[get("CalendarEvent/get", json!([]))]);
        assert_eq!("event-not-found", refusal(deleted).code.name());
        assert_eq!(1, sent.len());
    }
}
