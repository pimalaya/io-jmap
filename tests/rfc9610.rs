//! # RFC 9610 tests
//!
//! JMAP for Contacts: the coroutines on a scripted host, and the
//! conversions of a contact card.

extern crate alloc;

mod scripted;

mod address_book_set {
    use alloc::string::ToString;

    use io_jmap::rfc9610::address_book::set::{JmapAddressBookSetItemError, JmapAddressBookUpdate};
    use serde_json::{from_value, json};

    #[test]
    fn update_clears_a_nullable_property() {
        let patch = JmapAddressBookUpdate {
            description: Some(None),
            share_with: Some(None),
            ..Default::default()
        };

        assert_eq!(
            serde_json::to_value(patch).unwrap(),
            json!({ "description": null, "shareWith": null })
        );
    }

    #[test]
    fn a_refusal_reads_as_its_type_and_description() {
        let refused: JmapAddressBookSetItemError = from_value(json!({
            "type": "addressBookHasContents",
            "description": "d",
        }))
        .unwrap();

        assert!(matches!(
            refused,
            JmapAddressBookSetItemError::AddressBookHasContents { .. }
        ));
        assert_eq!(refused.to_string(), "JMAP addressBookHasContents: d");
    }

    #[test]
    fn an_unmodelled_error_keeps_its_type_and_description() {
        let refused: JmapAddressBookSetItemError =
            from_value(json!({ "type": "overQuota", "description": "d" })).unwrap();

        assert!(matches!(
            &refused,
            JmapAddressBookSetItemError::Other { type_name, .. } if type_name == "overQuota"
        ));
        assert_eq!(refused.to_string(), "JMAP overQuota: d");
    }
}

mod contact_card_copy {
    use alloc::{collections::BTreeMap, string::ToString, vec};

    use io_free::io::Io;
    use io_http::coroutine::Http;
    use io_jmap::{rfc8620::session::JmapSession, rfc9610::contact_card::copy::*};
    use secrecy::SecretString;

    use crate::scripted::*;

    const IO: Io<Http> = Io::new();

    #[test]
    fn refusal_without_new_state_returns_ok() {
        let session: JmapSession = serde_json::from_value(serde_json::json!({
            "username": "",
            "accounts": {},
            "primaryAccounts": { "urn:ietf:params:jmap:contacts": "a1" },
            "capabilities": {},
            "apiUrl": "https://api.example.com/jmap/",
            "downloadUrl": "",
            "uploadUrl": "",
            "eventSourceUrl": "",
            "state": "",
        }))
        .unwrap();
        let copy = JmapContactCardCopyArgs {
            id: "k1".to_string(),
            address_book_ids: BTreeMap::from([("b1".to_string(), true)]),
        };
        let cards = BTreeMap::from([("c1".to_string(), copy)]);
        let auth = SecretString::from("Bearer t");
        let coroutine = jmap_contact_card_copy(IO, &session, &auth, "a0", cards);

        let body = br#"{
            "methodResponses": [["ContactCard/copy", {
                "fromAccountId": "a0", "accountId": "a1",
                "notCreated": {"c1": {"type": "notFound"}}
            }, "c0"]],
            "sessionState": "s1"
        }"#;
        let out = script(coroutine, vec![ok(body)]).output.unwrap();

        assert_eq!(out.new_state, "");
        assert!(matches!(
            out.not_created["c1"],
            JmapContactCardCopyItemError::NotFound { .. }
        ));
    }

    #[test]
    fn already_exists_keeps_the_id_the_server_names() {
        let refused: JmapContactCardCopyItemError = serde_json::from_value(serde_json::json!({
            "type": "alreadyExists",
            "existingId": "K1",
            "description": "d",
        }))
        .unwrap();

        assert!(matches!(
            &refused,
            JmapContactCardCopyItemError::AlreadyExists { existing_id, .. } if existing_id == "K1"
        ));
        assert_eq!(
            refused.to_string(),
            "JMAP alreadyExists (existing id K1): d"
        );
    }

    #[test]
    fn an_unmodelled_error_keeps_its_type_and_description() {
        let refused: JmapContactCardCopyItemError =
            serde_json::from_value(serde_json::json!({ "type": "forbidden", "description": "d" }))
                .unwrap();

        assert!(matches!(
            &refused,
            JmapContactCardCopyItemError::Other { type_name, .. } if type_name == "forbidden"
        ));
        assert_eq!(refused.to_string(), "JMAP forbidden: d");
    }
}

#[cfg(feature = "vcard")]
mod contact_card_vcard {
    #[cfg(feature = "client")]
    use core::error::Error;

    use alloc::string::ToString;

    use io_jmap::rfc9610::contact_card::JmapContactCard;
    #[cfg(feature = "client")]
    use serde_json::Value;
    use serde_json::json;

    const VCARD: &str = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:abc\r\nFN:Jane Doe\r\nEMAIL:jane@example.com\r\nTEL:+33612345678\r\nEND:VCARD\r\n";

