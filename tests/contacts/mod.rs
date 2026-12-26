//! # io-pim contact flow
//!
//! The contact capabilities of [`JmapPimConfig`] through an endpoint, in an
//! address book the flow creates then deletes, or in the default one of an
//! account that may not create any:
//!
//! ```text
//! ADDRESSBOOK LIST, CREATE, UPDATE, LIST
//!   → CARD ADD (x3), CARD LIST whole, then page by page
//!   → CARD GET, UPDATE, UPDATE stale (refused), UPDATE gated
//!   → CARD ADD with a property JSContact has no place for (refused, by
//!     Stalwart and Fastmail alike)
//!   → CARD DELETE stale (refused), DELETE gated, GET (not found)
//!   → ADDRESSBOOK DELETE, then its cards (not found)
//! ```
//!
//! What a run creates is removed on the failing path too.

use std::{
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    time::{SystemTime, UNIX_EPOCH},
};

use io_jmap::rfc9610::JMAP_CONTACTS_CAPABILITY;
use io_pim::{
    collection::{
        PimCollectionCreateParams, PimCollectionDeleteParams, PimCollectionListParams,
        PimCollectionUpdateParams, PimItem, PimItemAddParams, PimItemDeleteParams,
        PimItemGetParams, PimItemListParams, PimItemUpdateParams,
    },
    error::{PimError, PimErrorCode},
    run::PimRun,
};

use crate::{App, Backends};

/// What the account behind the server is known to allow.
#[derive(Clone, Copy, Debug)]
pub struct Allows {
    /// Whether the credential must reach the contacts: the flow is skipped
    /// without them otherwise.
    pub contacts: bool,
    /// Whether it may create an address book.
    pub addressbooks: bool,
}

/// An application holding one account, and what a run created in it.
struct Live {
    app: App<'static>,
    backends: Backends,
    book: Option<String>,
    cards: Vec<(String, String)>,
}

/// Every contact capability on the account of `backends`.
pub fn contacts(app: App<'static>, backends: Backends, allows: Allows) {
    let mut live = Live {
        app,
        backends,
        book: None,
        cards: Vec::new(),
    };

    let flow = catch_unwind(AssertUnwindSafe(|| live.flow(allows)));
    live.cleanup();
    live.app.close(&mut live.backends).unwrap();

    if let Err(panic) = flow {
        resume_unwind(panic);
    }
}

impl Live {
    fn flow(&mut self, allows: Allows) {
        let books = self
            .app
            .addressbook_list(&mut self.backends, &PimCollectionListParams);
        let books = match books {
            Ok(books) => books.collections,
            Err(err) if !allows.contacts && chain(&err).contains(JMAP_CONTACTS_CAPABILITY) => {
                eprintln!("contacts skipped: {}", chain(&err));
                return;
            }
            Err(err) => panic!("ADDRESSBOOK LIST: {}", chain(&err)),
        };

        if allows.addressbooks {
            let book = self.addressbook();
            self.cards(&book, true);
            self.addressbook_delete(&book);
            return;
        }

        let params = PimCollectionCreateParams {
            id: None,
            name: "io-jmap pim refused",
            description: None,
            color: None,
        };
        let created = self.app.addressbook_create(&mut self.backends, &params);
        if let Ok(created) = &created {
            self.book = Some(created.id.clone());
        }
        assert_code(created, PimErrorCode::PermissionDenied, "CREATE refused");

        let default = books.iter().find(|book| book.default);
        let book = default.or(books.first()).expect("no address book");
        self.cards(&book.id, false);
    }

    /// Creates an address book, then updates it.
    fn addressbook(&mut self) -> String {
        let name = format!("io-jmap pim {}", timestamp());
        let params = PimCollectionCreateParams {
            id: None,
            name: &name,
            description: Some("Created by a test"),
            color: None,
        };
        let created = self.app.addressbook_create(&mut self.backends, &params);
        let created = created.unwrap_or_else(|err| panic!("ADDRESSBOOK CREATE: {}", chain(&err)));
        self.book = Some(created.id.clone());

        let name = format!("{name} renamed");
        let params = PimCollectionUpdateParams {
            id: &created.id,
            name: Some(&name),
            description: Some(None),
            color: None,
        };
        let updated = self.app.addressbook_update(&mut self.backends, &params);
        updated.unwrap_or_else(|err| panic!("ADDRESSBOOK UPDATE: {}", chain(&err)));

        let listed = self
            .app
            .addressbook_list(&mut self.backends, &PimCollectionListParams);
        let listed = listed.unwrap_or_else(|err| panic!("ADDRESSBOOK LIST: {}", chain(&err)));
        let book = listed.collections.iter().find(|book| book.id == created.id);
        let book = book.expect("the address book created is not listed");
        assert_eq!(
            (name.as_str(), None),
            (book.name.as_str(), book.description.as_deref())
        );
        created.id
    }

