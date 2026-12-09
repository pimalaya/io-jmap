//! # Email/parse
//!
//! JMAP `Email/parse` coroutine (RFC 8621 §4.11): parses RFC 5322 message blobs
//! that are not yet stored as Email objects (useful for attached `.eml` files).
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::{
//!     client::{JmapClientState, JmapRun},
//!     rfc8621::email::parse::JmapEmailParseOptions,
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
//! let opts = JmapEmailParseOptions::default();
//! let out = app
//!     .jmap_email_parse(&mut state, vec!["b1".into()], opts)
//!     .unwrap();
//!
//! println!("{} parsed", out.parsed.len());
//! ```

use core::{error::Error, fmt};

use alloc::{boxed::Box, collections::BTreeMap, string::String, vec, vec::Vec};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        error::JmapMethodError,
        send::{JmapSendError, jmap_call_error, jmap_request_one, jmap_send_one},
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email::{JmapEmail, JmapEmailProperty},
    },
};

/// Failure causes during a JMAP `Email/parse` flow.
#[derive(Debug)]
pub enum JmapEmailParseError {
    /// The session names no account to address the call to.
    Account(JmapSessionAccountError),
    /// The response carried no method response.
    MissingResponse,
    /// The inner send coroutine failed.
    Send(JmapSendError),
    /// The method arguments could not be serialized.
    SerializeArgs(serde_json::Error),
    /// The method response could not be parsed.
    ParseResponse(serde_json::Error),
    /// The server returned a method-level error.
    Method(JmapMethodError),
}

impl fmt::Display for JmapEmailParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Account(..) => f.write_str("JMAP Email/parse failed"),
            Self::MissingResponse => {
                f.write_str("JMAP Email/parse failed: missing response in method_responses")
            }
            Self::Send(..) => f.write_str("JMAP Email/parse failed"),
            Self::SerializeArgs(..) => f.write_str("JMAP Email/parse failed: serialize args"),
            Self::ParseResponse(..) => f.write_str("JMAP Email/parse failed: parse response"),
            Self::Method(..) => f.write_str("JMAP Email/parse failed"),
        }
    }
}

impl Error for JmapEmailParseError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Account(err) => Some(err),
            Self::Send(err) => Some(err),
            Self::SerializeArgs(err) => Some(err),
            Self::ParseResponse(err) => Some(err),
            Self::Method(err) => Some(err),
            _ => None,
        }
    }
}

impl From<JmapSessionAccountError> for JmapEmailParseError {
    fn from(err: JmapSessionAccountError) -> Self {
        Self::Account(err)
    }
}

impl From<JmapSendError> for JmapEmailParseError {
    fn from(err: JmapSendError) -> Self {
        Self::Send(err)
    }
}

impl From<JmapMethodError> for JmapEmailParseError {
    fn from(err: JmapMethodError) -> Self {
        Self::Method(err)
    }
}

jmap_call_error!(JmapEmailParseError);

/// Options for [`jmap_email_parse`].
#[derive(Clone, Debug, Default)]
pub struct JmapEmailParseOptions {
    /// Email properties to return; `None` returns all.
    pub properties: Option<Vec<JmapEmailProperty>>,
}

/// Successful output of [`jmap_email_parse`].
#[derive(Clone, Debug)]
pub struct JmapEmailParseOutput {
    /// The parsed emails, keyed by blob id.
    pub parsed: BTreeMap<String, JmapEmail>,
    /// Blob ids that could not be parsed as messages.
    pub not_parsable: Vec<String>,
    /// The requested ids the server did not find.
    pub not_found: Vec<String>,
}

/// Parses message blobs as emails without storing them (`Email/parse`).
pub async fn jmap_email_parse<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
    blob_ids: Vec<String>,
    opts: JmapEmailParseOptions,
) -> Result<JmapEmailParseOutput, JmapEmailParseError> {
    let account_id = String::from(session.account_for(JMAP_MAIL_CAPABILITY)?);

    let parse_args = EmailParseArgs {
        account_id: &account_id,
        blob_ids: &blob_ids,
        properties: opts.properties.as_deref(),
        fetch_text_body_values: true,
        fetch_html_body_values: true,
        max_body_value_bytes: None,
    };

    let using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()];
    let request = jmap_request_one("Email/parse", using, &parse_args)
        .map_err(JmapEmailParseError::SerializeArgs)?;
    let args: Box<RawValue> = jmap_send_one(io, http_auth, &session.api_url, &request).await?;
    let response: EmailParseResponse =
        serde_json::from_str(args.get()).map_err(JmapEmailParseError::ParseResponse)?;

    Ok(JmapEmailParseOutput {
        parsed: response.parsed.unwrap_or_default(),
        not_parsable: response.not_parsable.unwrap_or_default(),
        not_found: response.not_found.unwrap_or_default(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EmailParseArgs<'a> {
    account_id: &'a str,
    blob_ids: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    properties: Option<&'a [JmapEmailProperty]>,
    fetch_text_body_values: bool,
    #[serde(rename = "fetchHTMLBodyValues")]
    fetch_html_body_values: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_body_value_bytes: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct EmailParseResponse {
    parsed: Option<BTreeMap<String, JmapEmail>>,
    not_parsable: Option<Vec<String>>,
    not_found: Option<Vec<String>>,
}
