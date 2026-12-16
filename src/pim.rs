//! # PIM
//!
//! JMAP as a backend of io-pim's contract: [`JmapPimBackend`] lists the
//! mailboxes and the envelopes of an account, searches them, reads a
//! message, adds one to a mailbox and submits one, copies, moves and
//! deletes messages, writes the flags of messages, reads and changes the
//! auto-reply, over the session resource and the HTTP connections it keeps
//! between calls, its credentials resolved through io-pim's secret when
//! the session is read.

use core::{error::Error, iter};

use alloc::{
    collections::BTreeMap,
    format,
    string::{String, ToString},
    sync::Arc,
    vec,
    vec::Vec,
};

use base64_codec::codec::Base64Codec;
use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, TimeDelta, Utc};
use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::Http;
use io_net::NetIo;
use io_pim::{
    error::{PimError, PimErrorCode, Result},
    mail::{
        envelope::{PimAddress, PimEnvelope, PimEnvelopeList, PimEnvelopes, pim_envelopes_page},
        flag::{PimFlag, PimFlagIana, PimFlagOp, PimFlagWrite, PimFlagged, pim_flags},
        header::pim_message_id,
        mailbox::{
            PimMailbox, PimMailboxCreate, PimMailboxDelete, PimMailboxList, PimMailboxRename,
            PimMailboxRole, PimMailboxes, pim_mailbox_duplicate, pim_mailbox_resolve,
            pim_mailbox_role,
        },
        message::{
            PimDeletion, PimMessage, PimMessageAdd, PimMessageCopy, PimMessageGet, PimMessageMove,
            PimMessageTrash, PimMessagesDeleted, PimMessagesDone, PimSubmit, pim_message_missing,
        },
        search::{PimEnvelopeSearch, PimSearch, PimSearchFilter, PimSearchSortKey, PimSearchText},
        vacation::{
            PimVacation, PimVacationGet, PimVacationPatch, PimVacationSet, pim_vacation_date,
        },
    },
    secret::PimSecret,
};
use io_process::ProcessExec;
use secrecy::ExposeSecret;
use url::Url;

use crate::{
    client::{JmapClientState, error::JmapClientError},
    rfc8620::{
        blob_download::{JmapBlobDownloadError, jmap_blob_download},
        blob_upload::{JmapBlobUploadError, jmap_blob_upload},
        error::{
            JmapMethodError, JmapSetItemError, jmap_set_item_error_format, jmap_text_sanitize,
        },
        filter::JmapFilter,
        get::JmapUnparsed,
        query::jmap_query_page_follows,
        send::JmapSendError,
        session_get::{JmapSessionGetError, jmap_session_get},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email::{
            JmapEmail, JmapEmailAddress, JmapEmailProperty,
            get::{JmapEmailGetOptions, jmap_email_get},
            import::{JmapEmailImportArgs, JmapEmailImported, jmap_email_import},
            query::{
                JmapEmailComparator, JmapEmailFilter, JmapEmailQueryOptions, JmapEmailSortProperty,
                jmap_email_query,
            },
            set::{JmapEmailSetArgs, jmap_email_set},
        },
        email_submission::{
            JMAP_SUBMISSION_CAPABILITY, JmapEmailSubmissionSetItemError,
            send::{JmapEmailSendError, JmapEmailSendParams, jmap_email_send},
        },
        identity::get::jmap_identity_get,
        mailbox::{
            JmapMailbox, JmapMailboxRole,
            get::jmap_mailbox_get,
            set::{
                JmapMailboxCreate, JmapMailboxSetArgs, JmapMailboxSetOutput, JmapMailboxUpdate,
                jmap_mailbox_set,
            },
        },
        vacation_response::{
            JMAP_VACATION_RESPONSE_CAPABILITY,
            get::jmap_vacation_response_get,
            set::{JmapVacationResponseUpdate, jmap_vacation_response_set},
        },
    },
};

/// The vocabulary the coroutines run with inside the HTTP layer.
const HTTP: Io<Http> = Io::new();

/// The `Email/get` properties of an envelope.
const ENVELOPE_PROPERTIES: [JmapEmailProperty; 10] = [
    JmapEmailProperty::Id,
    JmapEmailProperty::Keywords,
    JmapEmailProperty::Subject,
    JmapEmailProperty::From,
    JmapEmailProperty::To,
    JmapEmailProperty::SentAt,
    JmapEmailProperty::Size,
    JmapEmailProperty::HasAttachment,
    JmapEmailProperty::MessageId,
    JmapEmailProperty::InReplyTo,
];

/// The JMAP account: the session resource, the protocols an `https`
/// connection offers through ALPN, how every request authenticates, and
/// the identity, drafts and sent mailboxes a send goes through, each
/// looked up when not given.
pub struct JmapPimConfig {
    /// The session resource.
    pub server: Url,
    /// The protocols an `https` connection offers through ALPN.
    pub alpn: Vec<String>,
    /// How every request authenticates.
    pub auth: JmapPimAuth,
    /// The identity a send goes under.
    pub identity_id: Option<String>,
    /// The mailbox a send is staged in.
    pub drafts_mailbox_id: Option<String>,
    /// The mailbox a send moves to.
    pub sent_mailbox_id: Option<String>,
}

/// The `Authorization` header of every request: a value sent as is, an
/// OAuth 2.0 bearer token (RFC 6750), or HTTP Basic (RFC 7617).
pub enum JmapPimAuth {
    /// A header value sent as is.
    Header(PimSecret),
    /// An OAuth 2.0 bearer token.
    Bearer(PimSecret),
    /// HTTP Basic credentials.
    Basic {
        /// The user name.
        username: String,
        /// The password.
        password: PimSecret,
    },
}

/// The JMAP backend: its configuration and the session it keeps between
/// calls, the session resource and the HTTP connections.
pub struct JmapPimBackend {
    /// The account.
    pub config: JmapPimConfig,
    /// The session kept between calls.
    pub session: Option<JmapClientState>,
}

