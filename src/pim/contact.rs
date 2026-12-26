//! # Contacts
//!
//! The contact capabilities of [`JmapPimConfig`] (RFC 9610): it lists,
//! creates, updates and deletes the AddressBooks of the account, and
//! lists, reads, adds, updates and deletes their ContactCards as vCards,
//! converted through JSContact (RFC 9555).
//!
//! A ContactCard belongs to the account and may be in several
//! AddressBooks: every read of one checks its `addressBookIds`, so a read,
//! an update or a delete acts only on a card the address book named holds.
//!
//! JMAP guards no single write with a version: the one a caller gives is
//! compared with the digest of the card read just before the write, a
//! write landing in between not caught. A server refusing the standard
//! `vCardProps` member, where a property JSContact has no place for is
//! kept, refuses the whole write: the error names the properties in it.
//!
//! It searches no card: a caller lists them and matches them itself.

use core::str;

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
    collection::{
        PimCollection, PimCollectionCreateParams, PimCollectionCreated, PimCollectionDeleteParams,
        PimCollectionDeleted, PimCollectionListParams, PimCollectionUpdateParams,
        PimCollectionUpdated, PimCollections, PimItem, PimItemAddParams, PimItemAdded,
        PimItemDeleteParams, PimItemDeleted, PimItemGetParams, PimItemListParams, PimItemRead,
        PimItemUpdateParams, PimItemUpdated, PimItems,
    },
    contact::{
        PimAddressbookCreate, PimAddressbookDelete, PimAddressbookList, PimAddressbookUpdate,
        PimCardAdd, PimCardDelete, PimCardGet, PimCardList, PimCardSearch, PimCardUpdate,
    },
    error::{PimError, PimErrorCode, Result},
};
use serde_json::Value;

use crate::{
    client::JmapClientState,
    pim::{
        HTTP, JmapPimConfig, backend,
        collection::{CREATE_ID, may_create, query_window, rejected, version},
        failed,
    },
    rfc8620::error::JmapSetItemError,
    rfc9610::{
        JMAP_CONTACTS_CAPABILITY,
        address_book::{
            JmapAddressBook,
            get::{JmapAddressBookGetOptions, jmap_address_book_get},
            set::{
                JmapAddressBookCreate, JmapAddressBookSetArgs, JmapAddressBookSetItemError,
                JmapAddressBookSetOutput, JmapAddressBookUpdate, jmap_address_book_set,
            },
        },
        contact_card::{
            JmapContactCard,
            get::{JmapContactCardGetOptions, jmap_contact_card_get},
            query::{
                JmapContactCardFilter, JmapContactCardQueryOptions, JmapContactCardQueryOutput,
                jmap_contact_card_query,
            },
            set::{
                JmapContactCardSetArgs, JmapContactCardSetItemError, JmapContactCardSetOutput,
                jmap_contact_card_set,
            },
            vcard::JmapContactCardVcardError,
        },
    },
};

/// The member of a JSContact Card holding the vCard properties it has no
/// place for (RFC 9555 section 2.15).
const VCARD_PROPS: &str = "vCardProps";

/// The AddressBooks of the account, those of `ids` when given
/// (`AddressBook/get`), in the server's order.
async fn addressbooks<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    ids: Option<Vec<String>>,
) -> Result<Vec<JmapAddressBook>> {
    let (session, auth) = state.context().map_err(failed)?;
    let opts = JmapAddressBookGetOptions {
        ids,
        ..Default::default()
    };
    let get = jmap_address_book_get(HTTP, &session, &auth, opts);
    let output = state.run(io, get).await.map_err(failed)?;
    Ok(output.address_books)
}

/// Whether the account holds the AddressBook `id`.
async fn addressbook_held<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    id: &str,
) -> Result<bool> {
    let ids = Some(vec![id.to_string()]);
    let books = addressbooks(io, state, ids).await?;
    Ok(books.iter().any(|book| book.id.as_deref() == Some(id)))
}

/// Creates, updates and destroys AddressBooks (`AddressBook/set`).
async fn addressbook_set<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    args: JmapAddressBookSetArgs,
) -> Result<JmapAddressBookSetOutput> {
    let (session, auth) = state.context().map_err(failed)?;
    let set = jmap_address_book_set(HTTP, &session, &auth, args);
    state.run(io, set).await.map_err(failed)
}

/// The cards of the AddressBook `addressbook` from `position`, `limit` at
/// most (`ContactCard/query` and its `ContactCard/get`).
///
/// The `first` query of a listing that fails or finds no card reads the
/// AddressBook, so that an unknown one is not found rather than empty or
/// refused by the server, whose answer is then its cause.
async fn card_query<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    addressbook: &str,
    (position, limit): (u64, Option<u64>),
    first: bool,
) -> Result<JmapContactCardQueryOutput> {
    let (session, auth) = state.context().map_err(failed)?;
    let opts = JmapContactCardQueryOptions {
        filter: Some(JmapContactCardFilter {
            in_address_book: Some(addressbook.to_string()),
            ..Default::default()
        }),
        position: Some(position),
        limit,
        ..Default::default()
    };
    let query = jmap_contact_card_query(HTTP, &session, &auth, opts);
    let queried = state.run(io, query).await.map_err(failed);
    let found = matches!(&queried, Ok(output) if !output.cards.is_empty());

    if !first || found || addressbook_held(io, state, addressbook).await? {
        return queried;
    }

    let cause = queried.err();
    let cause =
        cause.unwrap_or_else(|| backend("JMAP AddressBook/get answered the id as `notFound`"));
    Err(addressbook_not_found(addressbook, cause))
}

