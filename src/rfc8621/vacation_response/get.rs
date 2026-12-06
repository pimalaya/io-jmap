//! JMAP `VacationResponse/get` coroutine (RFC 8621 §8.2): the generic
//! [`jmap_get_send`] for the singleton `JmapVacationResponse` object.
//!
//! # Example
//!
//! ```rust,no_run
//! use io_jmap::client::{JmapClient, JmapClientStd};
//! use secrecy::SecretString;
//! use url::Url;
//!
//! let url: Url = "https://api.example.com/".parse().unwrap();
//! let auth = SecretString::from("Bearer xyz");
//! let opts = Default::default();
//! let mut client = JmapClientStd::connect(&url, auth, opts).unwrap();
//! let vacation = client.vacation_response_get().unwrap();
//!
//! println!("vacation response: {vacation:?}");
//! ```

use alloc::{
    string::{String, ToString},
    vec,
    vec::Vec,
};

use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::HttpSend;
use secrecy::SecretString;
use serde::Serialize;
use thiserror::Error;

use crate::{
    rfc8620::{
        JMAP_CORE_CAPABILITY,
        get::*,
        send::jmap_request_one,
        session::{JmapSession, JmapSessionAccountError},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        vacation_response::{JMAP_VACATION_RESPONSE_CAPABILITY, JmapVacationResponse},
    },
};

/// Failure causes during a JMAP `VacationResponse/get` flow.
#[derive(Debug, Error)]
pub enum JmapVacationResponseGetError {
    /// The session names no account to address the call to.
    #[error("JMAP VacationResponse/get failed: {0}")]
    Account(#[from] JmapSessionAccountError),
    /// The method arguments could not be serialized.
    #[error("JMAP VacationResponse/get failed: serialize args: {0}")]
    SerializeArgs(#[source] serde_json::Error),
    /// The inner generic get coroutine failed.
    #[error("JMAP VacationResponse/get failed: {0}")]
    Get(#[from] JmapGetError),
}

/// Successful output of [`jmap_vacation_response_get`].
#[derive(Clone, Debug)]
pub struct JmapVacationResponseGetOutput {
    /// The vacation response singleton, when the server returned it.
    pub vacation_response: Option<JmapVacationResponse>,
    /// The new server state after the call.
    pub new_state: String,
}

/// Fetches the vacation response singleton (`VacationResponse/get`).
pub async fn jmap_vacation_response_get<V: Yields<HttpSend>>(
    io: Io<V>,
    session: &JmapSession,
    http_auth: &SecretString,
) -> Result<JmapVacationResponseGetOutput, JmapVacationResponseGetError> {
    let account_id = session
        .account_for(JMAP_VACATION_RESPONSE_CAPABILITY)
        .or_else(|_| session.account_for(JMAP_MAIL_CAPABILITY))?;
    let account_id = String::from(account_id);

    let args = VacationResponseGetArgs {
        account_id,
        ids: vec!["singleton".to_string()],
    };

    let mut using = vec![JMAP_CORE_CAPABILITY.into(), JMAP_MAIL_CAPABILITY.into()];
    if session
        .capabilities
        .contains_key(JMAP_VACATION_RESPONSE_CAPABILITY)
    {
        using.push(JMAP_VACATION_RESPONSE_CAPABILITY.into());
    }

    let request = jmap_request_one("VacationResponse/get", using, &args)
        .map_err(JmapVacationResponseGetError::SerializeArgs)?;

    let JmapGetOutput { list, state, .. } =
        jmap_get_send::<_, JmapVacationResponse>(io, http_auth, &session.api_url, &request).await?;

    Ok(JmapVacationResponseGetOutput {
        vacation_response: list.into_iter().next(),
        new_state: state,
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VacationResponseGetArgs {
    account_id: String,
    ids: Vec<String>,
}
