//! # PIM
//!
//! JMAP as a backend of io-pim's contract: [`JmapPimBackend`] lists the
//! mailboxes and the envelopes of an account, adds a message to a mailbox
//! and submits one, over the session resource and the HTTP connections it
//! keeps between calls, its credentials resolved through io-pim's secret
//! when the session is read.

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
use chrono::DateTime;
use io_free::{io::Io, vocab::Yields};
use io_http::coroutine::Http;
use io_net::NetIo;
use io_pim::{
    error::{PimError, PimErrorCode, Result},
    mail::{
        envelope::{PimAddress, PimEnvelope, PimEnvelopeList, PimEnvelopes},
        flag::{PimFlag, pim_flags},
        header::pim_message_id,
        mailbox::{
            PimMailbox, PimMailboxCreate, PimMailboxDelete, PimMailboxList, PimMailboxRename,
            PimMailboxRole, PimMailboxes,
        },
        message::{PimMessageAdd, PimSubmit},
    },
    secret::PimSecret,
};
use io_process::ProcessExec;
use secrecy::ExposeSecret;
use url::Url;

use crate::{
    client::{JmapClientState, error::JmapClientError},
    rfc8620::{
        blob_upload::{JmapBlobUploadError, jmap_blob_upload},
        error::{
            JmapMethodError, JmapSetItemError, jmap_set_item_error_format, jmap_text_sanitize,
        },
        get::JmapUnparsed,
        query::jmap_query_page_follows,
        send::JmapSendError,
        session_get::{JmapSessionGetError, jmap_session_get},
    },
    rfc8621::{
        JMAP_MAIL_CAPABILITY,
        email::{
            JmapEmail, JmapEmailAddress, JmapEmailProperty,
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
            JmapMailbox,
            get::jmap_mailbox_get,
            set::{
                JmapMailboxCreate, JmapMailboxSetArgs, JmapMailboxSetOutput, JmapMailboxUpdate,
                jmap_mailbox_set,
            },
        },
    },
};

/// The vocabulary the coroutines run with inside the HTTP layer.
const HTTP: Io<Http> = Io::new();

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

    /// Every mailbox (`Mailbox/get`), sorted as RFC 8621 section 2.1 has
    /// clients show them, by `sortOrder` then name, the server's order
    /// changing from one of its runs to the next; and each object that
    /// does not deserialize.
    async fn mailboxes<V: NetIo + Yields<ProcessExec>>(
        &mut self,
        io: Io<V>,
    ) -> Result<(Vec<JmapMailbox>, Vec<JmapUnparsed>)> {
        let state = self.session(io).await?;
        let (session, auth) = state.context().map_err(failed)?;
        let get = jmap_mailbox_get(HTTP, &session, &auth, Default::default());
        let mut output = state.run(io, get).await.map_err(failed)?;
        output
            .mailboxes
            .sort_by(|a, b| (a.sort_order, &a.name).cmp(&(b.sort_order, &b.name)));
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
        if listed.iter().any(|m| m.id.as_deref() == Some(mailbox)) {
            return Ok(mailbox.to_string());
        }

        let ids = |keep: &dyn Fn(&JmapMailbox) -> bool| {
            let kept = listed.iter().filter(|m| keep(m));
            Vec::from_iter(kept.filter_map(|m| m.id.clone()))
        };
        let named = ids(&|m| m.name.as_deref() == Some(mailbox));
        let known = PimMailboxRole::known(mailbox);
        let roled = ids(&|m| known.is_some() && role(m) == known);

        match (named.as_slice(), roled.as_slice()) {
            ([id], _) | ([], [id]) => Ok(id.clone()),
            ([], []) => Err(PimError::new(
                PimErrorCode::MailboxNotFound,
                format!("Mailbox `{mailbox}` not found"),
            )),
            ([], ids) => Err(backend(format!(
                "Several mailboxes carry the `{role}` role ({}): pass the mailbox id, or set \
                `mailbox.alias.{role}` in your configuration",
                ids.join(", "),
                role = known.map_or("", PimMailboxRole::name),
            ))),
            (ids, _) => Err(backend(format!(
                "Several mailboxes are named `{mailbox}` ({}): pass the mailbox id",
                ids.join(", ")
            ))),
        }
    }
}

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
            let format = jmap_set_item_error_format(&err);
            let refused = set_refusal(
                format!("Create JMAP mailbox `{name}` error{format}"),
                err.type_name(),
            );
            let sibling = self.mailboxes(io).await.is_ok_and(|(listed, _)| {
                let named = |m: &JmapMailbox| m.name.as_deref() == Some(name);
                listed.iter().any(|m| named(m) && m.parent_id == parent)
            });
            return Err(match sibling {
                true => PimError {
                    code: PimErrorCode::MailboxDuplicate,
                    text: format!("Cannot create mailbox `{name}`: it exists already"),
                    sources: vec![refused.text],
                },
                false => refused,
            });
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
            Some(err) => {
                let format = jmap_set_item_error_format(err);
                let text = format!("Rename JMAP mailbox `{id}` error{format}");
                Err(set_refusal(text, err.type_name()))
            }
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
            Some(err) => {
                let format = jmap_set_item_error_format(err);
                let text = format!("Delete JMAP mailbox `{id}` error{format}");
                Err(set_refusal(text, err.type_name()))
            }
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
            properties: Some(vec![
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
            ]),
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

