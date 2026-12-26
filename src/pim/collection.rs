//! # Collections and items
//!
//! What a domain of the binding serving collections of items (address
//! books and their cards, calendars and their events) needs of JMAP
//! whatever its objects: the wording
//! and the code of a refused write, the right to create a collection, the
//! version of an item and the window of a query.
//!
//! The texts keep what the server said as it said it: a host printing one
//! on a terminal makes it safe itself.

use alloc::{
    format,
    string::{String, ToString},
};

use io_pim::error::{PimError, PimErrorCode};
use serde::Serialize;

use crate::{
    pim::JmapPimConfig,
    rfc8620::{error::JmapSetItemError, session::JmapSession},
};

/// The client id of the one object a create names.
pub(crate) const CREATE_ID: &str = "c0";

/// The refusal of a write, worded `<what> rejected`, the SetError type,
/// the properties it names, then its description without its trailing
/// dots; coded by its type (RFC 8620 section 5.3), `notFound` under
/// `not_found`.
pub(crate) fn rejected(
    what: &str,
    err: &impl JmapSetItemError,
    not_found: PimErrorCode,
) -> PimError {
    let kind = match err.type_name() {
        "" => "unknown",
        kind => kind,
    };
    let code = match kind {
        "notFound" => not_found,
        _ => JmapPimConfig::set_error_code(err),
    };
    let mut text = format!("{what} rejected: {kind}");

    if !err.properties().is_empty() {
        text.push_str(&format!(" (`{}`)", err.properties().join("`, `")));
    }

    if let Some(description) = err.description() {
        text.push_str(": ");
        text.push_str(description.trim_end_matches(['.', '\n']));
    }

    PimError::new(code, text)
}

/// Whether the account `session` addresses for `capability` may create a
/// collection, as the `member` of its capability states, `None` when it
/// states nothing.
pub(crate) fn may_create(session: &JmapSession, capability: &str, member: &str) -> Option<bool> {
    let account = session.account_for(capability).ok()?;
    let capabilities = &session.accounts.get(account)?.account_capabilities;
    capabilities.get(capability)?.get(member)?.as_bool()
}

/// The version of a JMAP object, which carries none of its own: the
/// BLAKE3 digest of its JSON, in hex.
///
/// The maps of serde_json are sorted by key, so the order the server sent
/// the members in is no change, and BLAKE3 is a fixed function, so a
/// version one build printed matches in another.
pub(crate) fn version(object: &impl Serialize) -> Option<String> {
    let json = serde_json::to_string(object).ok()?;
    Some(blake3::hash(json.as_bytes()).to_hex().to_string())
}

