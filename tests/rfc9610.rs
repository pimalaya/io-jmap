//! # RFC 9610 tests
//!
//! JMAP for Contacts: the coroutines on a scripted host, and the
//! conversions of a contact card.

extern crate alloc;

mod scripted;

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
}