impl<V: NetIo + Yields<ProcessExec>> PimSubmit<V> for JmapPimBackend {
    /// Refused when the session lacks the submission capability (RFC 8621
    /// section 7); else uploaded and sent by io-jmap's send under the
    /// identity, staged in the drafts mailbox and moved to the sent one,
    /// each configured, else the first listed, by role for the mailboxes.
    /// The server reads the envelope off the header.
    async fn submit(&mut self, io: Io<V>, message: &[u8]) -> Result<()> {
        let config = &self.config;
        let identity = config.identity_id.clone();
        let (mut drafts, mut sent) = (
            config.drafts_mailbox_id.clone(),
            config.sent_mailbox_id.clone(),
        );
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
                match role(&mailbox) {
                    Some(PimMailboxRole::Drafts) if drafts.is_none() => drafts = mailbox.id,
                    Some(PimMailboxRole::Sent) if sent.is_none() => sent = mailbox.id,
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
        state
            .run(io, send)
            .await
            .map_err(failed)?
            .map_err(refused)?;
        Ok(())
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
        let keywords = Vec::from_iter(flags.iter().map(|flag| match flag.iana {
            Some(iana) => format!("${}", PimFlag::from_iana(iana).raw[1..].to_lowercase()),
            None => flag.raw.clone(),
        }));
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
                let text = format!(
                    "Import JMAP message error{}",
                    jmap_set_item_error_format(&err)
                );
                return Err(set_refusal(text, err.type_name()));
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

/// The role of a mailbox, `None` for one no registry knows.
fn role(mailbox: &JmapMailbox) -> Option<PimMailboxRole> {
    let role = mailbox.role.as_ref()?;
    PimMailboxRole::known(&role.to_string())
}

/// Uploads `message` as a `message/rfc822` blob, giving its id.
async fn upload<V: NetIo>(
    io: Io<V>,
    state: &mut JmapClientState,
    message: &[u8],
) -> Result<String> {
    let (session, auth) = state.context().map_err(failed)?;
    let account = session.primary_account_id_for(JMAP_MAIL_CAPABILITY);
    let url = session.resolve_upload_url(&account).map_err(|err| {
        let mut invalid = backend("Resolved JMAP upload URL is invalid");
        invalid.sources.push(err.to_string());
        invalid
    })?;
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

    PimEnvelope {
        id: email.id.unwrap_or_default(),
        message_id: message_ids.iter().find_map(|id| pim_message_id(id)),
        in_reply_to: in_reply_to
            .iter()
            .filter_map(|id| pim_message_id(id))
            .collect(),
        flags: pim_flags(flags),
        subject: email.subject,
        from: addresses(email.from),
        to: addresses(email.to),
        date: email
            .sent_at
            .and_then(|date| DateTime::parse_from_rfc3339(date.trim()).ok()),
        size: email.size,
        has_attachment: email.has_attachment,
    }
}

/// The item error of each object a get could not deserialize, under
/// `code`, what the deserialization said as its source.
fn unreadable(objects: Vec<JmapUnparsed>, code: PimErrorCode) -> Vec<(Option<String>, PimError)> {
    let errors = objects.into_iter().map(|object| {
        let mut err = PimError::new(code, "Cannot read the object the JMAP server answered");
        err.sources.push(jmap_text_sanitize(&object.error));
        (object.id, err)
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
        JmapEmailSendError::ImportRefused(ref item) => {
            set_refusal(err.to_string(), item.type_name())
        }
        JmapEmailSendError::Refused(ref item) => set_refusal(err.to_string(), item.type_name()),
        _ => PimError::caused(PimErrorCode::Backend, &err),
    }
}

/// The refusal of a write worded `text`, coded by its SetError `kind`
/// (RFC 8620 section 5.3): `forbidden`, `overQuota`, `rateLimit`.
fn set_refusal(text: String, kind: &str) -> PimError {
    let code = match kind {
        "forbidden" => PimErrorCode::PermissionDenied,
        "overQuota" => PimErrorCode::QuotaExceeded,
        "rateLimit" => PimErrorCode::RateLimited,
        _ => PimErrorCode::Backend,
    };
    PimError::new(code, text)
}

/// A failure the server gave no reason for, under `backend`.
fn backend(text: impl ToString) -> PimError {
    PimError::new(PimErrorCode::Backend, text)
}