/// The ContactCard `id`, its `properties` alone when given, not found
/// unless the AddressBook `addressbook` holds it.
async fn card_held<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    addressbook: &str,
    id: &str,
    properties: Option<Vec<String>>,
) -> Result<JmapContactCard> {
    let (session, auth) = state.context().map_err(failed)?;
    let opts = JmapContactCardGetOptions {
        ids: Some(vec![id.to_string()]),
        properties,
    };
    let get = jmap_contact_card_get(HTTP, &session, &auth, opts);
    let output = state.run(io, get).await.map_err(failed)?;

    let Some(card) = output.cards.into_iter().next() else {
        let cause = backend("JMAP ContactCard/get answered the id as `notFound`");
        return Err(card_not_found(addressbook, id, cause));
    };

    if card.address_book_ids.get(addressbook) != Some(&true) {
        let cause = backend("JMAP ContactCard is not in the AddressBook");
        return Err(card_not_found(addressbook, id, cause));
    }

    Ok(card)
}

/// The ContactCard `id` as [`card_held`] reads it, converted, refused when
/// `if_match` names another version than the one it has.
async fn card_read<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    addressbook: &str,
    id: &str,
    if_match: Option<&str>,
) -> Result<PimItem> {
    let card = card_held(io, state, addressbook, id, None).await?;
    let item = convert(addressbook, card)?;

    if let Some(expected) = if_match {
        let version = item.etag.as_deref().map(|etag| etag.trim_matches('"'));

        if version != Some(expected.trim_matches('"')) {
            let text = format!("Card `{id}` changed on the JMAP server since it was read");
            return Err(PimError::new(PimErrorCode::PreconditionFailed, text));
        }
    }

    Ok(item)
}

/// Creates, updates and destroys ContactCards (`ContactCard/set`).
async fn card_set<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    args: JmapContactCardSetArgs,
) -> Result<JmapContactCardSetOutput> {
    let (session, auth) = state.context().map_err(failed)?;
    let set = jmap_contact_card_set(HTTP, &session, &auth, args);
    state.run(io, set).await.map_err(failed)
}

impl<V: NetIo> PimAddressbookList<V> for JmapPimConfig {
    /// The AddressBooks in the server's order, the id standing for a
    /// missing name, the default one as the server states it.
    async fn addressbook_list(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        _params: &PimCollectionListParams,
    ) -> Result<PimCollections> {
        let books = addressbooks(io, state, None).await?;
        let collections = books.into_iter().map(|book| {
            let id = book.id.unwrap_or_default();
            let name = book.name.filter(|name| !name.is_empty());

            PimCollection {
                name: name.unwrap_or_else(|| id.clone()),
                id,
                description: book.description,
                color: None,
                default: book.is_default,
            }
        });

        Ok(PimCollections {
            collections: collections.collect(),
        })
    }
}

impl<V: NetIo> PimAddressbookCreate<V> for JmapPimConfig {
    /// Creates an AddressBook, the server minting its id; refused before
    /// any request when the account states that it may not create one.
    async fn addressbook_create(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimCollectionCreateParams<'_>,
    ) -> Result<PimCollectionCreated> {
        if params.color.is_some() {
            return Err(no_color());
        }

        let may = state.session.as_deref().and_then(|session| {
            may_create(session, JMAP_CONTACTS_CAPABILITY, "mayCreateAddressBook")
        });

        if may == Some(false) {
            let text = "The JMAP account may not create address books (`mayCreateAddressBook`)";
            return Err(PimError::new(PimErrorCode::PermissionDenied, text));
        }

        let book = JmapAddressBookCreate {
            name: Some(params.name.to_string()),
            description: params.description.map(ToString::to_string),
            ..Default::default()
        };
        let args = JmapAddressBookSetArgs {
            create: Some(BTreeMap::from([(CREATE_ID.to_string(), book)])),
            ..Default::default()
        };
        let output = addressbook_set(io, state, args).await?;

        if let Some(err) = output.not_created.values().next() {
            return Err(addressbook_rejected("create", err));
        }

        let created = output.created.into_values().next();
        let id = created
            .and_then(|book| book.id)
            .ok_or_else(|| backend("JMAP create response is missing the AddressBook id"))?;

        Ok(PimCollectionCreated {
            id,
            ..Default::default()
        })
    }
}

impl<V: NetIo> PimAddressbookUpdate<V> for JmapPimConfig {
    async fn addressbook_update(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimCollectionUpdateParams<'_>,
    ) -> Result<PimCollectionUpdated> {
        if params.color.is_some() {
            return Err(no_color());
        }

        let description = params.description;
        let patch = JmapAddressBookUpdate {
            name: params.name.map(ToString::to_string),
            description: description.map(|text| text.map(ToString::to_string)),
            ..Default::default()
        };
        let args = JmapAddressBookSetArgs {
            update: Some(BTreeMap::from([(params.id.to_string(), patch)])),
            ..Default::default()
        };
        let output = addressbook_set(io, state, args).await?;

        match output.not_updated.values().next() {
            Some(err) => Err(addressbook_rejected("update", err)),
            None => Ok(PimCollectionUpdated),
        }
    }
}

impl<V: NetIo> PimAddressbookDelete<V> for JmapPimConfig {
    /// Destroys the AddressBook, and with it the cards no other one holds
    /// (RFC 9610 section 2.3).
    async fn addressbook_delete(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimCollectionDeleteParams<'_>,
    ) -> Result<PimCollectionDeleted> {
        let args = JmapAddressBookSetArgs {
            destroy: Some(vec![params.id.to_string()]),
            on_destroy_remove_contents: Some(true),
            ..Default::default()
        };
        let output = addressbook_set(io, state, args).await?;

        match output.not_destroyed.values().next() {
            Some(err) => Err(addressbook_rejected("destroy", err)),
            None => Ok(PimCollectionDeleted),
        }
    }
}

