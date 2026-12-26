//! # CalendarEvent/set
//!
//! JMAP `CalendarEvent/set` coroutine (draft-ietf-jmap-calendars-27):
//! builds its own method call, `sendSchedulingMessages` being an argument
//! the generic [`jmap_set`] has no notion of, then decodes the response
//! through [`jmap_set_send`], the per-object errors as
//! [`JmapCalendarEventSetItemError`].
//!
//! An update is a PatchObject (RFC 8620 §5.3), so a full replacement is a
//! patch naming every top-level property, `null` for those to remove. A
//! patch reaching inside `recurrenceOverrides` lands in a PatchObject of
//! its own, where a `null` removes rather than sets: an override carrying
//! a `null` has to be sent whole, as the draft's patching section shows.
//!
//! # Example
//!
//! ```rust,no_run
//! use std::collections::BTreeMap;
//!
//! use io_jmap::{
//!     calendars::calendar_event::set::{
//!         JmapCalendarEventPatch, JmapCalendarEventSetArgs,
//!     },
//!     client::{JmapClientState, JmapRun},
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! # use io_net_std::view::NetView;
//! # use io_free::app;
//! # app! {
//! #     net: io_net_std;
//! #     env: io_env_std;
//! # }
//! # struct Config(std::sync::Arc<NetView>);
//! # impl AsRef<std::sync::Arc<NetView>> for Config {
//! #     fn as_ref(&self) -> &std::sync::Arc<NetView> {
//! #         &self.0
//! #     }
//! # }
//! # let config = Config(std::sync::Arc::new(NetView::default()));
//! let mut app = App::new(&config);
//! let mut state = JmapClientState::new(auth);
//! app.jmap_session_get(&mut state, &url).unwrap();
//! let title = ("title".into(), "Standup".into());
//! let patch = JmapCalendarEventPatch(BTreeMap::from([title]));
//! let args = JmapCalendarEventSetArgs {
//!     if_in_state: Some("s1".into()),
//!     update: Some(BTreeMap::from([("e1".into(), patch)])),
//!     ..Default::default()
//! };
//! let out = app.jmap_calendar_event_set(&mut state, args).unwrap();
//!
//! println!("new state {}", out.new_state);
//! ```

use core::{error::Error, fmt};

use alloc::{collections::BTreeMap, format, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{
    calendars::{JMAP_CALENDARS_CAPABILITY, calendar_event::JmapCalendarEvent},
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        error::{jmap_set_item_error, write_described, write_properties},
        send::jmap_request_one,
        session::{JmapSession, JmapSessionAccountError},
        set::*,
    },
};

/// Failure causes during a JMAP `CalendarEvent/set` flow.
#[derive(Debug)]
pub enum JmapCalendarEventSetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The method arguments could not be serialized.
    SerializeArgs(serde_json::Error),
    /// The inner generic set coroutine failed, a `stateMismatch` among
    /// its method errors.
    Set(JmapSetError),
}

impl fmt::Display for JmapCalendarEventSetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP CalendarEvent/set failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP CalendarEvent/set failed: serialize args"),
            Self::Set(..) => f.write_str("JMAP CalendarEvent/set failed"),
        }
    }
}

