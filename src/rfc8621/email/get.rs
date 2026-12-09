//! # Email/get
//!
//! JMAP `Email/get` coroutine (RFC 8621 §4.5): the generic [`jmap_get_send`]
//! with the `Email/get`-specific args shape (property selection, body-value
//! fetch toggles) and a typed [`JmapEmail`] decoder.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::email::get::JmapEmailGetOptions,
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
//! let opts = JmapEmailGetOptions {
//!     fetch_text_body_values: true,
//!     ..Default::default()
//! };
//! let out = app.jmap_email_get(&mut state, vec!["e1".into()], opts).unwrap();
//!
//! println!("{} emails", out.emails.len());
//! ```

use core::{error::Error, fmt};

use alloc::{string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::Serialize;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        get::*,
        send::jmap_request_one,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email::{JmapEmail, JmapEmailProperty},
    },
};

/// Failure causes during a JMAP `Email/get` flow.
#[derive(Debug)]
pub enum JmapEmailGetError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The method arguments could not be serialized.
    SerializeArgs(serde_json::Error),
    /// The inner generic get coroutine failed.
    Get(JmapGetError),
}

impl fmt::Display for JmapEmailGetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Email/get failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP Email/get failed: serialize args"),
            Self::Get(..) => f.write_str("JMAP Email/get failed"),
        }
    }
}

impl Error for JmapEmailGetError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::Get(err) => Some(err),
        }
    }
}

impl From<JmapSessionAccountError> for JmapEmailGetError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapGetError> for JmapEmailGetError {
    fn from(err: JmapGetError) -> Self {
        Self::Get(err)
    }
}

/// Options for [`jmap_email_get`].
#[derive(Clone, Debug, Default)]
pub struct JmapEmailGetOptions {
    /// Restrict the returned properties; `None` returns all.
    pub properties: Option<Vec<JmapEmailProperty>>,
    /// Include `bodyValues` for text parts.
    pub fetch_text_body_values: bool,
    /// Include `bodyValues` for HTML parts.
    pub fetch_html_body_values: bool,
    /// Max bytes per body value (`0` is unlimited).
    pub max_body_value_bytes: u64,
}

/// Successful output of [`jmap_email_get`].
#[derive(Clone, Debug)]
pub struct JmapEmailGetOutput {
    /// The fetched emails.
    pub emails: Vec<JmapEmail>,
    /// The returned objects that did not deserialize.
    pub unparsed: Vec<JmapUnparsed>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
    /// The new server state after the call.
    pub new_state: String,
}

/// Fetches emails by id (`Email/get`).
pub async fn jmap_email_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    ids: Vec<String>,
    opts: JmapEmailGetOptions,
) -> Result<JmapEmailGetOutput, JmapEmailGetError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let args = EmailGetArgs {
        account_id,
        ids,
        properties: opts.properties,
        fetch_text_body_values: opts.fetch_text_body_values,
        fetch_html_body_values: opts.fetch_html_body_values,
        max_body_value_bytes: opts.max_body_value_bytes,
    };

    let using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()];
    let request =
        jmap_request_one("Email/get", using, &args).map_err(JmapEmailGetError::SerializeArgs)?;

    let get = jmap_get_send::<_, JmapGetItem<JmapEmail>>(io, http_auth, &session.api_url, &request);

    let JmapGetOutput {
        list,
        not_found,
        state,
    } = get.await?;
    let (emails, unparsed) = split_unparsed(list);

    Ok(JmapEmailGetOutput {
        emails,
        unparsed,
        not_found,
        new_state: state,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmailGetArgs {
    account_id: String,
    ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<Vec<JmapEmailProperty>>,
    #[serde(skip_serializing_if = "is_false")]
    fetch_text_body_values: bool,
    #[serde(rename = "fetchHTMLBodyValues", skip_serializing_if = "is_false")]
    fetch_html_body_values: bool,
    #[serde(skip_serializing_if = "is_zero")]
    max_body_value_bytes: u64,
}

fn is_false(b: &bool) -> bool {
    !b
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}