impl<V: NetIo> PimCardList<V> for JmapPimConfig {
    /// The page alone, one card more telling whether others follow, in
    /// queries no wider than the session's `maxObjectsInGet`.
    ///
    /// A card the query found and the get did not holds its place in the
    /// page, silently, as does one that does not convert, an item error.
    async fn card_list(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimItemListParams<'_>,
    ) -> Result<PimItems> {
        let PimItemListParams {
            collection,
            skip,
            take,
        } = *params;

        if take == Some(0) {
            return Ok(PimItems::default());
        }

        let take = take.map(|take| take.saturating_add(1));
        let session = state.session.as_ref();
        let max_get = session.and_then(|session| session.core_capability().max_objects_in_get);
        let max_get = max_get.filter(|max| *max > 0);
        let mut places = Vec::new();

        loop {
            let window = query_window(skip, take, max_get, places.len());
            let first = places.is_empty();
            let output = card_query(io, state, collection, window, first).await?;

            let listed = (output.cards.len() + output.not_found.len()) as u64;
            places.extend(output.cards.into_iter().map(Some));
            places.extend(output.not_found.iter().map(|_| None));

            let (_, limit) = window;
            if query_done(skip, take, places.len(), listed, limit, output.total) {
                break;
            }
        }

        Ok(page(collection, places, take))
    }
}

impl<V: NetIo> PimCardGet<V> for JmapPimConfig {
    async fn card_get(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimItemGetParams<'_>,
    ) -> Result<PimItemRead> {
        let item = card_read(io, state, params.collection, params.id, None).await?;
        Ok(PimItemRead {
            item,
            ..Default::default()
        })
    }
}

impl<V: NetIo> PimCardAdd<V> for JmapPimConfig {
    /// Creates the card in the address book, the server minting its id. A
    /// refusal that may be of the address book reads it to tell.
    async fn card_add(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimItemAddParams<'_>,
    ) -> Result<PimItemAdded> {
        let addressbook = params.collection;
        let vcard = vcard_text(params.contents)?;
        let mut card = JmapContactCard::from_vcard(vcard).map_err(invalid)?;
        card.address_book_ids = BTreeMap::from([(addressbook.to_string(), true)]);
        let unmapped = unmapped_properties(card.card.get(VCARD_PROPS));

        let args = JmapContactCardSetArgs {
            create: Some(BTreeMap::from([(CREATE_ID.to_string(), card)])),
            ..Default::default()
        };
        let output = card_set(io, state, args).await?;

        if let Some(err) = output.not_created.values().next() {
            let refusal = card_rejected("create", err, &unmapped);
            let asks = matches!(
                refusal.code,
                PimErrorCode::Backend | PimErrorCode::CardNotFound
            );

            return match asks && !addressbook_held(io, state, addressbook).await? {
                true => Err(addressbook_not_found(addressbook, refusal)),
                false => Err(refusal),
            };
        }

        let created = output.created.into_values().next();
        let id = created.and_then(|card| card.id);
        let id = id.ok_or_else(|| backend("JMAP create response is missing the card id"))?;

        Ok(PimItemAdded {
            id,
            ..Default::default()
        })
    }
}

impl<V: NetIo> PimCardUpdate<V> for JmapPimConfig {
    /// Patches the card read just before: the members the vCard changes,
    /// and a null for each one it drops.
    async fn card_update(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimItemUpdateParams<'_>,
    ) -> Result<PimItemUpdated> {
        let PimItemUpdateParams { collection, id, .. } = *params;
        let vcard = vcard_text(params.contents)?;
        let base = card_read(io, state, collection, id, params.if_match).await?;
        let base = base.contents.unwrap_or_default();
        let base = Some(vcard_text(&base)?);
        let patch = JmapContactCard::update_from_vcard(vcard, base).map_err(invalid)?;
        let unmapped = unmapped_properties(patch.0.get(VCARD_PROPS));

        let args = JmapContactCardSetArgs {
            update: Some(BTreeMap::from([(id.to_string(), patch)])),
            ..Default::default()
        };
        let output = card_set(io, state, args).await?;

        match output.not_updated.values().next() {
            Some(err) => {
                let refusal = card_rejected("update", err, &unmapped);
                Err(card_refusal(collection, id, refusal))
            }
            None => Ok(PimItemUpdated::default()),
        }
    }
}

impl<V: NetIo> PimCardDelete<V> for JmapPimConfig {
    /// Destroys the card, whatever other address book holds it, read
    /// first: its `addressBookIds` alone, or whole to compare a version.
    async fn card_delete(
        &self,
        io: Io<V>,
        state: &mut JmapClientState,
        params: &PimItemDeleteParams<'_>,
    ) -> Result<PimItemDeleted> {
        let PimItemDeleteParams {
            collection,
            id,
            if_match,
        } = *params;

        match if_match {
            Some(_) => {
                card_read(io, state, collection, id, if_match).await?;
            }
            None => {
                let properties = Some(vec![String::from("addressBookIds")]);
                card_held(io, state, collection, id, properties).await?;
            }
        }

        let args = JmapContactCardSetArgs {
            destroy: Some(vec![id.to_string()]),
            ..Default::default()
        };
        let output = card_set(io, state, args).await?;

        match output.not_destroyed.values().next() {
            Some(err) => {
                let what = "JMAP ContactCard destroy";
                let refusal = rejected(what, err, PimErrorCode::CardNotFound);
                Err(card_refusal(collection, id, refusal))
            }
            None => Ok(PimItemDeleted::default()),
        }
    }
}

impl<V: NetIo> PimCardSearch<V> for JmapPimConfig {}

/// Whether a listing of the `take` after the first `skip` stops, holding
/// `held` places once a query asking `limit` listed `listed` of a `total`:
/// on a query listing nothing or the window full; else at the end of the
/// `total`, or, the server giving none, on a query short of its limit.
fn query_done(
    skip: usize,
    take: Option<usize>,
    held: usize,
    listed: u64,
    limit: Option<u64>,
    total: Option<u64>,
) -> bool {
    listed == 0
        || take.is_some_and(|take| held >= take)
        || match total {
            Some(total) => skip.saturating_add(held) as u64 >= total,
            None => limit.is_none_or(|limit| listed < limit),
        }
}