impl Error for JmapCalendarEventSetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::Set(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapCalendarEventSetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSetError> for JmapCalendarEventSetError {
    fn from(err: JmapSetError) -> Self {
        Self::Set(err)
    }
}

/// Per-object error returned in `CalendarEvent/set` responses.
///
/// NOTE: variants keep the struct shape even with a single field, the
/// internally-tagged serde representation of the wire object requires
/// it.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum JmapCalendarEventSetItemError {
    /// Standard set error (RFC 8620 §5.3): the change is not allowed, e.g.
    /// by the calendar's `myRights` or a `private` event of another user.
    Forbidden {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): the change would exceed the
    /// account's storage quota.
    OverQuota {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): the event is larger than the
    /// server takes.
    TooLarge {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): too many objects written
    /// lately, to try again later.
    RateLimit {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): target id not found.
    NotFound {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): patch could not be applied.
    InvalidPatch {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): would update an object already
    /// queued for destruction in the same request.
    WillDestroy {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Standard set error (RFC 8620 §5.3): one or more properties were
    /// invalid, e.g. a `method`, or `utcStart` beside `start`.
    InvalidProperties {
        /// Optional human-readable detail.
        description: Option<String>,
        /// The invalid property names.
        #[serde(default)]
        properties: Vec<String>,
    },
    /// Standard set error (RFC 8620 §5.3): tried to create or destroy a
    /// server-managed singleton.
    Singleton {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// Scheduling messages were asked for, but the server supports none of
    /// the methods available for at least one recipient.
    NoSupportedScheduleMethods {
        /// Optional human-readable detail.
        description: Option<String>,
    },
    /// A set error type this library does not model, kept as the server
    /// named it.
    #[serde(untagged)]
    Other {
        /// The error type, empty when the server named none.
        #[serde(rename = "type")]
        type_name: String,
        /// Optional human-readable detail.
        description: Option<String>,
    },
}

impl fmt::Display for JmapCalendarEventSetItemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Forbidden { description } => write_described(f, "forbidden", description),
            Self::OverQuota { description } => write_described(f, "overQuota", description),
            Self::TooLarge { description } => write_described(f, "tooLarge", description),
            Self::RateLimit { description } => write_described(f, "rateLimit", description),
            Self::NotFound { description } => write_described(f, "notFound", description),
            Self::InvalidPatch { description } => write_described(f, "invalidPatch", description),
            Self::WillDestroy { description } => write_described(f, "willDestroy", description),
            Self::InvalidProperties {
                description,
                properties,
            } => write_properties(f, description, properties),
            Self::Singleton { description } => write_described(f, "singleton", description),
            Self::NoSupportedScheduleMethods { description } => {
                write_described(f, "noSupportedScheduleMethods", description)
            }
            Self::Other {
                type_name,
                description,
            } => write_described(f, type_name, description),
        }
    }
}

jmap_set_item_error!(JmapCalendarEventSetItemError {
    Forbidden => "forbidden",
    OverQuota => "overQuota",
    TooLarge => "tooLarge",
    RateLimit => "rateLimit",
    NotFound => "notFound",
    InvalidPatch => "invalidPatch",
    WillDestroy => "willDestroy",
    InvalidProperties => "invalidProperties",
    Singleton => "singleton",
    NoSupportedScheduleMethods => "noSupportedScheduleMethods",
});

/// Patch object for `CalendarEvent/set` update requests (RFC 8620 §5.3):
/// JSON pointer paths mapped to their new values; a `null` value removes
/// the pointed property.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(transparent)]
pub struct JmapCalendarEventPatch(pub BTreeMap<String, serde_json::Value>);

impl JmapCalendarEventPatch {
    /// The patch from the JSCalendar members of `base` to those of `staged`,
    /// never nulling `uid`.
    ///
    /// Each top-level member differing goes whole, a removed one as a null.
    /// `recurrenceOverrides` goes per recurrence id, each override whole, an
    /// inner null being a removal (the draft's patching section). An override
    /// naming its recurrence id as its `start` does not differ from one naming
    /// no `start`, which means the same (RFC 8984 4.3.5).
    pub fn diff(staged: &Map<String, Value>, base: &Map<String, Value>) -> Self {
        const OVERRIDES: &str = "recurrenceOverrides";
        let mut patch = BTreeMap::new();

        for (key, value) in staged {
            if base.get(key) == Some(value) {
                continue;
            }
            if key == OVERRIDES
                && let (Value::Object(overrides), Some(Value::Object(held))) =
                    (value, base.get(key))
            {
                for (id, over) in overrides {
                    let same = |held: &Value| held == over || bare(id, held) == bare(id, over);
                    if !held.get(id).is_some_and(same) {
                        patch.insert(format!("{OVERRIDES}/{}", pointer(id)), over.clone());
                    }
                }
                for id in held.keys().filter(|id| !overrides.contains_key(*id)) {
                    patch.insert(format!("{OVERRIDES}/{}", pointer(id)), Value::Null);
                }
                continue;
            }
            patch.insert(key.clone(), value.clone());
        }

        for key in base.keys() {
            if !staged.contains_key(key) && key != "uid" {
                patch.insert(key.clone(), Value::Null);
            }
        }

        Self(patch)
    }
}