    /// Deletes the address book, which then holds nothing to list.
    fn addressbook_delete(&mut self, id: &str) {
        let params = PimCollectionDeleteParams { id };
        let deleted = self.app.addressbook_delete(&mut self.backends, &params);
        deleted.unwrap_or_else(|err| panic!("ADDRESSBOOK DELETE: {}", chain(&err)));
        self.book = None;

        let again = self.app.addressbook_delete(&mut self.backends, &params);
        assert_code(again, PimErrorCode::AddressbookNotFound, "DELETE again");

        let params = PimItemListParams {
            collection: id,
            skip: 0,
            take: None,
        };
        let listed = self.app.card_list(&mut self.backends, &params);
        assert_code(listed, PimErrorCode::AddressbookNotFound, "LIST deleted");
    }

    /// Every card capability in `book`, which holds the cards of the run
    /// alone when it is `own`.
    fn cards(&mut self, book: &str, own: bool) {
        let ts = timestamp();
        let names = [0, 1, 2].map(|n| format!("io-jmap pim {ts} {n}"));
        let ids = names.each_ref().map(|name| {
            let added = self.add(book, &vcard(name, "EMAIL:pim@example.org\r\n"));
            added.unwrap_or_else(|err| panic!("CARD ADD: {}", chain(&err)))
        });

        let (whole, more) = self.list(book, 0, None);
        assert!(!more);
        let listed = Vec::from_iter(whole.iter().map(|card| card.id.as_str()));
        assert!(
            ids.iter().all(|id| listed.contains(&id.as_str())),
            "{listed:?}"
        );

        let (first, more) = self.list(book, 0, Some(2));
        assert_eq!((2, true), (first.len(), more));

        if own {
            let (last, more) = self.list(book, 2, Some(2));
            assert_eq!((1, false), (last.len(), more));
            let paged = Vec::from_iter(first.into_iter().chain(last));
            assert_eq!(whole, paged);
        }

        let id = ids[0].as_str();
        let read = self.get(book, id);
        let read = read.unwrap_or_else(|err| panic!("CARD GET: {}", chain(&err)));
        let contents = String::from_utf8(read.contents.expect("contents")).unwrap();
        assert!(contents.contains(&names[0]), "{contents}");
        let stale = read.etag.expect("etag");
        assert_eq!(stale, self.get(book, id).unwrap().etag.expect("etag"));

        let renamed = contents.replace(&names[0], "io-jmap pim renamed");
        let renamed = renamed.replace("pim@example.org", "renamed@example.org");
        let updated = self.update(book, id, &renamed, None);
        updated.unwrap_or_else(|err| panic!("CARD UPDATE: {}", chain(&err)));
        let refused = self.update(book, id, &contents, Some(&stale));
        assert_code(refused, PimErrorCode::PreconditionFailed, "UPDATE stale");

        let read = self.get(book, id).expect("CARD GET after the update");
        let current = String::from_utf8(read.contents.expect("contents")).unwrap();
        assert!(current.contains("io-jmap pim renamed"), "{current}");
        assert!(current.contains("renamed@example.org"), "{current}");
        let etag = read.etag.expect("etag");
        let again = current.replace("renamed@", "again@");
        let updated = self.update(book, id, &again, Some(&etag));
        updated.unwrap_or_else(|err| panic!("CARD UPDATE gated: {}", chain(&err)));

        let name = format!("io-jmap pim {ts} x");
        let added = self.add(book, &vcard(&name, "X-IO-JMAP:lost\r\n"));
        let err = added.expect_err("ADD of an unmapped property");
        let text = chain(&err);
        assert!(text.contains("the card carries X-IO-JMAP"), "{text}");

        let refused = self.delete(book, id, Some(&etag));
        assert_code(refused, PimErrorCode::PreconditionFailed, "DELETE stale");
        let etag = self.get(book, id).expect("CARD GET").etag;
        let deleted = self.delete(book, id, etag.as_deref());
        deleted.unwrap_or_else(|err| panic!("CARD DELETE: {}", chain(&err)));
        assert_code(
            self.get(book, id),
            PimErrorCode::CardNotFound,
            "GET deleted",
        );

        for id in &ids[1..] {
            let deleted = self.delete(book, id, None);
            deleted.unwrap_or_else(|err| panic!("CARD DELETE: {}", chain(&err)));
        }
    }