/// The page of the `places` listed, `take` being its size plus one: the
/// last place tells that others follow, and is never converted.
///
/// A card a server answered past what was asked stays, its body empty.
fn page(
    addressbook: &str,
    mut places: Vec<Option<JmapContactCard>>,
    take: Option<usize>,
) -> PimItems {
    let mut page = PimItems {
        more: take.is_some_and(|take| places.len() >= take),
        ..Default::default()
    };

    if page.more {
        places.pop();
    }

    for (index, place) in places.into_iter().enumerate() {
        let Some(card) = place else {
            continue;
        };

        if take.is_some_and(|take| index + 1 >= take) {
            let id = card.id.filter(|id| !id.is_empty());
            page.items.extend(id.map(|id| PimItem {
                id,
                collection: addressbook.to_string(),
                contents: Some(Vec::new()),
                ..Default::default()
            }));
            continue;
        }

        match convert(addressbook, card) {
            Ok(item) => page.items.push(item),
            Err(err) => {
                let text = "Cannot convert the JMAP contact card to a vCard";
                page.errors
                    .push((None, err.wrap(PimErrorCode::CardUnreadable, text)));
            }
        }
    }

    page
}

/// The ContactCard `card` as an item of `addressbook`, its contents a
/// vCard; it fails on a card without an id.
fn convert(addressbook: &str, card: JmapContactCard) -> Result<PimItem> {
    let etag = version(&card);
    let vcard = card.to_vcard();
    let id = card.id;
    let id = id.ok_or_else(|| backend("JMAP ContactCard is missing its id"))?;

    Ok(PimItem {
        id,
        collection: addressbook.to_string(),
        etag,
        contents: Some(vcard.into_bytes()),
        summary: None,
    })
}

/// The vCard text of `contents`.
fn vcard_text(contents: &[u8]) -> Result<&str> {
    str::from_utf8(contents).map_err(|_| backend("Card contents are not valid UTF-8"))
}

/// The failure of a vCard that becomes no ContactCard, in one text.
fn invalid(err: JmapContactCardVcardError) -> PimError {
    match err {
        JmapContactCardVcardError::Parse(err) => backend(format!("Invalid vCard: {err}")),
        err => backend(err),
    }
}

/// The names of the vCard properties a `vCardProps` member holds, each the
/// first element of its jCard array.
fn unmapped_properties(props: Option<&Value>) -> Vec<String> {
    let props = props.and_then(Value::as_array).into_iter().flatten();
    let names = props.filter_map(|prop| prop.get(0)?.as_str());
    names.map(str::to_uppercase).collect()
}

/// The refusal of a colour, which no AddressBook carries.
fn no_color() -> PimError {
    backend("JMAP AddressBooks do not support color")
}

/// The refusal of the write `verb` on an AddressBook.
fn addressbook_rejected(verb: &str, err: &JmapAddressBookSetItemError) -> PimError {
    let what = format!("JMAP AddressBook {verb}");
    rejected(&what, err, PimErrorCode::AddressbookNotFound)
}

/// The refusal of the write `verb` of a ContactCard. One naming the
/// `vCardProps` member says what the member is and names the properties
/// `unmapped` in it: they have to go for the write to pass.
fn card_rejected(verb: &str, err: &JmapContactCardSetItemError, unmapped: &[String]) -> PimError {
    let what = format!("JMAP ContactCard {verb}");
    let mut refusal = rejected(&what, err, PimErrorCode::CardNotFound);

    if err
        .properties()
        .iter()
        .any(|property| property == VCARD_PROPS)
    {
        refusal.text.push_str(
            ". This server refuses the standard `vCardProps` member, where a vCard property \
             JSContact cannot model is preserved",
        );

        if !unmapped.is_empty() {
            refusal.text.push_str(&format!(
                "; the card carries {}, which JMAP has no home for on this server",
                unmapped.join(", ")
            ));
        }
    }

    refusal
}

/// The `refusal` of a write on the card `id`, not found when the server
/// answered so.
fn card_refusal(addressbook: &str, id: &str, refusal: PimError) -> PimError {
    match refusal.code {
        PimErrorCode::CardNotFound => card_not_found(addressbook, id, refusal),
        _ => refusal,
    }
}

/// The failure of the address book `id` the account does not hold, `cause`
/// what the server answered.
fn addressbook_not_found(id: &str, cause: PimError) -> PimError {
    let text = format!("Addressbook `{id}` not found");
    cause.wrap(PimErrorCode::AddressbookNotFound, text)
}

/// The failure of the card `id` the address book `addressbook` does not
/// hold, `cause` what the server answered.
fn card_not_found(addressbook: &str, id: &str, cause: PimError) -> PimError {
    let text = format!("Card `{id}` not found in address book `{addressbook}`");
    cause.wrap(PimErrorCode::CardNotFound, text)
}

#[cfg(test)]
mod tests {
    use alloc::sync::Arc;

    use io_pim::{
        mail::mailbox::{PimMailboxList, PimMailboxListParams},
        session::PimSessionOpen,
    };
    use serde_json::json;

    use crate::pim::{contact::*, hand::*};

    const VCARD: &str =
        "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:abc\r\nFN:Jane Doe\r\nTEL:+33612345678\r\nEND:VCARD\r\n";

    /// The session resource of an account serving contacts and no mail,
    /// `core` the limits of the server and `rights` what the account may.
    fn resource(core: Value, rights: Value) -> Value {
        json!({
            "username": "alice",
            "accounts": {
                "A": {
                    "name": "alice",
                    "isPersonal": true,
                    "isReadOnly": false,
                    "accountCapabilities": { JMAP_CONTACTS_CAPABILITY: rights },
                },
            },
            "primaryAccounts": { JMAP_CONTACTS_CAPABILITY: "A" },
            "capabilities": { "urn:ietf:params:jmap:core": core, JMAP_CONTACTS_CAPABILITY: {} },
            "apiUrl": "http://jmap.x/api",
            "downloadUrl": "http://jmap.x/download/{accountId}/{blobId}/{name}",
            "uploadUrl": "http://jmap.x/upload/{accountId}",
            "eventSourceUrl": "http://jmap.x/events",
            "state": "s",
        })
    }

