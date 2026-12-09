//! # Calendar/get
//!
//! JMAP `Calendar/get` coroutine (draft-ietf-jmap-calendars-27): the
//! generic [`jmap_get`] with the JMAP-Calendars capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     calendars::calendar::get::JmapCalendarGetOptions,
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
//! let opts = JmapCalendarGetOptions::default();
//! let out = app.jmap_calendar_get(&mut state, opts).unwrap();
//!
//! println!("{} calendars", out.calendars.len());
//! ```

use core::{error::Error, fmt};

use alloc::{
    string::{String, ToString},
    vec,
    vec::Vec,
};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Serialize, Serializer};

use crate::{
    calendars::{JMAP_CALENDARS_CAPABILITY, calendar::JmapCalendar},
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        get::*,
        session::{JmapSession, JmapSessionAccountError},
    },
};

/// Failure causes during a JMAP `Calendar/get` flow.
#[derive(Debug)]
pub enum JmapCalendarGetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The inner generic get coroutine failed.
    Get(JmapGetError),
}

impl fmt::Display for JmapCalendarGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Calendar/get failed"),
            Self::Get(..) => f.write_str("JMAP Calendar/get failed"),
        }
    }
}

impl Error for JmapCalendarGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Get(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapCalendarGetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapGetError> for JmapCalendarGetError {
    fn from(err: JmapGetError) -> Self {
        Self::Get(err)
    }
}

/// [`JmapCalendar`] properties requestable in `Calendar/get`
/// (draft-ietf-jmap-calendars).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JmapCalendarProperty {
    /// The `id` property.
    Id,
    /// The `name` property.
    Name,
    /// The `description` property.
    Description,
    /// The `color` property.
    Color,
    /// The `sortOrder` property.
    SortOrder,
    /// The `isDefault` property.
    IsDefault,
    /// The `isSubscribed` property.
    IsSubscribed,
    /// The `isVisible` property.
    IsVisible,
    /// The `includeInAvailability` property.
    IncludeInAvailability,
    /// The `defaultAlertsWithTime` property.
    DefaultAlertsWithTime,
    /// The `defaultAlertsWithoutTime` property.
    DefaultAlertsWithoutTime,
    /// The `timeZone` property.
    TimeZone,
    /// The `shareWith` property.
    ShareWith,
    /// The `myRights` property.
    MyRights,
}

impl fmt::Display for JmapCalendarProperty {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Id => "id",
            Self::Name => "name",
            Self::Description => "description",
            Self::Color => "color",
            Self::SortOrder => "sortOrder",
            Self::IsDefault => "isDefault",
            Self::IsSubscribed => "isSubscribed",
            Self::IsVisible => "isVisible",
            Self::IncludeInAvailability => "includeInAvailability",
            Self::DefaultAlertsWithTime => "defaultAlertsWithTime",
            Self::DefaultAlertsWithoutTime => "defaultAlertsWithoutTime",
            Self::TimeZone => "timeZone",
            Self::ShareWith => "shareWith",
            Self::MyRights => "myRights",
        })
    }
}

impl Serialize for JmapCalendarProperty {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

/// Options for [`jmap_calendar_get`].
#[derive(Clone, Debug, Default)]
pub struct JmapCalendarGetOptions {
    /// Restrict the fetch to these Calendar IDs; `None` fetches all.
    pub ids: Option<Vec<String>>,
    /// Restrict the returned properties; `None` returns all.
    pub properties: Option<Vec<JmapCalendarProperty>>,
}

/// Successful output of [`jmap_calendar_get`].
#[derive(Clone, Debug)]
pub struct JmapCalendarGetOutput {
    /// The fetched calendars.
    pub calendars: Vec<JmapCalendar>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
    /// The new server state after the call.
    pub new_state: String,
}

/// Fetches calendars (`Calendar/get`).
pub async fn jmap_calendar_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    opts: JmapCalendarGetOptions,
) -> Result<JmapCalendarGetOutput, JmapCalendarGetError> {
    let account_id = String::from(session.account_for(JMAP_CALENDARS_CAPABILITY)?);

    let properties = opts
        .properties
        .map(|props| props.iter().map(ToString::to_string).collect());

    let get = jmap_get::<_, JmapCalendar>(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "Calendar/get",
        vec![
            JMAP_CORE_CAPABILITY.into(),
            JMAP_CALENDARS_CAPABILITY.into(),
        ],
        JmapGetOptions {
            ids: opts.ids,
            properties,
        },
    );

    let JmapGetOutput {
        list,
        not_found,
        state,
    } = get.await?;

    Ok(JmapCalendarGetOutput {
        calendars: list,
        not_found,
        new_state: state,
    })
}