impl JmapPimBackend {
    /// The kept session, else one read: the secret resolved into the
    /// header, then the session resource. A credential the server refuses
    /// (HTTP 401) forgets the secret; a failed read closes its connection.
    pub async fn session<V: NetIo + Yields<ProcessExec>>(
        &mut self,
        io: Io<V>,
    ) -> Result<&mut JmapClientState> {
        if let Some(kept) = self.session.take() {
            return Ok(self.session.insert(kept));
        }

        let (JmapPimAuth::Header(secret)
        | JmapPimAuth::Bearer(secret)
        | JmapPimAuth::Basic {
            password: secret, ..
        }) = &self.config.auth;
        let value = secret.get(io).await?;
        let header = match &self.config.auth {
            JmapPimAuth::Header(_) => value,
            JmapPimAuth::Bearer(_) => format!("Bearer {}", value.expose_secret()).into(),
            JmapPimAuth::Basic { username, .. } => {
                let creds = format!("{username}:{}", value.expose_secret());
                let mut encoded = Vec::new();
                Base64Codec::default().encode_vec(creds.as_bytes(), &mut encoded);
                format!("Basic {}", String::from_utf8_lossy(&encoded)).into()
            }
        };

        let mut state = JmapClientState::new(header);
        state.http.alpn = self.config.alpn.clone();
        let auth = state.http_auth.clone();
        let read = jmap_session_get(HTTP, &auth, &self.config.server);

        match state.run(io, read).await {
            Ok(session) => {
                state.session = Some(Arc::new(session));
                Ok(self.session.insert(state))
            }
            Err(err) => {
                if let JmapClientError::SessionGet(JmapSessionGetError::HttpStatus(401)) = err {
                    secret.forget();
                }
                let _ = state.http.close(io).await;
                Err(failed(err))
            }
        }
    }

    /// Every mailbox (`Mailbox/get`), in the server's order, and each
    /// object that does not deserialize.
    async fn mailboxes<V: NetIo + Yields<ProcessExec>>(
        &mut self,
        io: Io<V>,
    ) -> Result<(Vec<JmapMailbox>, Vec<JmapUnparsed>)> {
        let state = self.session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;
        let get = jmap_mailbox_get(HTTP, &session, &auth, Default::default());
        let output = state.run(io, get).await.map_err(failed)?;
        Ok((output.mailboxes, output.unparsed))
    }

    /// Creates, updates and destroys mailboxes (`Mailbox/set`).
    async fn mailbox_set<V: NetIo + Yields<ProcessExec>>(
        &mut self,
        io: Io<V>,
        args: JmapMailboxSetArgs,
    ) -> Result<JmapMailboxSetOutput> {
        let state = self.session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;
        let set = jmap_mailbox_set(HTTP, &session, &auth, args);
        state.run(io, set).await.map_err(failed)
    }

    /// The id of the mailbox listed under the id `mailbox`, else the name,
    /// else the role; `mailbox-not-found` when none is, an error naming
    /// the ids when several carry the name or the role.
    async fn resolve<V: NetIo + Yields<ProcessExec>>(
        &mut self,
        io: Io<V>,
        mailbox: &str,
    ) -> Result<String> {
        let (listed, _) = self.mailboxes(io).await?;
        let listed = listed
            .iter()
            .filter_map(|m| Some((m.id.as_deref()?, m.name.as_deref(), role(m))));
        let text = format!("Mailbox `{mailbox}` not found");
        let not_found = || PimError::new(PimErrorCode::MailboxNotFound, text);
        pim_mailbox_resolve(mailbox, listed)?.ok_or_else(not_found)
    }

    /// The emails of `ids` the mailbox of id `mailbox` holds, each with the
    /// mailboxes holding it, as an `Email/get` tells, JMAP ids naming
    /// emails account-wide; beside the error of each other id, unreadable
    /// when its object does not deserialize, else not found.
    async fn held<V: NetIo + Yields<ProcessExec>>(
        &mut self,
        io: Io<V>,
        mailbox: &str,
        ids: &[&str],
    ) -> Result<(Held, Vec<(Option<String>, PimError)>)> {
        if ids.is_empty() {
            return Ok((Held::new(), Vec::new()));
        }

        let state = self.session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;
        let opts = JmapEmailGetOptions {
            properties: Some(vec![JmapEmailProperty::Id, JmapEmailProperty::MailboxIds]),
            ..Default::default()
        };
        let asked = Vec::from_iter(ids.iter().map(ToString::to_string));
        let get = jmap_email_get(HTTP, &session, &auth, asked, opts);
        let output = state.run(io, get).await.map_err(failed)?;
        let found = Held::from_iter(output.emails.into_iter().filter_map(|email| {
            let mailboxes = email.mailbox_ids.unwrap_or_default();
            let holds = mailboxes.get(mailbox).copied().unwrap_or(false);
            holds.then_some((email.id?, mailboxes))
        }));

        let mut unread = unreadable(output.unparsed, PimErrorCode::MessageUnreadable);
        let mut errors = Vec::new();
        for id in ids.iter().filter(|id| !found.contains_key(**id)) {
            match unread
                .iter()
                .position(|(other, _)| other.as_deref() == Some(id))
            {
                Some(place) => errors.push(unread.swap_remove(place)),
                None => errors.push(pim_message_missing(id)),
            }
        }

        Ok((found, errors))
    }

    /// Writes `args` (`Email/set`), the `errors` met before it first: how
    /// many emails it updated or destroyed, beside the error of each one it
    /// refused, a SetError coded by its type, `notFound` as not found.
    async fn email_set<V: NetIo + Yields<ProcessExec>>(
        &mut self,
        io: Io<V>,
        args: JmapEmailSetArgs,
        mut errors: Vec<(Option<String>, PimError)>,
    ) -> Result<PimMessagesDone> {
        let state = self.session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;
        let set = jmap_email_set(HTTP, &session, &auth, args);
        let set = state.run(io, set).await.map_err(failed)?;
        let refused = set.not_updated.iter().chain(&set.not_destroyed);
        errors.extend(refused.map(|(id, refusal)| {
            let code = match refusal.type_name() {
                "notFound" => PimErrorCode::MessageNotFound,
                _ => set_code(refusal),
            };
            let text = jmap_set_item_error_format(refusal);
            let mut err = PimError::new(code, format!("JMAP server refused the write{text}"));
            err.sources.push(jmap_text_sanitize(refusal.type_name()));
            (Some(id.clone()), err)
        }));

        let count = set.updated.len() + set.destroyed.len();
        Ok(PimMessagesDone { count, errors })
    }