    /// A configuration and the session of [`resource`].
    fn contacts(core: Value, rights: Value) -> (JmapPimConfig, JmapClientState) {
        let (config, mut state) = account(&[]);
        let session = serde_json::from_value(resource(core, rights)).unwrap();
        state.session = Some(Arc::new(session));
        (config, state)
    }

    /// The method calls of each request `written`.
    fn calls(written: &str) -> Vec<Value> {
        let requests = written.split("POST /api").skip(1);
        let bodies = requests.map(|request| request.split_once("\r\n\r\n").unwrap().1);
        let bodies = bodies.map(|body| serde_json::from_str::<Value>(body).unwrap());
        bodies.map(|mut body| body["methodCalls"].take()).collect()
    }

    fn get(method: &str, list: Value, not_found: Value) -> Vec<u8> {
        let args = json!({ "accountId": "A", "state": "s", "list": list, "notFound": not_found });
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
        ok(&[("ContactCard/query", queried), ("ContactCard/get", got)])
    }

    fn card(id: &str) -> Value {
        json!({
            "id": id,
            "addressBookIds": { "b1": true },
            "@type": "Card",
            "version": "1.0",
            "uid": "abc",
            "name": { "full": "Jane Doe" },
            "phones": { "p1": { "number": "+33612345678" } },
        })
    }

    /// The version of `card`.
    fn etag(card: Value) -> String {
        let card: JmapContactCard = serde_json::from_value(card).unwrap();
        version(&card).unwrap()
    }

    fn list(
        core: Value,
        skip: usize,
        take: Option<usize>,
        reads: &[Vec<u8>],
    ) -> (Result<PimItems>, Vec<Value>) {
        let (config, mut state) = contacts(core, json!({}));
        let params = PimItemListParams {
            collection: "b1",
            skip,
            take,
        };
        let (listed, written) = hand(reads, config.card_list(IO, &mut state, &params));
        (listed, calls(&written))
    }

    fn ids(page: &PimItems) -> Vec<&str> {
        page.items.iter().map(|item| item.id.as_str()).collect()
    }

    fn add(contents: &[u8], reads: &[Vec<u8>]) -> (Result<PimItemAdded>, Vec<Value>) {
        let (config, mut state) = contacts(json!({}), json!({}));
        let params = PimItemAddParams {
            collection: "b1",
            contents,
        };
        let (added, written) = hand(reads, config.card_add(IO, &mut state, &params));
        (added, calls(&written))
    }

    fn update(
        contents: &[u8],
        if_match: Option<&str>,
        reads: &[Vec<u8>],
    ) -> (Result<PimItemUpdated>, Vec<Value>) {
        let (config, mut state) = contacts(json!({}), json!({}));
        let params = PimItemUpdateParams {
            collection: "b1",
            id: "c1",
            contents,
            if_match,
            read: None,
        };
        let (updated, written) = hand(reads, config.card_update(IO, &mut state, &params));
        (updated, calls(&written))
    }

    fn delete(if_match: Option<&str>, reads: &[Vec<u8>]) -> (Result<PimItemDeleted>, Vec<Value>) {
        let (config, mut state) = contacts(json!({}), json!({}));
        let params = PimItemDeleteParams {
            collection: "b1",
            id: "c1",
            if_match,
        };
        let (deleted, written) = hand(reads, config.card_delete(IO, &mut state, &params));
        (deleted, calls(&written))
    }

    /// A session opens on an account without mail and serves its
    /// contacts; a mail capability fails there when called, as a contact
    /// one does on an account without contacts.
    #[test]
    fn each_domain_asks_for_its_own_account_when_called() {
        let (config, _) = account(&[]);
        let books = get("AddressBook/get", json!([]), json!([]));
        let session = http("200 OK", &resource(json!({}), json!({})).to_string());
        let (opened, _) = hand(&[session], config.session_open(IO, None));
        let mut state = opened.unwrap();
        state.http.probe = false;

        let run = config.addressbook_list(IO, &mut state, &PimCollectionListParams);
        let (listed, _) = hand(&[books], run);
        assert!(listed.unwrap().collections.is_empty());

        let params = PimMailboxListParams {
            counts: false,
            aliases: &[],
        };
        let (listed, written) = hand(&[], config.mailbox_list(IO, &mut state, &params));
        assert_eq!("backend", refusal(listed).code.name());
        assert!(written.is_empty());

        let (config, mut state) = account(&[]);
        let run = config.addressbook_list(IO, &mut state, &PimCollectionListParams);
        let (listed, written) = hand(&[], run);
        let err = refusal(listed);
        assert_eq!("JMAP AddressBook/get failed", err.text);
        assert!(err.sources[0].contains(JMAP_CONTACTS_CAPABILITY));
        assert!(written.is_empty());
    }

    #[test]
    fn address_books_come_in_order_an_id_standing_for_a_missing_name() {
        let (config, mut state) = contacts(json!({}), json!({}));
        let books = json!([
            { "id": "b2", "name": "Work", "description": "Colleagues", "isDefault": true },
            { "id": "b1", "name": "" },
        ]);
        let run = config.addressbook_list(IO, &mut state, &PimCollectionListParams);
        let (listed, _) = hand(&[get("AddressBook/get", books, json!([]))], run);
        let expected = vec![
            PimCollection {
                id: String::from("b2"),
                name: String::from("Work"),
                description: Some(String::from("Colleagues")),
                color: None,
                default: true,
            },
            PimCollection {
                id: String::from("b1"),
                name: String::from("b1"),
                ..Default::default()
            },
        ];
        assert_eq!(expected, listed.unwrap().collections);
    }

    fn create(
        account: Value,
        color: Option<&str>,
        reads: &[Vec<u8>],
    ) -> (Result<PimCollectionCreated>, Vec<Value>) {
        let (config, mut state) = contacts(json!({}), account);
        let params = PimCollectionCreateParams {
            id: Some("ignored"),
            name: "Work",
            description: None,
            color,
        };
        let run = config.addressbook_create(IO, &mut state, &params);
        let (created, written) = hand(reads, run);
        (created, calls(&written))
    }