/// The members of an override but the `start` its recurrence id gives.
fn bare<'a>(id: &str, over: &'a Value) -> Option<Vec<(&'a String, &'a Value)>> {
    let given = |(key, value): &(&String, &Value)| *key == "start" && value.as_str() == Some(id);
    let members = over.as_object()?.iter();
    Some(members.filter(|member| !given(member)).collect())
}

/// Arguments for a `CalendarEvent/set` request.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JmapCalendarEventSetArgs {
    /// Optimistic concurrency token: the call is refused with
    /// `stateMismatch` and nothing changes unless the server's
    /// CalendarEvent state is still this one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub if_in_state: Option<String>,
    /// Objects to create (client ID → CalendarEvent, with its
    /// `calendarIds` and no server-set property).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub create: Option<BTreeMap<String, JmapCalendarEvent>>,
    /// Objects to update (CalendarEvent ID → patch object); a synthetic
    /// id of an expanded occurrence patches that occurrence's override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub update: Option<BTreeMap<String, JmapCalendarEventPatch>>,
    /// IDs of objects to destroy; a synthetic id of an expanded
    /// occurrence removes that occurrence alone.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub destroy: Option<Vec<String>>,
    /// Whether the server sends the iTIP messages the changes call for,
    /// to the participants when it is the event's origin, to the
    /// organizer otherwise; none when false (the draft's default).
    #[serde(skip_serializing_if = "is_false")]
    pub send_scheduling_messages: bool,
}

/// Successful output of [`jmap_calendar_event_set`].
#[derive(Clone, Debug)]
pub struct JmapCalendarEventSetOutput {
    /// The new server state after the call; empty when the server named
    /// none.
    pub new_state: String,
    /// The created events, keyed by client id, carrying the properties
    /// the server set (the id among them).
    pub created: BTreeMap<String, JmapCalendarEvent>,
    /// The updated events, keyed by id, carrying the properties the
    /// server changed beyond the patch when it says so.
    pub updated: BTreeMap<String, Option<JmapCalendarEvent>>,
    /// Ids of the destroyed objects.
    pub destroyed: Vec<String>,
    /// The failed creates, keyed by client id.
    pub not_created: BTreeMap<String, JmapCalendarEventSetItemError>,
    /// The failed updates, keyed by id.
    pub not_updated: BTreeMap<String, JmapCalendarEventSetItemError>,
    /// The failed destroys, keyed by id.
    pub not_destroyed: BTreeMap<String, JmapCalendarEventSetItemError>,
}

/// Creates, updates and destroys calendar events (`CalendarEvent/set`).
pub async fn jmap_calendar_event_set<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    args: JmapCalendarEventSetArgs,
) -> Result<JmapCalendarEventSetOutput, JmapCalendarEventSetError> {
    let account_id = String::from(session.account_for(JMAP_CALENDARS_CAPABILITY)?);
    let using = vec![
        JMAP_CORE_CAPABILITY.into(),
        JMAP_CALENDARS_CAPABILITY.into(),
    ];
    let args = CalendarEventSetRequest { account_id, args };
    let request = jmap_request_one("CalendarEvent/set", using, &args)
        .map_err(JmapCalendarEventSetError::SerializeArgs)?;

    let JmapSetOutput {
        new_state,
        created,
        updated,
        destroyed,
        not_created,
        not_updated,
        not_destroyed,
    } = jmap_set_send(io, http_auth, &session.api_url, &request).await?;

    let parse = |map: BTreeMap<String, serde_json::Value>| {
        map.into_iter()
            .map(|(k, v)| {
                let e = serde_json::from_value(v).unwrap_or(JmapCalendarEventSetItemError::Other {
                    type_name: String::new(),
                    description: None,
                });
                (k, e)
            })
            .collect()
    };

    Ok(JmapCalendarEventSetOutput {
        new_state,
        created,
        updated,
        destroyed,
        not_created: parse(not_created),
        not_updated: parse(not_updated),
        not_destroyed: parse(not_destroyed),
    })
}

