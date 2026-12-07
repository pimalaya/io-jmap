//! # vCard conversion
//!
//! Converts a ContactCard's JSContact Card (RFC 9553) to and from a vCard
//! following the RFC 9555 mapping, through vcard-rs.
//!
//! The conversion is lossless both ways, the members and properties with no
//! counterpart riding the vCardProps and JSPROP escape hatches. FN maps from
//! `name.full` alone, never composed from the name components.

use core::{error::Error, fmt};

#[cfg(feature = "client")]
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};

#[cfg(feature = "client")]
use serde_json::Map;
use serde_json::Value;
use vcard::{
    tree::{cst::VcardCst, error::VcardParseError},
    vcard::Vcard,
};

use crate::rfc9610::contact_card::JmapContactCard;
#[cfg(feature = "client")]
use crate::rfc9610::contact_card::set::JmapContactCardPatch;

impl JmapContactCard {
    /// Converts the card's JSContact properties to a vCard 4.0 document.
    ///
    /// The JMAP `id` and `addressBookIds` are not part of the card, and stay
    /// out of the document.
    pub fn to_vcard(&self) -> String {
        let card = Value::Object(self.card.clone());

        match Vcard::from_jscontact(&card) {
            Ok(vcard) => vcard.to_string(),
            Err(_) => unreachable!("an object root always converts"),
        }
    }

    /// Converts a vCard to a card with no id and no address book, the shape
    /// a `ContactCard/set` create takes once given its `addressBookIds`.
    pub fn from_vcard(vcard: &str) -> Result<Self, JmapContactCardVcardError> {
        let cst = VcardCst::parse(vcard).map_err(JmapContactCardVcardError::Parse)?;

        match cst.decode().to_jscontact() {
            Value::Object(card) => Ok(Self {
                card,
                ..Default::default()
            }),
            _ => Err(JmapContactCardVcardError::NotCard),
        }
    }

    /// Converts an edited vCard to the `ContactCard/set` update patch against
    /// its base, the vCard last synced (RFC 8620 §5.3).
    ///
    /// Each property differing goes whole, a removed one as a null, except the
    /// `uid` RFC 9610 §3 groups cards on. Without a base, every property goes,
    /// which cannot clear the server-side ones the edited vCard lost track of.
    #[cfg(feature = "client")]
    pub fn update_from_vcard(
        vcard: &str,
        base_vcard: Option<&str>,
    ) -> Result<JmapContactCardPatch, JmapContactCardVcardError> {
        let card = Self::from_vcard(vcard)?.card;
        let mut patch = match base_vcard {
            Some(base) => diff(card, &Self::from_vcard(base)?.card),
            None => card.into_iter().collect(),
        };

        // NOTE: the JMAP envelope is not part of the JSContact payload, and
        // addressBookIds in particular must survive the update.
        patch.remove("id");
        patch.remove("addressBookIds");

        Ok(JmapContactCardPatch(patch))
    }
}

/// A vCard that cannot become a ContactCard.
#[derive(Debug)]
pub enum JmapContactCardVcardError {
    /// The vCard does not parse.
    Parse(VcardParseError),
    /// The conversion produced no JSContact Card object.
    NotCard,
}

impl fmt::Display for JmapContactCardVcardError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse(..) => f.write_str("Invalid vCard"),
            Self::NotCard => f.write_str("JSContact conversion did not produce a card object"),
        }
    }
}

impl Error for JmapContactCardVcardError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Parse(err) => Some(err),
            _ => None,
        }
    }
}

/// The top-level members of `card` differing from `base`, and a null for
/// each one `base` holds that `card` lost, `uid` aside.
#[cfg(feature = "client")]
fn diff(card: Map<String, Value>, base: &Map<String, Value>) -> BTreeMap<String, Value> {
    let mut patch = BTreeMap::new();

    for key in base.keys() {
        if !card.contains_key(key) && key != "uid" {
            patch.insert(key.clone(), Value::Null);
        }
    }

    for (key, value) in card {
        if base.get(&key) != Some(&value) {
            patch.insert(key, value);
        }
    }

    patch
}