    /// Adds `vcard` to `book`, kept for the teardown.
    fn add(&mut self, book: &str, vcard: &str) -> Result<String, PimError> {
        let params = PimItemAddParams {
            collection: book,
            contents: vcard.as_bytes(),
        };
        let added = self.app.card_add(&mut self.backends, &params)?;
        self.cards.push((book.into(), added.id.clone()));
        Ok(added.id)
    }

    /// The cards of `book` past `skip`, `take` at most, and whether others
    /// follow; none unreadable.
    fn list(&mut self, book: &str, skip: usize, take: Option<usize>) -> (Vec<PimItem>, bool) {
        let params = PimItemListParams {
            collection: book,
            skip,
            take,
        };
        let listed = self.app.card_list(&mut self.backends, &params);
        let listed = listed.unwrap_or_else(|err| panic!("CARD LIST: {}", chain(&err)));
        assert!(listed.errors.is_empty(), "{:?}", listed.errors);
        (listed.items, listed.more)
    }

    fn get(&mut self, book: &str, id: &str) -> Result<PimItem, PimError> {
        let params = PimItemGetParams {
            collection: book,
            id,
        };
        Ok(self.app.card_get(&mut self.backends, &params)?.item)
    }

    fn update(
        &mut self,
        book: &str,
        id: &str,
        vcard: &str,
        if_match: Option<&str>,
    ) -> Result<(), PimError> {
        let params = PimItemUpdateParams {
            collection: book,
            id,
            contents: vcard.as_bytes(),
            if_match,
            read: None,
        };
        self.app.card_update(&mut self.backends, &params)?;
        Ok(())
    }

    fn delete(&mut self, book: &str, id: &str, if_match: Option<&str>) -> Result<(), PimError> {
        let params = PimItemDeleteParams {
            collection: book,
            id,
            if_match,
        };
        self.app.card_delete(&mut self.backends, &params)?;
        Ok(())
    }

    /// Removes what the run left, naming what it could not.
    fn cleanup(&mut self) {
        for (book, id) in std::mem::take(&mut self.cards) {
            match self.delete(&book, &id, None) {
                Err(err) if !matches!(err.code, PimErrorCode::CardNotFound) => {
                    eprintln!("card {id} left: {}", chain(&err));
                }
                _ => {}
            }
        }

        if let Some(id) = self.book.take() {
            let params = PimCollectionDeleteParams { id: &id };
            let deleted = self.app.addressbook_delete(&mut self.backends, &params);
            if let Err(err) = deleted {
                eprintln!("address book {id} left: {}", chain(&err));
            }
        }
    }
}

fn timestamp() -> u128 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    now.unwrap().as_nanos()
}

fn vcard(name: &str, lines: &str) -> String {
    let uid = name.replace(' ', "-");
    format!("BEGIN:VCARD\r\nVERSION:4.0\r\nUID:{uid}\r\nFN:{name}\r\n{lines}END:VCARD\r\n")
}

/// The error as a user reads it, outermost first.
fn chain(err: &PimError) -> String {
    let sources = err.sources.iter().map(String::as_str);
    let texts = [err.text.as_str()].into_iter().chain(sources);
    format!("{}: {}", err.code.name(), Vec::from_iter(texts).join(": "))
}

/// Asserts `result` failed under `code`.
fn assert_code<T>(result: Result<T, PimError>, code: PimErrorCode, what: &str) {
    match result {
        Ok(_) => panic!("{what}: expected {}", code.name()),
        Err(err) => assert_eq!(err.code.name(), code.name(), "{what}: {}", chain(&err)),
    }
}