    #[test]
    fn an_address_book_is_created_unless_the_account_or_the_server_refuses() {
        let (created, sent) = create(json!({}), Some("#ff0000"), &[]);
        let err = refusal(created);
        assert_eq!("JMAP AddressBooks do not support color", err.text);
        assert!(sent.is_empty());

        let account = json!({ "mayCreateAddressBook": false });
        let (created, sent) = create(account, None, &[]);
        let err = refusal(created);
        assert_eq!("permission-denied", err.code.name());
        let text = "The JMAP account may not create address books (`mayCreateAddressBook`)";
        assert_eq!(text, err.text);
        assert!(sent.is_empty());

        let account = json!({ "mayCreateAddressBook": true });
        let output = json!({ "created": { "c0": { "id": "b9" } } });
        let (created, sent) = create(account, None, &[set("AddressBook/set", output)]);
        assert_eq!("b9", created.unwrap().id);
        let args = json!({ "accountId": "A", "create": { "c0": { "name": "Work" } } });
        assert_eq!(json!([["AddressBook/set", args, "c0"]]), sent[0]);

        let refused = json!({ "type": "forbidden", "description": "Not here." });
        let output = json!({ "notCreated": { "c0": refused } });
        let (created, _) = create(json!({}), None, &[set("AddressBook/set", output)]);
        let err = refusal(created);
        assert_eq!("permission-denied", err.code.name());
        let text = "JMAP AddressBook create rejected: forbidden: Not here";
        assert_eq!(text, err.text);

        let (created, _) = create(json!({}), None, &[set("AddressBook/set", json!({}))]);
        let text = "JMAP create response is missing the AddressBook id";
        assert_eq!(text, refusal(created).text);
    }

    #[test]
    fn an_address_book_update_clears_a_description_and_a_missing_one_is_not_found() {
        let (config, mut state) = contacts(json!({}), json!({}));
        let params = PimCollectionUpdateParams {
            id: "b1",
            name: Some("Work"),
            description: Some(None),
            color: None,
        };
        let output = json!({ "notUpdated": { "b1": { "type": "notFound" } } });
        let run = config.addressbook_update(IO, &mut state, &params);
        let (updated, written) = hand(&[set("AddressBook/set", output)], run);
        let update = json!({ "b1": { "name": "Work", "description": null } });
        assert_eq!(update, calls(&written)[0][0][1]["update"]);
        let err = refusal(updated);
        assert_eq!("addressbook-not-found", err.code.name());
        assert_eq!("JMAP AddressBook update rejected: notFound", err.text);
        assert!(err.sources.is_empty());
    }

    #[test]
    fn an_address_book_is_deleted_with_its_cards() {
        let (config, mut state) = contacts(json!({}), json!({}));
        let params = PimCollectionDeleteParams { id: "b1" };
        let output = json!({ "destroyed": ["b1"] });
        let run = config.addressbook_delete(IO, &mut state, &params);
        let (deleted, written) = hand(&[set("AddressBook/set", output)], run);
        assert!(deleted.is_ok());
        let args = json!({ "accountId": "A", "destroy": ["b1"], "onDestroyRemoveContents": true });
        assert_eq!(args, calls(&written)[0][0][1]);
    }

    /// One card more than the page is asked, which tells that others
    /// follow and is never converted; a card not found and one without an
    /// id hold their places.
    #[test]
    fn a_page_is_cut_over_the_places() {
        let mut nameless = card("x");
        nameless.as_object_mut().unwrap().remove("id");

        let cards = json!([card("c1"), nameless, card("c3"), nameless]);
        let (page, sent) = list(json!({}), 6, Some(3), &[query(cards, json!([]), Some(20))]);
        let page = page.unwrap();
        assert!(page.more);
        assert_eq!(["c1", "c3"], ids(&page).as_slice());
        assert_eq!(Some(etag(card("c1"))), page.items[0].etag);
        let contents = page.items[0].contents.as_deref().unwrap();
        assert!(str::from_utf8(contents).unwrap().contains("FN:Jane Doe"));
        let (id, err) = &page.errors[0];
        assert_eq!((1, &None), (page.errors.len(), id));
        assert_eq!("card-unreadable", err.code.name());
        let text = "Cannot convert the JMAP contact card to a vCard";
        assert_eq!(text, err.text);
        assert_eq!(["JMAP ContactCard is missing its id"], *err.sources);

        let args = &sent[0][0][1];
        assert_eq!(json!({ "inAddressBook": "b1" }), args["filter"]);
        assert_eq!(
            (json!(6), json!(4)),
            (args["position"].clone(), args["limit"].clone())
        );

        let found = query(json!([card("c1")]), json!(["c2"]), Some(2));
        let (page, _) = list(json!({}), 0, Some(1), &[found]);
        let page = page.unwrap();
        assert!(page.more && page.errors.is_empty());
        assert_eq!(["c1"], ids(&page).as_slice());
    }

    /// v1 bug kept: of the cards a server answers past the limit asked,
    /// the last leaves and the others stay, their bodies empty.
    #[test]
    fn a_card_past_the_limit_stays_without_its_body() {
        let cards = json!([card("c1"), card("c2"), card("c3")]);
        let (page, _) = list(json!({}), 0, Some(1), &[query(cards, json!([]), Some(3))]);
        let page = page.unwrap();
        assert!(page.more);
        assert_eq!(["c1", "c2"], ids(&page).as_slice());
        assert_eq!(Some(&[][..]), page.items[1].contents.as_deref());
    }

    #[test]
    fn a_page_of_no_card_asks_nothing() {
        let (page, sent) = list(json!({}), 0, Some(0), &[]);
        assert!(page.unwrap().items.is_empty() && sent.is_empty());
    }