    #[test]
    fn vcard_to_jscontact_maps_core_properties() {
        let card = JmapContactCard::from_vcard(VCARD).unwrap();

        assert_eq!(card.id, None);
        assert!(card.address_book_ids.is_empty());
        let card = card.card;
        assert_eq!(
            card.get("uid").and_then(|uid| uid.as_str()),
            Some("abc"),
            "{card:?}"
        );
        assert!(card.contains_key("name"), "{card:?}");
        assert!(card.contains_key("emails"), "{card:?}");
        assert!(card.contains_key("phones"), "{card:?}");
    }

    #[test]
    fn jscontact_to_vcard_round_trips() {
        let card = JmapContactCard::from_vcard(VCARD).unwrap();
        let vcard = card.to_vcard();

        assert!(vcard.contains("FN:Jane Doe"), "{vcard}");
        assert!(vcard.contains("UID:abc"), "{vcard}");
        assert!(vcard.contains("jane@example.com"), "{vcard}");
    }

    #[test]
    fn jmap_envelope_stays_out_of_the_vcard() {
        let card: JmapContactCard = serde_json::from_value(json!({
            "id": "k1",
            "addressBookIds": { "b1": true },
            "@type": "Card",
            "version": "1.0",
            "uid": "urn:uuid:1",
            "name": { "full": "Jane 1" },
        }))
        .unwrap();

        assert_eq!(
            card.to_vcard(),
            "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Jane 1\r\nUID:urn:uuid:1\r\nEND:VCARD\r\n"
        );
    }

    #[cfg(feature = "client")]
    #[test]
    fn invalid_vcard_is_refused() {
        let err = JmapContactCard::from_vcard("not a vcard").unwrap_err();
        assert_eq!(err.to_string(), "Invalid vCard");
        assert!(err.source().is_some(), "{err:?}");

        let err = JmapContactCard::update_from_vcard(VCARD, Some("")).unwrap_err();
        assert_eq!(err.to_string(), "Invalid vCard");
        assert!(err.source().is_some(), "{err:?}");
    }

    #[cfg(feature = "client")]
    #[test]
    fn patch_without_base_carries_every_property() {
        let patch = JmapContactCard::update_from_vcard(VCARD, None).unwrap().0;

        assert!(patch.contains_key("name"), "{patch:?}");
        assert!(patch.contains_key("emails"), "{patch:?}");
        assert!(!patch.contains_key("id"), "{patch:?}");
        assert!(!patch.contains_key("addressBookIds"), "{patch:?}");
    }

    #[cfg(feature = "client")]
    #[test]
    fn patch_against_base_keeps_only_changes() {
        let edited = VCARD.replace("Jane Doe", "Jane Smith");
        let patch = JmapContactCard::update_from_vcard(&edited, Some(VCARD))
            .unwrap()
            .0;

        assert!(patch.contains_key("name"), "{patch:?}");
        assert!(!patch.contains_key("emails"), "{patch:?}");
        assert!(!patch.contains_key("phones"), "{patch:?}");
        assert!(!patch.contains_key("uid"), "{patch:?}");
    }

    #[cfg(feature = "client")]
    #[test]
    fn patch_nulls_removed_properties() {
        let edited = VCARD.replace("TEL:+33612345678\r\n", "");
        let patch = JmapContactCard::update_from_vcard(&edited, Some(VCARD))
            .unwrap()
            .0;

        assert_eq!(patch.get("phones"), Some(&Value::Null));
        assert!(!patch.contains_key("uid"), "{patch:?}");
    }

    #[cfg(feature = "client")]
    #[test]
    fn patch_never_nulls_the_uid() {
        let edited = VCARD.replace("UID:abc\r\n", "");
        let patch = JmapContactCard::update_from_vcard(&edited, Some(VCARD))
            .unwrap()
            .0;

        assert!(patch.is_empty(), "{patch:?}");
    }

    #[test]
    fn middle_name_rides_given2_and_round_trips() {
        // NOTE: RFC 9553 carries the middle name as the given2 component
        // kind; folding it into given (or dropping it) would destroy N's
        // third component through every JMAP round-trip.
        let vcard = "BEGIN:VCARD\r\nVERSION:4.0\r\nUID:abc\r\nN:BB;Aa;g;;\r\nEND:VCARD\r\n";
        let card = JmapContactCard::from_vcard(vcard).unwrap();

        let components = card
            .card
            .get("name")
            .and_then(|name| name.get("components"))
            .and_then(|components| components.as_array())
            .expect("name components");
        let given2 = components.iter().any(|component| {
            component.get("kind").and_then(|kind| kind.as_str()) == Some("given2")
                && component.get("value").and_then(|value| value.as_str()) == Some("g")
        });
        assert!(given2, "{card:?}");

        let round = card.to_vcard();
        assert!(round.contains("N:BB;Aa;g;;"), "{round}");
    }

    #[test]
    fn name_components_without_full_mint_no_display_name() {
        // NOTE: a card with name components but no name.full converts
        // without an FN, never minting a display name into the record.
        let card: JmapContactCard = serde_json::from_value(json!({
            "@type": "Card",
            "version": "1.0",
            "uid": "abc",
            "name": {
                "components": [
                    { "kind": "given", "value": "Jane" },
                    { "kind": "surname", "value": "Doe" },
                ],
            },
        }))
        .unwrap();

        let vcard = card.to_vcard();

        assert!(!vcard.contains("FN"), "{vcard}");
        assert!(vcard.contains("Jane"), "{vcard}");
    }
}