#[derive(Serialize)]
struct CalendarEventSetRequest {
    #[serde(rename = "accountId")]
    account_id: String,
    #[serde(flatten)]
    args: JmapCalendarEventSetArgs,
}

fn is_false(b: &bool) -> bool {
    !b
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use crate::calendars::calendar_event::set::JmapCalendarEventPatch;
    use serde_json::{Map, Value, json};

    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(object) => object,
            _ => panic!("not an object"),
        }
    }

    #[test]
    fn a_member_changed_goes_whole() {
        let base = object(json!({ "uid": "u", "title": "Standup", "duration": "PT30M" }));
        let staged = object(json!({ "uid": "u", "title": "Daily", "duration": "PT30M" }));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({ "title": "Daily" })
        );
        assert!(JmapCalendarEventPatch::diff(&base, &base).0.is_empty());
    }

    #[test]
    fn a_member_removed_is_nulled_but_never_the_uid() {
        let base = object(json!({ "uid": "u", "title": "Standup" }));
        let staged = object(json!({}));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({ "title": null })
        );
    }

    #[test]
    fn a_first_override_sets_the_member_whole() {
        let base = object(json!({ "uid": "u" }));
        let staged = object(json!({
            "uid": "u",
            "recurrenceOverrides": { "2026-10-08T09:00:00": { "title": "Moved" } },
        }));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({ "recurrenceOverrides": { "2026-10-08T09:00:00": { "title": "Moved" } } })
        );
    }

    #[test]
    fn overrides_are_patched_one_recurrence_id_at_a_time() {
        let base = object(json!({
            "uid": "u",
            "recurrenceOverrides": {
                "2026-10-08T09:00:00": { "title": "Moved" },
                "2026-10-15T09:00:00": { "excluded": true },
                "a/b~c": { "title": "Escaped" },
            },
        }));
        let staged = object(json!({
            "uid": "u",
            "recurrenceOverrides": {
                "2026-10-08T09:00:00": { "title": "Moved again" },
                "2026-10-15T09:00:00": { "excluded": true },
                "2026-10-22T09:00:00": { "excluded": true },
            },
        }));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({
                "recurrenceOverrides/2026-10-08T09:00:00": { "title": "Moved again" },
                "recurrenceOverrides/2026-10-22T09:00:00": { "excluded": true },
                "recurrenceOverrides/a~1b~0c": null,
            })
        );
    }

    #[test]
    fn a_start_the_recurrence_id_gives_is_no_change() {
        let at = "2026-10-08T09:00:00";
        let event = |over: Value| object(json!({ "recurrenceOverrides": { at: over } }));
        let bare = event(json!({ "title": "Moved" }));
        let named = event(json!({ "start": at, "title": "Moved" }));
        let moved = event(json!({ "start": "2026-10-08T10:00:00", "title": "Moved" }));

        assert!(JmapCalendarEventPatch::diff(&named, &bare).0.is_empty());
        assert!(JmapCalendarEventPatch::diff(&bare, &named).0.is_empty());
        assert_eq!(1, JmapCalendarEventPatch::diff(&moved, &bare).0.len());
        assert_eq!(1, JmapCalendarEventPatch::diff(&bare, &moved).0.len());
    }

    #[test]
    fn overrides_removed_whole_are_nulled_whole() {
        let base = object(json!({
            "uid": "u",
            "recurrenceOverrides": { "2026-10-08T09:00:00": { "title": "Moved" } },
        }));
        let staged = object(json!({ "uid": "u" }));

        let patch = JmapCalendarEventPatch::diff(&staged, &base);

        assert_eq!(
            Value::Object(patch.0.into_iter().collect()),
            json!({ "recurrenceOverrides": null })
        );
    }
}