    /// A listing goes on in queries no wider than `maxObjectsInGet`.
    #[test]
    fn a_listing_follows_the_limit_of_the_server() {
        let core = json!({
            "maxSizeUpload": 1,
            "maxConcurrentUpload": 1,
            "maxSizeRequest": 1,
            "maxConcurrentRequests": 1,
            "maxCallsInRequest": 1,
            "maxObjectsInGet": 2,
            "maxObjectsInSet": 1,
            "collationAlgorithms": [],
        });
        let reads = [
            query(json!([card("c1"), card("c2")]), json!([]), Some(3)),
            query(json!([card("c3")]), json!([]), Some(3)),
        ];
        let (page, sent) = list(core, 0, None, &reads);
        assert_eq!(["c1", "c2", "c3"], ids(&page.unwrap()).as_slice());
        let position = |call: usize| sent[call][0][1]["position"].clone();
        let limit = |call: usize| sent[call][0][1]["limit"].clone();
        assert_eq!((json!(0), json!(2)), (position(0), limit(0)));
        assert_eq!((json!(2), json!(2)), (position(1), limit(1)));
    }

    #[test]
    fn a_listing_stops_when_full_dry_or_at_the_total() {
        assert!(query_done(0, None, 5, 0, None, Some(9)));
        assert!(query_done(0, Some(5), 5, 5, Some(5), Some(9)));
        assert!(!query_done(0, Some(5), 4, 4, Some(5), Some(9)));
        assert!(query_done(6, Some(5), 3, 3, Some(5), Some(9)));
        assert!(!query_done(0, None, 5, 5, Some(5), None));
        assert!(query_done(0, None, 5, 4, Some(5), None));
        assert!(query_done(0, None, 5, 5, None, None));
    }

    /// The first query finding nothing or refused reads the address book:
    /// an unknown one is not found, whatever the server said its cause.
    #[test]
    fn an_unknown_address_book_is_told_from_an_empty_one() {
        let empty = || query(json!([]), json!([]), Some(0));
        let refused = || ok(&[("error", json!({ "type": "unsupportedFilter" }))]);
        let held = || get("AddressBook/get", json!([{ "id": "b1" }]), json!([]));
        let unknown = || get("AddressBook/get", json!([]), json!(["b1"]));

        let (page, sent) = list(json!({}), 0, None, &[empty(), held()]);
        assert!(page.unwrap().items.is_empty());
        assert_eq!(json!(["b1"]), sent[1][0][1]["ids"]);

        let (page, _) = list(json!({}), 0, None, &[empty(), unknown()]);
        let err = refusal(page);
        assert_eq!("addressbook-not-found", err.code.name());
        assert_eq!("Addressbook `b1` not found", err.text);
        let cause = "JMAP AddressBook/get answered the id as `notFound`";
        assert_eq!([cause], *err.sources);

        let (page, _) = list(json!({}), 0, None, &[refused(), unknown()]);
        let err = refusal(page);
        assert_eq!("addressbook-not-found", err.code.name());
        assert!(err.sources[0].starts_with("JMAP ContactCard/query failed"));
        assert_eq!(
            Some("JMAP unsupportedFilter"),
            err.sources.last().map(String::as_str)
        );

        let (page, _) = list(json!({}), 0, None, &[refused(), held()]);
        let err = refusal(page);
        assert_eq!("backend", err.code.name());
        assert!(err.text.starts_with("JMAP ContactCard/query failed"));
    }

    #[test]
    fn a_method_error_forbidden_is_a_permission_denied() {
        let refused = ok(&[("error", json!({ "type": "forbidden" }))]);
        let held = get("AddressBook/get", json!([{ "id": "b1" }]), json!([]));
        let (page, _) = list(json!({}), 0, None, &[refused, held]);
        assert_eq!("permission-denied", refusal(page).code.name());
    }

    #[test]
    fn a_card_unknown_or_held_elsewhere_is_not_found() {
        let read = |list: Value| {
            let (config, mut state) = contacts(json!({}), json!({}));
            let params = PimItemGetParams {
                collection: "b1",
                id: "c1",
            };
            let reads = [get("ContactCard/get", list, json!([]))];
            hand(&reads, config.card_get(IO, &mut state, &params)).0
        };

        let item = read(json!([card("c1")])).unwrap().item;
        assert_eq!(("c1", "b1"), (item.id.as_str(), item.collection.as_str()));
        assert_eq!(Some(etag(card("c1"))), item.etag);

        let mut elsewhere = card("c1");
        elsewhere["addressBookIds"] = json!({ "b1": false, "b2": true });
        let cases = [
            (
                json!([]),
                "JMAP ContactCard/get answered the id as `notFound`",
            ),
            (
                json!([elsewhere]),
                "JMAP ContactCard is not in the AddressBook",
            ),
        ];
        for (list, cause) in cases {
            let err = refusal(read(list));
            assert_eq!("card-not-found", err.code.name());
            assert_eq!("Card `c1` not found in address book `b1`", err.text);
            assert_eq!([cause], *err.sources);
        }

        let mut nameless = card("c1");
        nameless.as_object_mut().unwrap().remove("id");
        let err = refusal(read(json!([nameless])));
        assert_eq!("JMAP ContactCard is missing its id", err.text);
    }

    #[test]
    fn contents_that_are_no_vcard_are_refused_before_any_request() {
        let (added, sent) = add(b"\xff", &[]);
        assert_eq!("Card contents are not valid UTF-8", refusal(added).text);
        assert!(sent.is_empty());

        let (added, sent) = add(b"hello", &[]);
        let err = refusal(added);
        assert!(err.text.starts_with("Invalid vCard: "), "{}", err.text);
        assert!(err.sources.is_empty() && sent.is_empty());
    }

    /// A property JSContact has no place for goes under the standard
    /// `vCardProps`, never a top-level `vCard`, which strict servers refuse.
    #[test]
    fn a_card_is_sent_with_no_vcard_member() {
        let vcard = VCARD.replace("END:", "X-FOO:1\r\nEND:");
        let output = json!({ "created": { "c0": { "id": "c7" } } });
        let (added, sent) = add(vcard.as_bytes(), &[set("ContactCard/set", output)]);
        added.unwrap();
        let created = &sent[0][0][1]["create"]["c0"];
        assert!(created.get("vCard").is_none(), "{created}");
        assert!(created.get("vCardProps").is_some(), "{created}");
    }

