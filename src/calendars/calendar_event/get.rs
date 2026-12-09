//! # CalendarEvent/get
//!
//! JMAP `CalendarEvent/get` coroutine (draft-ietf-jmap-calendars-27):
//! builds its own method call, the recurrence-expansion window and the
//! participant reduction being arguments the generic [`jmap_get`] has no
//! notion of, then decodes the response through [`jmap_get_send`].
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     calendars::calendar_event::get::JmapCalendarEventGetOptions,
//!     client::{JmapClientState, JmapRun},
//! };
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! # use io_free_hosts::net::view::NetView;
//! # io_free::app! {
//! #     net: io_free_hosts::net::std;
//! #     env: io_free_hosts::env::std;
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
//! let opts = JmapCalendarEventGetOptions {
//!     ids: Some(vec!["e1".into()]),
//!     ..Default::default()
//! };
//! let out = app.jmap_calendar_event_get(&mut state, opts).unwrap();
//!
//! println!("{} events", out.events.len());
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::Serialize;

use crate::{
    calendars::{JMAP_CALENDARS_CAPABILITY, calendar_event::JmapCalendarEvent},
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        get::*,
        send::jmap_request_one,
        session::{JmapSession, JmapSessionAccountError},
    },
};

/// Failure causes during a JMAP `CalendarEvent/get` flow.
#[derive(Debug)]
pub enum JmapCalendarEventGetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The method arguments could not be serialized.
    SerializeArgs(serde_json::Error),
    /// The inner generic get coroutine failed.
    Get(JmapGetError),
}

impl fmt::Display for JmapCalendarEventGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP CalendarEvent/get failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP CalendarEvent/get failed: serialize args"),
            Self::Get(..) => f.write_str("JMAP CalendarEvent/get failed"),
        }
    }
}

impl Error for JmapCalendarEventGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::Get(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapCalendarEventGetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapGetError> for JmapCalendarEventGetError {
    fn from(err: JmapGetError) -> Self {
        Self::Get(err)
    }
}

/// Options for [`jmap_calendar_event_get`].
#[derive(Clone, Debug, Default)]
pub struct JmapCalendarEventGetOptions {
    /// Restrict the fetch to these CalendarEvent IDs; `None` fetches
    /// all.
    pub ids: Option<Vec<String>>,
    /// Restrict the returned properties (JSCalendar property names plus
    /// the JMAP ones); `None` returns all.
    pub properties: Option<Vec<String>>,
    /// Drop the recurrence overrides starting at or after this UTC
    /// date-time, keeping a fetch of a long-running series small.
    pub recurrence_overrides_before: Option<String>,
    /// Drop the recurrence overrides ending before this UTC date-time.
    pub recurrence_overrides_after: Option<String>,
    /// Return only the participants the user needs to answer an
    /// invitation, i.e. themselves and the owners.
    pub reduce_participants: bool,
    /// IANA time zone id the returned floating times are resolved
    /// against; `None` leaves the server default (`Etc/UTC`).
    pub time_zone: Option<String>,
}

/// Successful output of [`jmap_calendar_event_get`].
#[derive(Clone, Debug)]
pub struct JmapCalendarEventGetOutput {
    /// The fetched calendar events.
    pub events: Vec<JmapCalendarEvent>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
    /// The new server state after the call.
    pub new_state: String,
}

/// Fetches calendar events (`CalendarEvent/get`).
pub async fn jmap_calendar_event_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapCalendarEventGetOptions,
) -> Result<JmapCalendarEventGetOutput, JmapCalendarEventGetError> {
    let account_id = String::from(session.account_for(JMAP_CALENDARS_CAPABILITY)?);

    let using = vec![
        JMAP_CORE_CAPABILITY.into(),
        JMAP_CALENDARS_CAPABILITY.into(),
    ];
    let args = CalendarEventGetArgs {
        account_id: &account_id,
        ids: opts.ids.as_deref(),
        properties: opts.properties.as_deref(),
        recurrence_overrides_before: opts.recurrence_overrides_before.as_deref(),
        recurrence_overrides_after: opts.recurrence_overrides_after.as_deref(),
        reduce_participants: opts.reduce_participants,
        time_zone: opts.time_zone.as_deref(),
    };
    let request = jmap_request_one("CalendarEvent/get", using, &args)
        .map_err(JmapCalendarEventGetError::SerializeArgs)?;

    let get = jmap_get_send::<_, JmapCalendarEvent>(io, http_auth, &session.api_url, &request);

    let JmapGetOutput {
        list,
        not_found,
        state,
    } = get.await?;

    Ok(JmapCalendarEventGetOutput {
        events: list,
        not_found,
        new_state: state,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CalendarEventGetArgs<'a> {
    account_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    ids: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recurrence_overrides_before: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recurrence_overrides_after: Option<&'a str>,
    #[serde(skip_serializing_if = "is_false")]
    reduce_participants: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    time_zone: Option<&'a str>,
}

fn is_false(b: &bool) -> bool {
    !b
}