    /// The kept session, refused under `unsupported` when it does not
    /// advertise the auto-reply (RFC 8621 section 8).
    async fn vacation_session<V: NetIo + Yields<ProcessExec>>(
        &mut self,
        io: Io<V>,
    ) -> Result<&mut JmapClientState> {
        let state = self.session(io).await?;
        let capabilities = state.session.as_ref().map(|session| &session.capabilities);
        if !capabilities.is_some_and(|c| c.contains_key(JMAP_VACATION_RESPONSE_CAPABILITY)) {
            let text = "Cannot `vacation` over jmap: the server does not advertise \
                `urn:ietf:params:jmap:vacationresponse`";
            return Err(PimError::new(PimErrorCode::Unsupported, text));
        }
        Ok(state)
    }
}

/// The emails a mailbox holds, by id, each with the mailboxes holding it.
type Held = BTreeMap<String, BTreeMap<String, bool>>;

impl<V: NetIo + Yields<ProcessExec>> PimMailboxList<V> for JmapPimBackend {
    /// The mailboxes, their counts kept with `counts`, JMAP answering them
    /// inline; an object that does not deserialize is an item error.
    async fn mailbox_list(&mut self, io: Io<V>, counts: bool) -> Result<PimMailboxes> {
        let (listed, unparsed) = self.mailboxes(io).await?;
        let mailboxes = listed.into_iter().map(|mailbox| PimMailbox {
            role: role(&mailbox),
            id: mailbox.id.unwrap_or_default(),
            name: mailbox.name.unwrap_or_default(),
            total: counts.then_some(mailbox.total_emails.into()),
            unread: counts.then_some(mailbox.unread_emails.into()),
        });
        let errors = unreadable(unparsed, PimErrorCode::MailboxUnreadable);
        let mailboxes = mailboxes.collect();
        Ok(PimMailboxes { mailboxes, errors })
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimMailboxCreate<V> for JmapPimBackend {
    /// Creates `name` at the top or under `parent`, resolved as listed. No
    /// two siblings share a name (RFC 8621 section 2), so a refusal while
    /// one holds `name` is `mailbox-duplicate`.
    async fn mailbox_create(
        &mut self,
        io: Io<V>,
        name: &str,
        parent: Option<&str>,
    ) -> Result<(Option<String>, String)> {
        let parent = match parent {
            Some(parent) => Some(self.resolve(io, parent).await?),
            None => None,
        };
        let mailbox = JmapMailboxCreate {
            name: Some(name.to_string()),
            parent_id: parent.clone(),
            ..Default::default()
        };
        let args = JmapMailboxSetArgs {
            create: Some(BTreeMap::from([(String::from("new"), mailbox)])),
            ..Default::default()
        };
        let mut output = self.mailbox_set(io, args).await?;

        if let Some(err) = output.not_created.remove("new") {
            let refused = set_refusal(&format!("Create JMAP mailbox `{name}`"), &err);
            let sibling = self.mailboxes(io).await.is_ok_and(|(listed, _)| {
                let named = |m: &JmapMailbox| m.name.as_deref() == Some(name);
                listed.iter().any(|m| named(m) && m.parent_id == parent)
            });
            if !sibling {
                return Err(refused);
            }
            let mut duplicate = pim_mailbox_duplicate(name, None);
            duplicate.sources.push(refused.text);
            return Err(duplicate);
        }

        let id = output.created.remove("new").and_then(|mailbox| mailbox.id);
        let text = format!("JMAP server created mailbox `{name}` without naming its id");
        Ok((Some(id.ok_or_else(|| backend(text))?), name.to_string()))
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimMailboxRename<V> for JmapPimBackend {
    /// Renames the mailbox, resolved as listed, its parent and id kept.
    async fn mailbox_rename(
        &mut self,
        io: Io<V>,
        mailbox: &str,
        name: &str,
    ) -> Result<(Option<String>, String)> {
        let id = self.resolve(io, mailbox).await?;
        let patch = JmapMailboxUpdate {
            name: Some(name.to_string()),
            ..Default::default()
        };
        let args = JmapMailboxSetArgs {
            update: Some(BTreeMap::from([(id.clone(), patch)])),
            ..Default::default()
        };

        match self.mailbox_set(io, args).await?.not_updated.get(&id) {
            None => Ok((Some(id), name.to_string())),
            Some(err) => Err(set_refusal(&format!("Rename JMAP mailbox `{id}`"), err)),
        }
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimMailboxDelete<V> for JmapPimBackend {
    /// Destroys the mailbox, resolved as listed, with its messages
    /// (`onDestroyRemoveEmails`), one also elsewhere staying there (RFC
    /// 8621 section 2.5).
    async fn mailbox_delete(&mut self, io: Io<V>, mailbox: &str) -> Result<String> {
        let id = self.resolve(io, mailbox).await?;
        let args = JmapMailboxSetArgs {
            destroy: Some(vec![id.clone()]),
            on_destroy_remove_emails: Some(true),
            ..Default::default()
        };

        match self.mailbox_set(io, args).await?.not_destroyed.get(&id) {
            None => Ok(id),
            Some(err) => Err(set_refusal(&format!("Delete JMAP mailbox `{id}`"), err)),
        }
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimEnvelopeList<V> for JmapPimBackend {
    /// An `Email/query` of the mailbox, resolved as listed, chained into
    /// its `Email/get`: the window of the page, the newest `sentAt` first,
    /// the total computed, a page following below it; an object that does
    /// not deserialize is an item error. JMAP tells the attachment anyway.
    async fn envelope_list(
        &mut self,
        io: Io<V>,
        mailbox: &str,
        page: u32,
        size: Option<u32>,
        _attachment: bool,
    ) -> Result<PimEnvelopes> {
        let mailbox = self.resolve(io, mailbox).await?;
        let state = self.session(io).await?;
        let filter = JmapEmailFilter {
            in_mailbox: Some(mailbox),
            ..Default::default()
        };
        let newest = JmapEmailComparator {
            property: JmapEmailSortProperty::SentAt,
            is_ascending: Some(false),
            collation: None,
            keyword: None,
        };
        let query = JmapEmailQueryOptions {
            filter: Some(filter.into()),
            sort: Some(vec![newest]),
            position: size.map(|size| u64::from(page - 1) * u64::from(size)),
            limit: size.map(u64::from),
            calculate_total: true,
            properties: Some(ENVELOPE_PROPERTIES.to_vec()),
            ..Default::default()
        };

        let (session, auth) = state.context().map_err(failed)?;
        let query = jmap_email_query(HTTP, &session, &auth, query);
        let output = state.run(io, query).await.map_err(failed)?;
        let listed = output.emails.len() + output.unparsed.len() + output.not_found.len();
        let more = size.is_some_and(|size| {
            jmap_query_page_follows(output.total, listed, page.into(), size.into())
        });

        Ok(PimEnvelopes {
            envelopes: Vec::from_iter(output.emails.into_iter().map(envelope)),
            more,
            total: output.total,
            errors: unreadable(output.unparsed, PimErrorCode::MessageUnreadable),
        })
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimEnvelopeSearch<V> for JmapPimBackend {
    /// The `Email/query` of [`PimEnvelopeList`] under the search's filter,
    /// in its order, the newest `sentAt` first without one, no total. JMAP
    /// dates read the `receivedAt`, the search's the `sentAt`: a date on
    /// the chain of `and` from the root widens to its day's earliest
    /// instant in any offset and is rechecked on the fetched `sentAt`,
    /// the page then cut client-side, its item errors on the first page
    /// alone; under `or` or `not` it reads the `receivedAt`. A message id
    /// matches nothing.
    async fn envelope_search(
        &mut self,
        io: Io<V>,
        mailbox: &str,
        search: &PimSearch<'_>,
        page: u32,
        size: Option<u32>,
        _attachment: bool,
    ) -> Result<PimEnvelopes> {
        let mailbox = self.resolve(io, mailbox).await?;
        let state = self.session(io).await?;
        let scope = condition(JmapEmailFilter {
            in_mailbox: Some(mailbox),
            ..Default::default()
        });
        let mut checks = Vec::new();
        let filter = match search.filter {
            Some(filter) => JmapFilter::and(vec![scope, email_filter(filter, Some(&mut checks))]),
            None => scope,
        };
        let sort = search.sort.map(|sort| JmapEmailComparator {
            property: match sort.key {
                PimSearchSortKey::Date => JmapEmailSortProperty::SentAt,
                PimSearchSortKey::From => JmapEmailSortProperty::From,
                PimSearchSortKey::Subject => JmapEmailSortProperty::Subject,
            },
            is_ascending: Some(!sort.descending),
            collation: None,
            keyword: None,
        });
        let sort = sort.unwrap_or(JmapEmailComparator {
            property: JmapEmailSortProperty::SentAt,
            is_ascending: Some(false),
            collation: None,
            keyword: None,
        });

        let checked = !checks.is_empty();
        let window = size.filter(|_| !checked);
        let position = |size: u32| u64::from(page.max(1) - 1).saturating_mul(u64::from(size));
        let query = JmapEmailQueryOptions {
            filter: Some(filter),
            sort: Some(vec![sort]),
            position: window.map(position),
            limit: window.map(u64::from),
            calculate_total: !checked,
            properties: Some(ENVELOPE_PROPERTIES.to_vec()),
            ..Default::default()
        };

        let (session, auth) = state.context().map_err(failed)?;
        let query = jmap_email_query(HTTP, &session, &auth, query);
        let output = state.run(io, query).await.map_err(failed)?;
        let listed = output.emails.len() + output.unparsed.len() + output.not_found.len();
        let more = size.is_some_and(|size| {
            jmap_query_page_follows(output.total, listed, page.into(), size.into())
        });
        let envelopes = Vec::from_iter(output.emails.into_iter().map(envelope));
        let mut errors = unreadable(output.unparsed, PimErrorCode::MessageUnreadable);
        if !checked {
            let total = None;
            return Ok(PimEnvelopes {
                envelopes,
                more,
                total,
                errors,
            });
        }

        let envelopes = envelopes.into_iter().filter(|envelope| {
            let Some(sent) = envelope.date else {
                return false;
            };
            checks.iter().all(|check| match check {
                Check::Date(day) => sent.date_naive() == *day,
                Check::AfterDate(day) => sent.date_naive() > *day,
                Check::BeforeDate(day) => sent.date_naive() < *day,
                Check::AfterInstant(instant) => sent > *instant,
                Check::BeforeInstant(instant) => sent < *instant,
            })
        });
        let (envelopes, more) = pim_envelopes_page(Vec::from_iter(envelopes), page, size);
        if page > 1 {
            errors.clear();
        }

        Ok(PimEnvelopes {
            envelopes,
            more,
            total: None,
            errors,
        })
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimMessageGet<V> for JmapPimBackend {
    /// An `Email/get` of the email's blob, mailboxes and keywords, which
    /// the mailbox, by id else resolved as listed, must hold, JMAP ids
    /// naming emails account-wide; then its blob downloaded. With `seen`,
    /// `$seen` set by an `Email/set`, a refusal of it left unread.
    async fn message_get(
        &mut self,
        io: Io<V>,
        mailbox: &str,
        id: &str,
        seen: bool,
    ) -> Result<PimMessage> {
        let state = self.session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;
        let properties = vec![
            JmapEmailProperty::BlobId,
            JmapEmailProperty::MailboxIds,
            JmapEmailProperty::Keywords,
        ];
        let opts = JmapEmailGetOptions {
            properties: Some(properties),
            ..Default::default()
        };
        let get = jmap_email_get(HTTP, &session, &auth, vec![id.to_string()], opts);
        let output = state.run(io, get).await.map_err(failed)?;
        let Some(email) = output.emails.into_iter().next() else {
            let (code, text) = match output.unparsed.is_empty() {
                true => (
                    PimErrorCode::MessageNotFound,
                    format!("Message `{id}` not found"),
                ),
                false => (
                    PimErrorCode::MessageUnreadable,
                    format!(
                        "Cannot read message `{id}`: its Email/get object does not deserialize"
                    ),
                ),
            };
            return Err(PimError::new(code, text));
        };

        let mailboxes = email.mailbox_ids.unwrap_or_default();
        let held = |mailbox: &str| mailboxes.get(mailbox).copied().unwrap_or(false);
        if !held(mailbox) && !held(&self.resolve(io, mailbox).await?) {
            let text = format!("Message `{id}` not found in `{mailbox}`");
            return Err(PimError::new(PimErrorCode::MessageNotFound, text));
        }

        let text = "Email/get response did not include a blobId";
        let blob_id = email.blob_id.ok_or_else(|| backend(text))?;
        let keywords = email.keywords.unwrap_or_default().into_iter();
        let keywords =
            keywords.filter_map(|(keyword, set)| set.then(|| PimFlag::from_raw(keyword)));
        let mut flags = Vec::from_iter(keywords);

        let state = self.session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;
        let account = session.primary_account_id_for(JMAP_MAIL_CAPABILITY);
        let url = session.resolve_download_url(&account, &blob_id, "message.eml", "message/rfc822");
        let text = "Resolved JMAP download URL is invalid";
        let url = url.map_err(|err| backend(err).wrap(PimErrorCode::Backend, text))?;
        let download = jmap_blob_download(HTTP, &auth, &url, state.max_blob_len);
        let raw = state.run(io, download).await.map_err(failed)?;

        if seen {
            let seen = PimFlag::from_iana(PimFlagIana::Seen);
            let mut args = JmapEmailSetArgs::default();
            args.set_keyword(id, jmap_keyword(&seen));
            self.email_set(io, args, Vec::new()).await?;
            flags.push(seen);
        }

        let flags = pim_flags(flags);
        Ok(PimMessage { raw, flags })
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimSubmit<V> for JmapPimBackend {
    /// Refused when the session lacks the submission capability (RFC 8621
    /// section 7); else uploaded and sent by io-jmap's send under the
    /// identity, staged in the drafts mailbox and moved to the sent one,
    /// each configured, else the first listed, by role for the mailboxes.
    /// The server reads the envelope off the header.
    async fn submit(&mut self, io: Io<V>, message: &[u8]) -> Result<()> {
        let identity = self.config.identity_id.clone();
        let mut drafts = self.config.drafts_mailbox_id.clone();
        let mut sent = self.config.sent_mailbox_id.clone();
        let state = self.session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;

        if !session
            .capabilities
            .contains_key(JMAP_SUBMISSION_CAPABILITY)
        {
            return Err(PimError::new(
                PimErrorCode::Unsupported,
                "Cannot `submit` over jmap: the server does not advertise \
                `urn:ietf:params:jmap:submission`; send over SMTP with `--backend smtp`",
            ));
        }

        let identity_id = match identity {
            Some(id) => id,
            None => {
                let get = jmap_identity_get(HTTP, &session, &auth, Default::default());
                let identities = state.run(io, get).await.map_err(failed)?.identities;
                let first = identities.into_iter().next().map(|identity| identity.id);
                let text = "JMAP send found no identity; set `identity_id` in the account config";
                first.ok_or_else(|| backend(text))?
            }
        };

        if drafts.is_none() || sent.is_none() {
            for mailbox in self.mailboxes(io).await?.0 {
                match mailbox.role {
                    Some(JmapMailboxRole::Drafts) if drafts.is_none() => drafts = mailbox.id,
                    Some(JmapMailboxRole::Sent) if sent.is_none() => sent = mailbox.id,
                    _ => {}
                }
            }
        }

        let text = "JMAP send found no `drafts`-role mailbox; \
            set `drafts_mailbox_id` in the account config";
        let drafts_id = drafts.ok_or_else(|| backend(text))?;
        let state = self.session(io).await?;
        let blob_id = upload(io, state, message).await?;
        let params = JmapEmailSendParams {
            blob_id,
            identity_id,
            drafts_id,
            sent_id: sent,
        };
        let send = jmap_email_send(HTTP, &session, &auth, params);
        let send = async { Ok::<_, JmapClientError>(send.await) };
        let sent = state.run(io, send).await.map_err(failed)?;
        sent.map(|_| ()).map_err(refused)
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimMessageAdd<V> for JmapPimBackend {
    /// Uploads the message and imports it into the mailbox, resolved as
    /// listed, `flags` as its keywords; an email the server holds already
    /// (`alreadyExists`, RFC 8621 section 4.8) is filed there with them
    /// instead. Gives the email's id.
    async fn message_add(
        &mut self,
        io: Io<V>,
        mailbox: &str,
        message: &[u8],
        flags: &[PimFlag],
    ) -> Result<Option<String>> {
        let mailbox = self.resolve(io, mailbox).await?;
        let state = self.session(io).await?;
        let blob_id = upload(io, state, message).await?;
        let keywords = Vec::from_iter(flags.iter().map(jmap_keyword));
        let import = JmapEmailImportArgs {
            blob_id,
            mailbox_ids: BTreeMap::from([(mailbox.clone(), true)]),
            keywords: (!keywords.is_empty())
                .then(|| keywords.iter().map(|k| (k.clone(), true)).collect()),
            received_at: None,
        };

        let (session, auth) = state.context().map_err(failed)?;
        let imports = BTreeMap::from([(String::from("new"), import)]);
        let import = jmap_email_import(HTTP, &session, &auth, imports);
        let id = match state.run(io, import).await.map_err(failed)?.imported("new") {
            JmapEmailImported::Created(id) => return Ok(id),
            JmapEmailImported::Existing(id) => id,
            JmapEmailImported::Refused(err) => {
                return Err(set_refusal("Import JMAP message", &err));
            }
            JmapEmailImported::Missing => {
                return Err(backend("Email/import did not create the imported email"));
            }
        };

        let mut args = JmapEmailSetArgs::default();
        args.add_to_mailbox(id.clone(), mailbox);
        for keyword in keywords {
            args.set_keyword(id.clone(), keyword);
        }
        let set = jmap_email_set(HTTP, &session, &auth, args);
        let set = state.run(io, set).await.map_err(failed)?;
        let unfiled = format!("JMAP server holds the message as `{id}` but could not file it");

        match (set.not_updated.get(&id), set.updated.contains_key(&id)) {
            (Some(err), _) => Err(backend(format!(
                "{unfiled}: JMAP server refused the write{}",
                jmap_set_item_error_format(err)
            ))),
            (None, false) => Err(backend(unfiled)),
            (None, true) => Ok(Some(id)),
        }
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimFlagWrite<V> for JmapPimBackend {
    /// Writes `flags` as keywords on the emails of `ids` the mailbox,
    /// resolved as listed, holds, as an `Email/get` of their mailboxes
    /// tells, JMAP ids naming emails account-wide; then one `Email/set`.
    /// An email it could not read or did not update is an item error, a
    /// SetError coded by its type, `notFound` as not found.
    async fn flag_write(
        &mut self,
        io: Io<V>,
        mailbox: &str,
        ids: &[&str],
        flags: &[PimFlag],
        op: PimFlagOp,
    ) -> Result<PimFlagged> {
        let mailbox = self.resolve(io, mailbox).await?;
        let (found, errors) = self.held(io, &mailbox, ids).await?;
        if found.is_empty() {
            return Ok(PimFlagged { count: 0, errors });
        }

        let keywords = Vec::from_iter(flags.iter().map(jmap_keyword));
        let mut args = JmapEmailSetArgs::default();
        for id in found.into_keys() {
            let keywords = keywords.iter();
            match op {
                PimFlagOp::Add => keywords.for_each(|k| _ = args.set_keyword(&id, k)),
                PimFlagOp::Remove => keywords.for_each(|k| _ = args.unset_keyword(&id, k)),
                PimFlagOp::Set => {
                    let keywords = keywords.map(|k| (k.clone(), true));
                    args.replace_keywords(id, keywords.collect());
                }
            }
        }

        let done = self.email_set(io, args, errors).await?;
        let (count, errors) = (done.count, done.errors);
        Ok(PimFlagged { count, errors })
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimMessageCopy<V> for JmapPimBackend {
    /// Adds the mailbox `to` to the emails of `ids` the mailbox `from`
    /// holds, both resolved as listed, in one `Email/set`.
    async fn message_copy(
        &mut self,
        io: Io<V>,
        from: &str,
        to: &str,
        ids: &[&str],
    ) -> Result<PimMessagesDone> {
        let from = self.resolve(io, from).await?;
        let to = self.resolve(io, to).await?;
        let (found, errors) = self.held(io, &from, ids).await?;
        if found.is_empty() {
            return Ok(PimMessagesDone { count: 0, errors });
        }

        let mut args = JmapEmailSetArgs::default();
        for id in found.into_keys() {
            args.add_to_mailbox(id, &to);
        }
        self.email_set(io, args, errors).await
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimMessageMove<V> for JmapPimBackend {
    /// Swaps the mailbox `from` for `to` on the emails of `ids` `from`
    /// holds, both resolved as listed, in one `Email/set`; a move onto
    /// `from` itself writes nothing, its removal winning over the addition.
    async fn message_move(
        &mut self,
        io: Io<V>,
        from: &str,
        to: &str,
        ids: &[&str],
    ) -> Result<PimMessagesDone> {
        let from = self.resolve(io, from).await?;
        let to = self.resolve(io, to).await?;
        let (found, errors) = self.held(io, &from, ids).await?;
        if found.is_empty() || from == to {
            let count = found.len();
            return Ok(PimMessagesDone { count, errors });
        }

        let mut args = JmapEmailSetArgs::default();
        for id in found.into_keys() {
            args.add_to_mailbox(&id, &to);
            args.remove_from_mailbox(id, &from);
        }
        self.email_set(io, args, errors).await
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimMessageTrash<V> for JmapPimBackend {
    /// The mailbox carrying the `trash` role, refused when several do.
    async fn mailbox_trash(&mut self, io: Io<V>) -> Result<Option<String>> {
        let (listed, _) = self.mailboxes(io).await?;
        let listed = listed
            .iter()
            .map(|m| (m.id.as_deref().unwrap_or_default(), role(m)));
        pim_mailbox_role(PimMailboxRole::Trash, listed)
    }

    async fn mailbox_resolve(&mut self, io: Io<V>, mailbox: &str) -> Result<String> {
        self.resolve(io, mailbox).await
    }

    /// Takes the emails of `ids` the mailbox holds out of it in one
    /// `Email/set`: one held there alone destroyed, one held elsewhere too
    /// only leaving it.
    async fn message_expunge(
        &mut self,
        io: Io<V>,
        mailbox: &str,
        ids: &[&str],
    ) -> Result<PimMessagesDeleted> {
        let (found, errors) = self.held(io, mailbox, ids).await?;
        let done = match found.is_empty() {
            true => PimMessagesDone { count: 0, errors },
            false => {
                let mut args = JmapEmailSetArgs::default();
                for (id, mailboxes) in found {
                    let mut others = mailboxes.iter().filter(|(other, _)| *other != mailbox);
                    match others.any(|(_, held)| *held) {
                        true => _ = args.remove_from_mailbox(id, mailbox),
                        false => _ = args.destroy(id),
                    }
                }
                self.email_set(io, args, errors).await?
            }
        };

        Ok(PimMessagesDeleted {
            deletion: PimDeletion::Removed,
            count: done.count,
            errors: done.errors,
        })
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimVacationGet<V> for JmapPimBackend {
    /// The auto-reply (`VacationResponse/get`), off with nothing set when
    /// the server holds none, its dates brought to UTC.
    async fn vacation_get(&mut self, io: Io<V>) -> Result<PimVacation> {
        let state = self.vacation_session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;
        let get = jmap_vacation_response_get(HTTP, &session, &auth);
        let output = state.run(io, get).await.map_err(failed)?;
        let Some(vacation) = output.vacation_response else {
            return Ok(PimVacation::default());
        };

        let date = |value: String| match DateTime::parse_from_rfc3339(&value) {
            Ok(date) => pim_vacation_date(date.with_timezone(&Utc)),
            Err(_) => value,
        };
        Ok(PimVacation {
            enabled: vacation.is_enabled,
            start: vacation.from_date.map(date),
            end: vacation.to_date.map(date),
            subject: vacation.subject,
            text: vacation.text_body,
            html: vacation.html_body,
        })
    }
}

impl<V: NetIo + Yields<ProcessExec>> PimVacationSet<V> for JmapPimBackend {
    /// Updates what `patch` names (`VacationResponse/set`), then reads the
    /// auto-reply again.
    async fn vacation_set(&mut self, io: Io<V>, patch: PimVacationPatch) -> Result<PimVacation> {
        let state = self.vacation_session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;
        let update = JmapVacationResponseUpdate {
            is_enabled: patch.enabled,
            from_date: patch.start.map(|date| date.map(pim_vacation_date)),
            to_date: patch.end.map(|date| date.map(pim_vacation_date)),
            subject: patch.subject,
            text_body: patch.text,
            html_body: patch.html,
        };
        let set = jmap_vacation_response_set(HTTP, &session, &auth, update);
        state.run(io, set).await.map_err(failed)?;
        self.vacation_get(io).await
    }
}

/// The JMAP keyword of a flag (RFC 8621 section 4.1.1): an IANA one in
/// lowercase, `$` first, any other as spelled.
pub fn jmap_keyword(flag: &PimFlag) -> String {
    match flag.iana {
        Some(iana) => format!("${}", PimFlag::from_iana(iana).raw[1..].to_lowercase()),
        None => flag.raw.clone(),
    }
}

/// A date clause rechecked on the fetched `sentAt`.
enum Check {
    /// Sent on that day.
    Date(NaiveDate),
    /// Sent after that day.
    AfterDate(NaiveDate),
    /// Sent before that day.
    BeforeDate(NaiveDate),
    /// Sent after that instant.
    AfterInstant(DateTime<FixedOffset>),
    /// Sent before that instant.
    BeforeInstant(DateTime<FixedOffset>),
}

/// One filter condition.
fn condition(filter: JmapEmailFilter) -> JmapFilter<JmapEmailFilter> {
    JmapFilter::Condition(filter)
}

/// The JMAP filter of a search filter. With `checks`, on the chain of
/// `and` from the root, a date widens to its day's earliest instant in
/// any offset and pushes its [`Check`]; without, it reads the
/// `receivedAt`.
fn email_filter(
    filter: &PimSearchFilter,
    mut checks: Option<&mut Vec<Check>>,
) -> JmapFilter<JmapEmailFilter> {
    use PimSearchFilter as Q;

    let text = |text: &PimSearchText| Some(text.text.clone());
    match filter {
        Q::And(left, right) => JmapFilter::and(vec![
            email_filter(left, checks.as_deref_mut()),
            email_filter(right, checks),
        ]),
        Q::Or(left, right) => {
            JmapFilter::or(vec![email_filter(left, None), email_filter(right, None)])
        }
        Q::Not(inner) => JmapFilter::not(vec![email_filter(inner, None)]),
        Q::Text(pattern) => condition(JmapEmailFilter {
            text: text(pattern),
            ..Default::default()
        }),
        Q::From(pattern) => condition(JmapEmailFilter {
            from: text(pattern),
            ..Default::default()
        }),
        Q::To(pattern) => condition(JmapEmailFilter {
            to: text(pattern),
            ..Default::default()
        }),
        Q::Cc(pattern) => condition(JmapEmailFilter {
            cc: text(pattern),
            ..Default::default()
        }),
        Q::Bcc(pattern) => condition(JmapEmailFilter {
            bcc: text(pattern),
            ..Default::default()
        }),
        Q::Address(pattern) => JmapFilter::or(vec![
            condition(JmapEmailFilter {
                from: text(pattern),
                ..Default::default()
            }),
            condition(JmapEmailFilter {
                to: text(pattern),
                ..Default::default()
            }),
            condition(JmapEmailFilter {
                cc: text(pattern),
                ..Default::default()
            }),
            condition(JmapEmailFilter {
                bcc: text(pattern),
                ..Default::default()
            }),
        ]),
        Q::Subject(pattern) => condition(JmapEmailFilter {
            subject: text(pattern),
            ..Default::default()
        }),
        Q::Body(pattern) => condition(JmapEmailFilter {
            body: text(pattern),
            ..Default::default()
        }),
        Q::Flag(flag) => condition(JmapEmailFilter {
            has_keyword: Some(jmap_keyword(flag)),
            ..Default::default()
        }),
        Q::Attachment => condition(JmapEmailFilter {
            has_attachment: Some(true),
            ..Default::default()
        }),
        Q::MessageId(_) => JmapFilter::not(vec![condition(JmapEmailFilter::default())]),
        Q::Date(day) => match checks {
            Some(checks) => {
                checks.push(Check::Date(*day));
                condition(JmapEmailFilter {
                    after: Some(earliest_start(*day)),
                    ..Default::default()
                })
            }
            None => condition(JmapEmailFilter {
                after: Some(utc_midnight(*day)),
                before: Some(utc_midnight(next_day(*day))),
                ..Default::default()
            }),
        },
        Q::AfterDate(day) => match checks {
            Some(checks) => {
                checks.push(Check::AfterDate(*day));
                condition(JmapEmailFilter {
                    after: Some(earliest_start(next_day(*day))),
                    ..Default::default()
                })
            }
            None => condition(JmapEmailFilter {
                after: Some(utc_midnight(next_day(*day))),
                ..Default::default()
            }),
        },
        Q::BeforeDate(day) => match checks {
            Some(checks) => {
                checks.push(Check::BeforeDate(*day));
                condition(JmapEmailFilter::default())
            }
            None => condition(JmapEmailFilter {
                before: Some(utc_midnight(*day)),
                ..Default::default()
            }),
        },
        Q::AfterInstant(instant) => {
            if let Some(checks) = checks {
                checks.push(Check::AfterInstant(*instant));
            }
            condition(JmapEmailFilter {
                after: Some(utc_instant(instant)),
                ..Default::default()
            })
        }
        Q::BeforeInstant(instant) => match checks {
            Some(checks) => {
                checks.push(Check::BeforeInstant(*instant));
                condition(JmapEmailFilter::default())
            }
            None => condition(JmapEmailFilter {
                before: Some(utc_instant(instant)),
                ..Default::default()
            }),
        },
    }
}

/// The day after `date`, `date` itself at the end of the calendar.
fn next_day(date: NaiveDate) -> NaiveDate {
    date.succ_opt().unwrap_or(date)
}

/// The midnight of `date` in UTC, as a JMAP UTCDate.
fn utc_midnight(date: NaiveDate) -> String {
    format!(
        "{:04}-{:02}-{:02}T00:00:00Z",
        date.year(),
        date.month(),
        date.day()
    )
}

/// An instant as a JMAP UTCDate.
fn utc_instant(instant: &DateTime<FixedOffset>) -> String {
    instant.naive_utc().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The first instant of `date` in any offset, UTC+14:00 being the
/// easternmost: 10:00 UTC the day before.
fn earliest_start(date: NaiveDate) -> String {
    let start = date.and_time(NaiveTime::MIN) - TimeDelta::hours(14);
    start.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

/// The role of a mailbox, one no registry knows kept as spelled.
fn role(mailbox: &JmapMailbox) -> Option<PimMailboxRole> {
    let role = mailbox.role.as_ref()?;
    Some(PimMailboxRole::parse(&role.to_string()))
}

/// Uploads `message` as a `message/rfc822` blob, giving its id.
async fn upload<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    message: &[u8],
) -> Result<String> {
    let (session, auth) = state.context().map_err(failed)?;
    let account = session.primary_account_id_for(JMAP_MAIL_CAPABILITY);
    let text = "Resolved JMAP upload URL is invalid";
    let url = session.resolve_upload_url(&account);
    let url = url.map_err(|err| backend(err).wrap(PimErrorCode::Backend, text))?;
    let upload = jmap_blob_upload(HTTP, &auth, &url, "message/rfc822", message.to_vec());
    Ok(state.run(io, upload).await.map_err(failed)?.blob_id)
}

/// The envelope of an `Email/get` object, its date the `sentAt`.
fn envelope(email: JmapEmail) -> PimEnvelope {
    let keywords = email.keywords.unwrap_or_default().into_iter();
    let flags = keywords.filter_map(|(keyword, set)| set.then(|| PimFlag::from_raw(keyword)));
    let addresses = |list: Option<Vec<JmapEmailAddress>>| {
        let list = list.unwrap_or_default().into_iter();
        Vec::from_iter(list.map(|a| PimAddress {
            name: a.name,
            email: a.email,
        }))
    };
    let message_ids = email.message_id.unwrap_or_default();
    let in_reply_to = email.in_reply_to.unwrap_or_default();
    let date = |date: String| DateTime::parse_from_rfc3339(date.trim()).ok();

    PimEnvelope {
        id: email.id.unwrap_or_default(),
        message_id: message_ids.iter().find_map(|id| pim_message_id(id)),
        in_reply_to: Vec::from_iter(in_reply_to.iter().filter_map(|id| pim_message_id(id))),
        flags: pim_flags(flags),
        subject: email.subject,
        from: addresses(email.from),
        to: addresses(email.to),
        date: email.sent_at.and_then(date),
        size: email.size,
        has_attachment: email.has_attachment,
    }
}

/// The item error of each object a get could not deserialize, under
/// `code`, what the deserialization said as its source.
fn unreadable(objects: Vec<JmapUnparsed>, code: PimErrorCode) -> Vec<(Option<String>, PimError)> {
    let errors = objects.into_iter().map(|object| {
        let err = PimError::new(code, jmap_text_sanitize(&object.error));
        (
            object.id,
            err.wrap(code, "Cannot read the object the JMAP server answered"),
        )
    });
    errors.collect()
}

/// A request that failed, coded by the first refusal of its chain: HTTP
/// 403 or a method error `forbidden` `permission-denied`, HTTP 429
/// `rate-limited`, else `backend`.
fn failed(err: JmapClientError) -> PimError {
    let wrapped: Option<&(dyn Error + 'static)> = match &err {
        JmapClientError::Send(err) => Some(err),
        JmapClientError::SessionGet(err) => Some(err),
        JmapClientError::BlobUpload(err) => Some(err),
        JmapClientError::BlobDownload(err) => Some(err),
        _ => None,
    };
    let status = |cause: &(dyn Error + 'static)| {
        if let Some(JmapSendError::HttpStatus(status) | JmapSendError::Request { status, .. }) =
            cause.downcast_ref()
        {
            return Some(*status);
        }
        if let Some(JmapSessionGetError::HttpStatus(status)) = cause.downcast_ref() {
            return Some(*status);
        }
        if let Some(JmapBlobUploadError::HttpStatus(status)) = cause.downcast_ref() {
            return Some(*status);
        }
        if let Some(JmapBlobDownloadError::HttpStatus(status)) = cause.downcast_ref() {
            return Some(*status);
        }
        let forbidden = matches!(
            cause.downcast_ref(),
            Some(JmapMethodError::Forbidden { .. })
        );
        forbidden.then_some(403)
    };

    let causes = iter::successors(err.source(), |err| (*err).source());
    let mut chain = wrapped.into_iter().chain(causes);
    let code = chain.find_map(|cause| match status(cause)? {
        403 => Some(PimErrorCode::PermissionDenied),
        429 => Some(PimErrorCode::RateLimited),
        _ => None,
    });
    PimError::caused(code.unwrap_or(PimErrorCode::Backend), &err)
}

/// A send that failed: refused recipients under `recipient-refused`, a
/// refused import or submission coded by its SetError, a failed request
/// as [`failed`] codes it.
fn refused(err: JmapEmailSendError) -> PimError {
    match err {
        JmapEmailSendError::Import(err) => failed(JmapClientError::EmailImport(err)),
        JmapEmailSendError::Submit(err) => failed(JmapClientError::EmailSubmissionSet(err)),
        JmapEmailSendError::Refused(JmapEmailSubmissionSetItemError::InvalidRecipients {
            ..
        }) => PimError::new(PimErrorCode::RecipientRefused, err.to_string()),
        JmapEmailSendError::ImportRefused(item) => set_refusal("Import JMAP message", &item),
        JmapEmailSendError::Refused(item) => set_refusal("Submit JMAP message", &item),
        _ => PimError::caused(PimErrorCode::Backend, &err),
    }
}

/// The refusal of a write, worded `<what> error` and the SetError, coded
/// by its type (RFC 8620 section 5.3): `forbidden`, `overQuota`,
/// `rateLimit`.
fn set_refusal(what: &str, err: &impl JmapSetItemError) -> PimError {
    PimError::new(
        set_code(err),
        format!("{what} error{}", jmap_set_item_error_format(err)),
    )
}

/// The code of a SetError, by its type: `forbidden`, `overQuota`,
/// `rateLimit`, else `backend`.
fn set_code(err: &impl JmapSetItemError) -> PimErrorCode {
    match err.type_name() {
        "forbidden" => PimErrorCode::PermissionDenied,
        "overQuota" => PimErrorCode::QuotaExceeded,
        "rateLimit" => PimErrorCode::RateLimited,
        _ => PimErrorCode::Backend,
    }
}

/// A failure the server gave no reason for, under `backend`.
fn backend(text: impl ToString) -> PimError {
    PimError::new(PimErrorCode::Backend, text)
}
