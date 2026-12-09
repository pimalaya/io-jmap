//! # CalendarEvent/changes
//!
//! JMAP `CalendarEvent/changes` coroutine (draft-ietf-jmap-calendars-27):
//! the generic [`jmap_changes`] with the JMAP-Calendars capability set.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     calendars::calendar_event::changes::JmapCalendarEventChangesOptions,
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
//! let changes_opts = JmapCalendarEventChangesOptions::default();
//! let out = app
//!     .jmap_calendar_event_changes(&mut state, "s1", changes_opts)
//!     .unwrap();
//!
//! println!("new state {}", out.new_state);
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;

use crate::{
    calendars::JMAP_CALENDARS_CAPABILITY,
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        changes::*,
        session::{JmapSession, JmapSessionAccountError},
    },
};

/// Failure causes during a JMAP `CalendarEvent/changes` flow.
#[derive(Debug)]
pub enum JmapCalendarEventChangesError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The inner generic changes coroutine failed.
    Changes(JmapChangesError),
}

impl fmt::Display for JmapCalendarEventChangesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP CalendarEvent/changes failed"),
            Self::Changes(..) => f.write_str("JMAP CalendarEvent/changes failed"),
        }
    }
}

impl Error for JmapCalendarEventChangesError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Changes(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapCalendarEventChangesError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapChangesError> for JmapCalendarEventChangesError {
    fn from(err: JmapChangesError) -> Self {
        Self::Changes(err)
    }
}

/// Options for [`jmap_calendar_event_changes`].
#[derive(Clone, Debug, Default)]
pub struct JmapCalendarEventChangesOptions {
    /// Server-side cap on the number of changes returned.
    pub max_changes: Option<u64>,
}

/// Lists the calendar events changed since `since_state`
/// (`CalendarEvent/changes`).
pub async fn jmap_calendar_event_changes<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    since_state: impl Into<String>,
    opts: JmapCalendarEventChangesOptions,
) -> Result<JmapChangesOutput, JmapCalendarEventChangesError> {
    let account_id = String::from(session.account_for(JMAP_CALENDARS_CAPABILITY)?);

    let changes = jmap_changes(
        io,
        account_id,
        http_auth,
        &session.api_url,
        "CalendarEvent/changes",
        vec![
            JMAP_CORE_CAPABILITY.into(),
            JMAP_CALENDARS_CAPABILITY.into(),
        ],
        since_state,
        JmapChangesOptions {
            max_changes: opts.max_changes,
        },
    );

    Ok(changes.await?)
}