/// The position and the limit of the next query of a listing of the
/// `take` after the first `skip`, `held` of them held already: from where
/// the last query stopped, no more than the window has left nor than the
/// session's `maxObjectsInGet`, `max_get`, allows.
pub(crate) fn query_window(
    skip: usize,
    take: Option<usize>,
    max_get: Option<u64>,
    held: usize,
) -> (u64, Option<u64>) {
    let left = take.map(|take| take.saturating_sub(held) as u64);
    let limit = match (left, max_get) {
        (Some(left), Some(max)) => Some(left.min(max)),
        (left, max) => left.or(max),
    };

    (skip.saturating_add(held) as u64, limit)
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use io_pim::error::PimErrorCode;
    use serde_json::json;

    use crate::{
        pim::collection::*,
        rfc9610::{
            address_book::set::JmapAddressBookSetItemError,
            contact_card::{JmapContactCard, set::JmapContactCardSetItemError},
        },
    };

    fn card_refusal(err: serde_json::Value) -> (&'static str, String) {
        let err: JmapContactCardSetItemError = serde_json::from_value(err).unwrap();
        let err = rejected("JMAP write", &err, PimErrorCode::CardNotFound);
        assert!(err.sources.is_empty());
        (err.code.name(), err.text)
    }

    /// A refusal carries its type, the properties, then the description
    /// without its dots, as the server wrote it, coded by the type alone.
    #[test]
    fn a_refusal_is_worded_whole_and_coded_by_its_type() {
        let cases = [
            (
                json!({ "type": "forbidden", "description": "Read only.\n" }),
                "permission-denied",
                "JMAP write rejected: forbidden: Read only",
            ),
            (
                json!({ "type": "notFound" }),
                "card-not-found",
                "JMAP write rejected: notFound",
            ),
            (
                json!({ "type": "overQuota" }),
                "quota-exceeded",
                "JMAP write rejected: overQuota",
            ),
            (
                json!({ "type": "rateLimit" }),
                "rate-limited",
                "JMAP write rejected: rateLimit",
            ),
            (
                json!({ "type": "invalidProperties", "properties": ["name", "uid"] }),
                "backend",
                "JMAP write rejected: invalidProperties (`name`, `uid`)",
            ),
            (
                json!({ "type": "tooLarge", "description": "\u{1b}[31mBig" }),
                "backend",
                "JMAP write rejected: tooLarge: \u{1b}[31mBig",
            ),
            (
                json!({ "type": "" }),
                "backend",
                "JMAP write rejected: unknown",
            ),
        ];

        for (err, code, text) in cases {
            assert_eq!((code, String::from(text)), card_refusal(err));
        }
    }

    /// The set names what its `notFound` found missing.
    #[test]
    fn a_not_found_is_coded_by_the_set() {
        let err = json!({ "type": "notFound" });
        let err: JmapAddressBookSetItemError = serde_json::from_value(err).unwrap();
        let err = rejected("JMAP write", &err, PimErrorCode::AddressbookNotFound);
        assert_eq!("addressbook-not-found", err.code.name());
    }

    /// The digest is b3sum's of the JSON, its keys sorted whatever order
    /// the server sent them in, so a version saved from Cardamum 1.0.0
    /// still matches: a dependency turning the `preserve_order` of
    /// serde_json on would break it.
    #[test]
    fn a_version_is_the_digest_cardamum_1_0_0_prints() {
        let card =
            |json: serde_json::Value| -> JmapContactCard { serde_json::from_value(json).unwrap() };

        let small = card(json!({
            "version": "1.0",
            "uid": "abc",
            "name": { "full": "Jane Doe" },
            "@type": "Card",
            "addressBookIds": { "b1": true },
            "id": "c1",
        }));
        let text = r#"{"id":"c1","addressBookIds":{"b1":true},"@type":"Card","name":{"full":"Jane Doe"},"uid":"abc","version":"1.0"}"#;
        assert_eq!(text, serde_json::to_string(&small).unwrap());
        let digest = "b610e5e0c6b2c3165e74896ddb4dc4d5df9069443cebec18b846061b8959f112";
        assert_eq!(Some(digest), version(&small).as_deref());

        let answered = card(json!({
            "@type": "Card",
            "version": "1.0",
            "id": "cc1",
            "uid": "fixed",
            "addressBookIds": { "ab1": true },
            "name": { "full": "Zo\u{eb} \u{65e5}\u{672c} \u{1f600}" },
            "emails": { "e1": { "address": "fixed@example.org", "contexts": { "work": true } } },
            "phones": { "p1": { "number": "+33600000001" } },
            "organizations": { "o1": { "name": "Acme" } },
            "titles": { "t1": { "name": "Engineer" } },
            "notes": { "n1": { "note": "A note, with a comma" } },
            "created": "2026-01-02T03:04:05Z",
            "updated": "2026-01-02T03:04:06Z",
            "example.org:custom": { "kept": true },
        }));
        let digest = "4f033a88e69f94600f1585436d576a35062488ba6ffe5bb0962ca32848d88894";
        assert_eq!(Some(digest), version(&answered).as_deref());
    }

    /// A query asks what the window has left, `maxObjectsInGet` at most,
    /// from where the last one stopped; without a window, it asks that
    /// limit alone.
    #[test]
    fn a_query_window_is_bounded_by_what_is_left_and_the_server() {
        assert_eq!((0, Some(11)), query_window(0, Some(11), None, 0));
        assert_eq!((20, Some(11)), query_window(20, Some(11), Some(500), 0));
        assert_eq!((0, Some(5)), query_window(0, Some(11), Some(5), 0));
        assert_eq!((30, Some(1)), query_window(20, Some(11), Some(5), 10));
        assert_eq!((5, Some(5)), query_window(0, None, Some(5), 5));
        assert_eq!((0, None), query_window(0, None, None, 0));
    }
}