    #[test]
    fn a_card_is_added_to_the_address_book_alone() {
        let output = json!({ "created": { "c0": { "id": "c7" } } });
        let (added, sent) = add(VCARD.as_bytes(), &[set("ContactCard/set", output)]);
        let added = added.unwrap();
        assert_eq!(("c7", None), (added.id.as_str(), added.etag));
        assert!(added.notes.is_empty());
        let created = &sent[0][0][1]["create"]["c0"];
        assert_eq!(json!({ "b1": true }), created["addressBookIds"]);
        assert_eq!(json!("Jane Doe"), created["name"]["full"]);

        let (added, _) = add(VCARD.as_bytes(), &[set("ContactCard/set", json!({}))]);
        let text = "JMAP create response is missing the card id";
        assert_eq!(text, refusal(added).text);
    }

    /// A refused add reads the address book unless its type names the
    /// reason; the refusal of the `vCardProps` member names what it held.
    #[test]
    fn a_refused_add_tells_an_unknown_address_book_and_a_refused_member() {
        let refused = |err: Value| set("ContactCard/set", json!({ "notCreated": { "c0": err } }));
        let member = json!({ "type": "invalidProperties", "properties": ["vCardProps"] });
        let held = get("AddressBook/get", json!([{ "id": "b1" }]), json!([]));
        let unknown = get("AddressBook/get", json!([]), json!(["b1"]));
        let vcard = VCARD.replace("END:", "X-FOO:1\r\nx-bar:2\r\nEND:");
        let text = "JMAP ContactCard create rejected: invalidProperties (`vCardProps`). \
            This server refuses the standard `vCardProps` member, where a vCard property \
            JSContact cannot model is preserved; the card carries X-FOO, X-BAR, which JMAP \
            has no home for on this server";

        let (added, _) = add(vcard.as_bytes(), &[refused(member.clone()), held]);
        let err = refusal(added);
        assert_eq!(("backend", text), (err.code.name(), err.text.as_str()));

        let (added, _) = add(vcard.as_bytes(), &[refused(member), unknown]);
        let err = refusal(added);
        assert_eq!("addressbook-not-found", err.code.name());
        assert_eq!("Addressbook `b1` not found", err.text);
        assert_eq!([text], *err.sources);

        let forbidden = json!({ "type": "forbidden" });
        let (added, sent) = add(vcard.as_bytes(), &[refused(forbidden)]);
        assert_eq!("permission-denied", refusal(added).code.name());
        assert_eq!(1, sent.len());
    }

    /// An update sends what the vCard changes and drops, the version given
    /// compared with or without its quotes.
    #[test]
    fn an_update_patches_the_card_it_read() {
        let vcard = VCARD
            .replace("Jane", "Zo\u{eb}")
            .replace("TEL:+33612345678\r\n", "");
        let version = format!("\"{}\"", etag(card("c1")));
        let reads = [
            get("ContactCard/get", json!([card("c1")]), json!([])),
            set("ContactCard/set", json!({ "updated": { "c1": null } })),
        ];
        let (updated, sent) = update(vcard.as_bytes(), Some(&version), &reads);
        assert!(updated.unwrap().notes.is_empty());
        let patch = &sent[1][0][1]["update"]["c1"];
        assert_eq!(json!("Zo\u{eb} Doe"), patch["name"]["full"]);
        assert_eq!(Some(&Value::Null), patch.get("phones"));
        assert!(patch.get("uid").is_none() && patch.get("addressBookIds").is_none());
    }

    #[test]
    fn a_stale_version_writes_nothing() {
        let read = || get("ContactCard/get", json!([card("c1")]), json!([]));
        let text = "Card `c1` changed on the JMAP server since it was read";

        let (updated, sent) = update(VCARD.as_bytes(), Some("stale"), &[read()]);
        let err = refusal(updated);
        assert_eq!(
            ("precondition-failed", text),
            (err.code.name(), err.text.as_str())
        );
        assert_eq!(1, sent.len());

        let (deleted, sent) = delete(Some("stale"), &[read()]);
        let err = refusal(deleted);
        assert_eq!(
            ("precondition-failed", text),
            (err.code.name(), err.text.as_str())
        );
        assert_eq!(1, sent.len());
    }

    /// The card gone between the read and the write is not found, the
    /// answer of the server its cause.
    #[test]
    fn a_write_the_server_refuses_as_not_found_is_a_card_not_found() {
        let read = || get("ContactCard/get", json!([card("c1")]), json!([]));
        let gone = |member: &str| {
            let refused = json!({ member: { "c1": { "type": "notFound" } } });
            set("ContactCard/set", refused)
        };

        let (updated, _) = update(VCARD.as_bytes(), None, &[read(), gone("notUpdated")]);
        let err = refusal(updated);
        assert_eq!("card-not-found", err.code.name());
        assert_eq!(["JMAP ContactCard update rejected: notFound"], *err.sources);

        let (deleted, _) = delete(None, &[read(), gone("notDestroyed")]);
        let err = refusal(deleted);
        assert_eq!("card-not-found", err.code.name());
        assert_eq!(
            ["JMAP ContactCard destroy rejected: notFound"],
            *err.sources
        );
    }

    /// A delete reads the address books of the card alone, or the card
    /// whole to compare its version.
    #[test]
    fn a_delete_reads_the_card_first() {
        let read = || get("ContactCard/get", json!([card("c1")]), json!([]));
        let done = || set("ContactCard/set", json!({ "destroyed": ["c1"] }));

        let (deleted, sent) = delete(None, &[read(), done()]);
        assert!(deleted.is_ok());
        assert_eq!(json!(["addressBookIds"]), sent[0][0][1]["properties"]);
        assert_eq!(json!(["c1"]), sent[1][0][1]["destroy"]);

        let version = etag(card("c1"));
        let (deleted, sent) = delete(Some(&version), &[read(), done()]);
        assert!(deleted.is_ok());
        assert!(sent[0][0][1].get("properties").is_none());
    }
}
