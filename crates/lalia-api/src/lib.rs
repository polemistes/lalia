// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Robert Emil Berge

//! The one way into the core. The UI (over Tauri IPC or the dev HTTP bridge)
//! and the CLI send a [`Command`] to [`dispatch`] and get back a
//! [`Response`] or an [`ApiError`].
//!
//! The TypeScript types in `app/src/generated/` are produced from these types
//! by `cargo test` (ts-rs). Never edit them by hand.

mod search;
mod types;

pub use lalia_core::accounts::{
    Account, AccountInput, AccountRemoval, AuthMethod, Security, ServerSettings,
};
pub use lalia_core::addresses::{AddressFilter, AddressList, CollectedAddress, PeopleSort};
pub use lalia_core::attachments::{
    SavedAttachment, SavedAttachments, ThumbnailReport, UnsavedAttachment,
};
pub use lalia_core::boxes::{JUNK_BOX_ID, MailBox, MailBoxInput, Placement, PlacementSource};
pub use lalia_core::bulk::{BulkAction, BulkRecord, BulkRequest, BulkResult, PurgeReport};
pub use lalia_core::contacts::{
    Contact, ContactAddress, ContactGroup, ContactInput, ContactList, ContactSuggestion,
    HarvestReport, VcardImportReport,
};
pub use lalia_core::device_sync::{DeviceSyncReport, DeviceSyncStatus};
pub use lalia_core::duplicates::{
    DuplicateGroup, DuplicateLevel, DuplicateMessage, DuplicateOptions, DuplicateOther,
    DuplicateReport, Place, PlaceKind,
};
pub use lalia_core::people::{
    FoundKind, FoundRecipient, GroupAddition, ParsedRecipient, PeopleRecipients,
};
pub use lalia_core::reader::{
    FlagChange, HeaderAddress, MessageAttachment, MessageDetail, MessagePlace,
};
pub use lalia_core::rules::{
    BoxAddition, Rule, RuleInput, RulePreview, RuleRun, RuleSuggestion, SuggestionKind, TagAddition,
};
pub use lalia_core::scope::{Scope, ScopeLocation};
pub use lalia_core::send::{
    Draft, DraftAttachment, DraftAttachmentInfo, Recipient, ReplyKind, SendReport,
};
pub use lalia_core::settings::{HtmlMail, Settings, Skin};
pub use lalia_core::sync::{
    Folder, FolderError, MoveReport, NewMail, NewMailMessage, OpPayload, OpState, PendingOp,
    ServerCopy, SyncReport,
};
pub use lalia_core::tags::{Tag, TagDeletion, TagInput, TagMark, UnknownKeyword};
pub use lalia_core::vcard::{VcardParam, VcardProperty};
pub use lalia_core::watch::{WatchStage, WatchState};
pub use search::*;
pub use types::*;

use std::sync::Arc;

use lalia_core::Core;

/// How long `watch` waits for news before it answers that there is none.
/// Short enough for any connection between the UI and here to stay open.
const WATCH_WAIT: std::time::Duration = std::time::Duration::from_secs(25);

/// Run blocking core work (disk, database) off the async executor.
async fn blocking<T, F>(core: &Arc<Core>, f: F) -> Result<T, ApiError>
where
    T: Send + 'static,
    F: FnOnce(&Core) -> lalia_core::Result<T> + Send + 'static,
{
    let core = core.clone();
    tokio::task::spawn_blocking(move || f(&core))
        .await
        .map_err(|e| ApiError {
            kind: ErrorKind::Internal,
            message: format!("task failed: {e}"),
        })?
        .map_err(Into::into)
}

/// A file the UI loads by URL: attachment content or a thumbnail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// The type to serve it as. Types that could run script in the
    /// app (HTML, SVG, XML, ...) are served as plain text or as bytes.
    pub mime_type: String,
    pub data: Vec<u8>,
}

/// Types served as they are; anything else is served as bytes, and text
/// types as plain text, so no attachment can run script in the app.
fn safe_mime(m: &str) -> &str {
    const SAFE: &[&str] = &[
        "image/png",
        "image/jpeg",
        "image/gif",
        "image/webp",
        "image/bmp",
        "image/tiff",
        "application/pdf",
        "text/plain",
        "audio/mpeg",
        "audio/ogg",
        "video/mp4",
        "video/webm",
    ];
    if SAFE.contains(&m) {
        m
    } else if m.starts_with("text/") {
        "text/plain"
    } else {
        "application/octet-stream"
    }
}

/// Load an asset by its path: `attachment/<id>` or `thumb/<name>`.
pub async fn asset(core: &Arc<Core>, path: &str) -> Result<Asset, ApiError> {
    let path = path.trim_start_matches('/');
    let invalid = || ApiError {
        kind: ErrorKind::NotFound,
        message: "no such asset".into(),
    };
    if let Some(id) = path.strip_prefix("attachment/") {
        let id: i64 = id.parse().map_err(|_| invalid())?;
        let c = blocking(core, move |c| c.attachment_content(id)).await?;
        Ok(Asset {
            mime_type: safe_mime(&c.mime_type).to_owned(),
            data: c.data,
        })
    } else if let Some(name) = path.strip_prefix("thumb/") {
        let name = name.to_owned();
        let data = blocking(core, move |c| {
            let p = c.thumbnail_path(&name)?;
            std::fs::read(p).map_err(|e| lalia_core::Error::io("reading a thumbnail", e))
        })
        .await?;
        let mime = if data.starts_with(b"\x89PNG") {
            "image/png"
        } else {
            "image/jpeg"
        };
        Ok(Asset {
            mime_type: mime.to_owned(),
            data,
        })
    } else {
        Err(invalid())
    }
}

/// Run one command against the core.
pub async fn dispatch(core: &Arc<Core>, cmd: Command) -> Result<Response, ApiError> {
    match cmd {
        Command::Ping => Ok(Response::Pong {
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }),
        Command::Status => Ok(Response::Status(
            blocking(core, |c| c.status()).await?.into(),
        )),
        Command::Import {
            path,
            kind,
            dry_run,
            limit,
        } => {
            let opts = lalia_core::import::ImportOptions {
                kind: kind.map(Into::into),
                dry_run,
                limit,
            };
            let report =
                blocking(core, move |c| c.import(std::path::Path::new(&path), &opts)).await?;
            Ok(Response::Import(report.into()))
        }
        Command::Search {
            query,
            target,
            offset,
            limit,
            counts,
            scope,
        } => {
            let opts = lalia_core::query::SearchOptions {
                target: target.into(),
                offset,
                limit,
                counts,
                scope,
                ..Default::default()
            };
            let r = blocking(core, move |c| c.search(&query, &opts)).await?;
            Ok(Response::Search(r.into()))
        }
        Command::ListViews => {
            let v = blocking(core, |c| c.list_views()).await?;
            Ok(Response::Views(v.into_iter().map(Into::into).collect()))
        }
        Command::GetView { id } => Ok(Response::View(
            blocking(core, move |c| c.get_view(&id)).await?.into(),
        )),
        Command::SaveView(input) => {
            let input = input.into();
            Ok(Response::View(
                blocking(core, move |c| c.save_view(&input)).await?.into(),
            ))
        }
        Command::DeleteView { id } => {
            blocking(core, move |c| c.delete_view(&id)).await?;
            Ok(Response::Done)
        }
        Command::RunView {
            id,
            query,
            offset,
            limit,
            scope,
        } => {
            let r = blocking(core, move |c| {
                c.run_view(&id, query.as_deref(), &scope, offset, limit)
            })
            .await?;
            Ok(Response::Search(r.into()))
        }
        Command::ParseQuery { text } => Ok(Response::Query(
            lalia_core::query::parse(&text)
                .map_err(ApiError::from)?
                .into(),
        )),
        Command::PrintQuery { query } => {
            let q: lalia_core::query::Query = query.try_into()?;
            Ok(Response::QueryText {
                text: lalia_core::query::print(&q),
            })
        }
        Command::ListBoxes => Ok(Response::MailBoxes(
            blocking(core, |c| c.list_boxes()).await?,
        )),
        Command::SaveBox(input) => Ok(Response::MailBox(
            blocking(core, move |c| c.save_box(&input)).await?,
        )),
        Command::DeleteBox { id } => {
            blocking(core, move |c| c.delete_box(&id)).await?;
            Ok(Response::Done)
        }
        Command::OrderBoxes { ids } => {
            blocking(core, move |c| c.order_boxes(&ids)).await?;
            Ok(Response::Done)
        }
        Command::MoveToBox {
            target,
            message_ids,
        } => Ok(Response::Count {
            count: blocking(core, move |c| c.move_to_box(&target, &message_ids)).await?,
        }),
        Command::ToInbox { message_ids } => Ok(Response::Count {
            count: blocking(core, move |c| c.to_inbox(&message_ids)).await?,
        }),
        Command::ListRules => Ok(Response::Rules(blocking(core, |c| c.list_rules()).await?)),
        Command::SaveRule(input) => Ok(Response::Rule(
            blocking(core, move |c| c.save_rule(&input)).await?,
        )),
        Command::DeleteRule { id, remove_members } => Ok(Response::Count {
            count: blocking(core, move |c| c.delete_rule(&id, remove_members)).await?,
        }),
        Command::OrderRules { ids } => {
            blocking(core, move |c| c.order_rules(&ids)).await?;
            Ok(Response::Done)
        }
        Command::RunRules { rule, dry_run } => Ok(Response::RuleRun(
            blocking(core, move |c| c.run_rules(rule.as_deref(), dry_run)).await?,
        )),
        Command::PreviewRule(input) => Ok(Response::RulePreview(
            blocking(core, move |c| c.preview_rule(&input)).await?,
        )),
        Command::SuggestRules { message_id } => Ok(Response::RuleSuggestions(
            blocking(core, move |c| c.suggest_rules(message_id)).await?,
        )),
        Command::ListTags => Ok(Response::Tags(blocking(core, |c| c.list_tags()).await?)),
        Command::SaveTag(input) => Ok(Response::Tag(
            blocking(core, move |c| c.save_tag(&input)).await?,
        )),
        Command::DeleteTag { id, dry_run } => Ok(Response::TagDeletion(
            blocking(core, move |c| c.delete_tag(&id, dry_run)).await?,
        )),
        Command::OrderTags { ids } => {
            blocking(core, move |c| c.order_tags(&ids)).await?;
            Ok(Response::Done)
        }
        Command::TagMessages { tag, message_ids } => Ok(Response::Count {
            count: blocking(core, move |c| c.tag_messages(&tag, &message_ids)).await?,
        }),
        Command::UntagMessages { tag, message_ids } => Ok(Response::Count {
            count: blocking(core, move |c| c.untag_messages(&tag, &message_ids)).await?,
        }),
        Command::UnknownKeywords => Ok(Response::UnknownKeywords(
            blocking(core, |c| c.unknown_keywords()).await?,
        )),
        Command::AdoptKeyword { keyword, name } => Ok(Response::Tag(
            blocking(core, move |c| c.adopt_keyword(&keyword, name.as_deref())).await?,
        )),
        Command::ReadMessage {
            id,
            allow_remote,
            restyled,
        } => Ok(Response::Message(Box::new(
            blocking(core, move |c| c.read_message_as(id, allow_remote, restyled)).await?,
        ))),
        Command::SetFlags(change) => Ok(Response::Count {
            count: blocking(core, move |c| c.set_flags(&change)).await?,
        }),
        Command::FindDuplicates(opts) => Ok(Response::Duplicates(
            blocking(core, move |c| c.find_duplicates(&opts)).await?,
        )),
        Command::TrashDuplicates { query, dry_run } => Ok(Response::Bulk(
            blocking(core, move |c| c.trash_duplicates(query.as_deref(), dry_run)).await?,
        )),
        Command::Bulk(req) => Ok(Response::Bulk(blocking(core, move |c| c.bulk(&req)).await?)),
        Command::UndoBulk { action_id } => Ok(Response::Bulk(
            blocking(core, move |c| c.undo_bulk(action_id)).await?,
        )),
        Command::ListBulkActions { limit } => Ok(Response::BulkActions(
            blocking(core, move |c| c.list_bulk_actions(limit)).await?,
        )),
        Command::EmptyTrash {
            older_than_days,
            dry_run,
        } => Ok(Response::Purge(
            blocking(core, move |c| c.empty_trash(older_than_days, dry_run)).await?,
        )),
        Command::GetSettings => Ok(Response::Settings(blocking(core, |c| c.settings()).await?)),
        Command::SaveSettings(s) => {
            blocking(core, move |c| c.save_settings(&s)).await?;
            Ok(Response::Done)
        }
        Command::AttachmentFileName { id } => Ok(Response::FileName {
            name: blocking(core, move |c| c.attachment_file_name(id)).await?,
        }),
        Command::SaveAttachment { id, path, replace } => Ok(Response::SavedAttachment(
            blocking(core, move |c| {
                c.save_attachment(id, std::path::Path::new(&path), replace)
            })
            .await?,
        )),
        Command::SaveAttachments { ids, folder } => Ok(Response::SavedAttachments(
            blocking(core, move |c| {
                c.save_attachments(&ids, std::path::Path::new(&folder))
            })
            .await?,
        )),
        Command::MakeThumbnails { limit } => Ok(Response::Thumbnails(
            blocking(core, move |c| c.make_thumbnails(limit)).await?,
        )),
        Command::EnsureThumbnail { id } => Ok(Response::Thumbnail {
            name: blocking(core, move |c| c.ensure_thumbnail(id)).await?,
        }),
        Command::ListContacts {
            text,
            group,
            sort,
            offset,
            limit,
        } => Ok(Response::Contacts(
            blocking(core, move |c| {
                c.list_contacts(&text, group.as_deref(), sort, offset, limit)
            })
            .await?,
        )),
        Command::GetContact { id } => Ok(Response::Contact(
            blocking(core, move |c| c.get_contact(&id)).await?,
        )),
        Command::SaveContact(input) => Ok(Response::Contact(
            blocking(core, move |c| c.save_contact(&input)).await?,
        )),
        Command::DeleteContact { id } => {
            blocking(core, move |c| c.delete_contact(&id)).await?;
            Ok(Response::Done)
        }
        Command::ContactForAddress { address } => Ok(Response::MaybeContact {
            contact: blocking(core, move |c| c.contact_for_address(&address)).await?,
        }),
        Command::MergeContacts { target, others } => Ok(Response::Contact(
            blocking(core, move |c| c.merge_contacts(&target, &others)).await?,
        )),
        Command::MergeCandidates => Ok(Response::ContactSets {
            sets: blocking(core, |c| c.merge_candidates()).await?,
        }),
        Command::ListContactGroups => Ok(Response::ContactGroups(
            blocking(core, |c| c.list_contact_groups()).await?,
        )),
        Command::SuggestRecipients {
            text,
            exclude,
            limit,
        } => Ok(Response::FoundRecipients(
            blocking(core, move |c| c.suggest_recipients(&text, &exclude, limit)).await?,
        )),
        Command::RecipientsOf { people, recipients } => Ok(Response::PeopleRecipients(
            blocking(core, move |c| c.recipients_of(&people, &recipients)).await?,
        )),
        Command::ParseRecipients { text } => Ok(Response::ParsedRecipients(
            lalia_core::people::parse_recipients(&text),
        )),
        Command::PeopleInMail {
            message_ids,
            everyone,
        } => Ok(Response::Recipients(
            blocking(core, move |c| c.people_in_mail(&message_ids, everyone)).await?,
        )),
        Command::PeopleQuery { people } => Ok(Response::QueryText {
            text: blocking(core, move |c| c.people_query(&people)).await?,
        }),
        Command::AddToGroup {
            group,
            people,
            recipients,
        } => Ok(Response::GroupAddition(
            blocking(core, move |c| c.add_to_group(&group, &people, &recipients)).await?,
        )),
        Command::AccountFor { addresses } => Ok(Response::AccountId {
            id: blocking(core, move |c| c.account_for(&addresses)).await?,
        }),
        Command::ParseMailto { link } => {
            Ok(Response::Draft(lalia_core::people::parse_mailto(&link)?))
        }
        Command::SaveContactGroup { id, name } => Ok(Response::ContactGroup(
            blocking(core, move |c| c.save_contact_group(id.as_deref(), &name)).await?,
        )),
        Command::DeleteContactGroup { id } => {
            blocking(core, move |c| c.delete_contact_group(&id)).await?;
            Ok(Response::Done)
        }
        Command::SetGroupMembers {
            group,
            contact_ids,
            remove,
        } => Ok(Response::Count {
            count: blocking(core, move |c| {
                c.set_group_members(&group, &contact_ids, remove)
            })
            .await?,
        }),
        Command::ContactSuggestions { limit } => Ok(Response::ContactSuggestions(
            blocking(core, move |c| c.contact_suggestions(limit)).await?,
        )),
        Command::AcceptSuggestion { address } => Ok(Response::Contact(
            blocking(core, move |c| c.accept_suggestion(&address)).await?,
        )),
        Command::ListAddresses {
            filter,
            sort,
            offset,
            limit,
        } => Ok(Response::Addresses(
            blocking(core, move |c| {
                c.list_addresses(&filter, sort, offset, limit)
            })
            .await?,
        )),
        Command::HideAddress { address } => {
            blocking(core, move |c| c.hide_address(&address)).await?;
            Ok(Response::Done)
        }
        Command::UnhideAddress { address } => {
            blocking(core, move |c| c.unhide_address(&address)).await?;
            Ok(Response::Done)
        }
        Command::HideAddresses { filter, dry_run } => Ok(Response::Count {
            count: blocking(core, move |c| c.hide_addresses(&filter, dry_run)).await?,
        }),
        Command::UnhideAddresses { filter, dry_run } => Ok(Response::Count {
            count: blocking(core, move |c| c.unhide_addresses(&filter, dry_run)).await?,
        }),
        Command::HarvestAddresses => Ok(Response::Harvest(
            blocking(core, |c| c.harvest_addresses()).await?,
        )),
        Command::ImportVcards { path, dry_run } => Ok(Response::VcardImport(
            blocking(core, move |c| {
                let text = std::fs::read(&path)
                    .map_err(|e| lalia_core::Error::io("read the vCard file", e))?;
                c.import_vcards(&String::from_utf8_lossy(&text), dry_run)
            })
            .await?,
        )),
        Command::ExportVcards { path, ids, replace } => {
            blocking(core, move |c| {
                let text = c.export_vcards(ids.as_deref())?;
                let p = std::path::Path::new(&path);
                if p.exists() && !replace {
                    return Err(lalia_core::Error::invalid("the file exists already"));
                }
                std::fs::write(p, text)
                    .map_err(|e| lalia_core::Error::io("write the vCard file", e))
            })
            .await?;
            Ok(Response::Done)
        }
        Command::ListAccounts => Ok(Response::Accounts(
            blocking(core, |c| c.list_accounts()).await?,
        )),
        Command::GetAccount { id } => Ok(Response::Account(
            blocking(core, move |c| c.get_account(&id)).await?,
        )),
        Command::SaveAccount(input) => Ok(Response::Account(
            blocking(core, move |c| c.save_account(&input)).await?,
        )),
        Command::DeleteAccount { id, dry_run } => Ok(Response::AccountRemoval(
            blocking(core, move |c| c.delete_account(&id, dry_run)).await?,
        )),
        Command::TestAccount { id } => Ok(Response::Count {
            count: core.test_account(&id).await?,
        }),
        Command::Sync { account } => {
            let ids = match account {
                Some(a) => vec![a],
                None => {
                    blocking(core, |c| {
                        Ok(c.list_accounts()?
                            .into_iter()
                            .filter(|a| a.imap.is_some())
                            .map(|a| a.id)
                            .collect::<Vec<_>>())
                    })
                    .await?
                }
            };
            let mut out = Vec::new();
            for id in ids {
                let r = core.sync_account(&id).await;
                out.push(match r {
                    Ok(report) => SyncOutcome {
                        account_id: id,
                        report: Some(report),
                        error: None,
                    },
                    Err(e) => SyncOutcome {
                        account_id: id,
                        report: None,
                        error: Some(e.into()),
                    },
                });
            }
            Ok(Response::Sync(out))
        }
        Command::SyncDue { startup } => Ok(Response::Sync(
            core.sync_due(startup)
                .await?
                .into_iter()
                .map(|(account_id, r)| match r {
                    Ok(report) => SyncOutcome {
                        account_id,
                        report: Some(report),
                        error: None,
                    },
                    Err(e) => SyncOutcome {
                        account_id,
                        report: None,
                        error: Some(e.into()),
                    },
                })
                .collect(),
        )),
        Command::Watch { after } => {
            core.start_watch();
            let news = core.watch_news(after, WATCH_WAIT).await;
            Ok(Response::Watch(WatchNews {
                seq: news.seq,
                outcomes: news
                    .reports
                    .into_iter()
                    .map(|report| SyncOutcome {
                        account_id: report.account_id.clone(),
                        report: Some(report),
                        error: None,
                    })
                    .collect(),
            }))
        }
        Command::WatchStatus => Ok(Response::WatchStates(core.watch_states())),
        Command::ListFolders { account } => Ok(Response::Folders(
            blocking(core, move |c| c.list_folders(&account)).await?,
        )),
        Command::DeviceSyncStatus => Ok(Response::DeviceSyncStatus(
            blocking(core, |c| c.device_sync_status()).await?,
        )),
        Command::SetDeviceSync { account } => Ok(Response::DeviceSyncStatus(
            blocking(core, move |c| c.set_device_sync_account(account.as_deref())).await?,
        )),
        Command::DeviceSync => Ok(Response::DeviceSync(core.device_sync().await?)),
        Command::ListPendingOps { account } => Ok(Response::PendingOps(
            blocking(core, move |c| c.list_pending_ops(account.as_deref())).await?,
        )),
        Command::RetryPendingOps { account } => Ok(Response::Count {
            count: blocking(core, move |c| c.retry_pending_ops(account.as_deref())).await?,
        }),
        Command::CancelPendingOp { id } => {
            blocking(core, move |c| c.cancel_pending_op(id)).await?;
            Ok(Response::Done)
        }
        Command::MoveToDevice {
            query,
            scope,
            dry_run,
        } => Ok(Response::Move(
            blocking(core, move |c| c.move_to_device(&query, &scope, dry_run)).await?,
        )),
        Command::MoveToServer {
            query,
            account,
            folder,
            scope,
            dry_run,
        } => Ok(Response::Move(
            blocking(core, move |c| {
                c.move_to_server(&query, &scope, &account, &folder, dry_run)
            })
            .await?,
        )),
        Command::MoveOnServer {
            query,
            account,
            folder,
            scope,
            dry_run,
        } => Ok(Response::Move(
            blocking(core, move |c| {
                c.move_on_server(&query, &scope, &account, &folder, dry_run)
            })
            .await?,
        )),
        Command::DeleteFromServer {
            query,
            scope,
            dry_run,
        } => Ok(Response::Move(
            blocking(core, move |c| c.delete_from_server(&query, &scope, dry_run)).await?,
        )),
        Command::Send {
            draft,
            dry_run,
            careful,
        } => Ok(Response::Sent(if careful && !dry_run {
            core.send_with_care(&draft).await?
        } else {
            core.send(&draft, dry_run).await?
        })),
        Command::DraftAttachments { attachments } => Ok(Response::DraftAttachments(
            blocking(core, move |c| Ok(c.draft_attachments(&attachments))).await?,
        )),
        Command::ReplyDraft {
            message,
            kind,
            account,
        } => Ok(Response::Draft(
            blocking(core, move |c| {
                c.reply_draft(message, kind, account.as_deref())
            })
            .await?,
        )),
    }
}

/// Run a command given as JSON and return the [`Reply`] as JSON. Used by the
/// dev HTTP bridge and by `lalia api`.
pub async fn dispatch_json(core: &Arc<Core>, json: &str) -> String {
    let reply = match serde_json::from_str::<Command>(json) {
        Ok(cmd) => match dispatch(core, cmd).await {
            Ok(r) => Reply::Ok(r),
            Err(e) => Reply::Err(e),
        },
        Err(e) => Reply::Err(ApiError {
            kind: ErrorKind::InvalidInput,
            message: format!("invalid command: {e}"),
        }),
    };
    serde_json::to_string(&reply).unwrap_or_else(|e| {
        format!(r#"{{"err":{{"kind":"internal","message":"cannot encode reply: {e}"}}}}"#)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core() -> (tempfile::TempDir, Arc<Core>) {
        let dir = tempfile::tempdir().unwrap();
        let core = Arc::new(Core::open(dir.path()).unwrap());
        (dir, core)
    }

    #[tokio::test]
    async fn ping_and_status() {
        let (_d, core) = core();
        assert!(matches!(
            dispatch(&core, Command::Ping).await.unwrap(),
            Response::Pong { .. }
        ));
        match dispatch(&core, Command::Status).await.unwrap() {
            Response::Status(s) => assert_eq!(s.messages, 0),
            r => panic!("unexpected {r:?}"),
        }
    }

    #[tokio::test]
    async fn json_round_trip() {
        let (_d, core) = core();
        let out = dispatch_json(&core, r#"{"cmd":"ping"}"#).await;
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"]["type"], "pong");
        let out = dispatch_json(&core, r#"{"cmd":"no_such_thing"}"#).await;
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["err"]["kind"], "invalid_input");
    }

    #[tokio::test]
    async fn reader_and_assets_over_json() {
        let (d, core) = core();
        let mbox = d.path().join("x.mbox");
        std::fs::write(
            &mbox,
            "From - Sat Dec  5 10:40:38 2026\nSubject: a\nFrom: a@example.org\nContent-Type: multipart/mixed; boundary=b\n\n--b\nContent-Type: text/html\n\n<p>hi<script>x</script></p>\n--b\nContent-Type: text/html; name=page.html\nContent-Disposition: attachment; filename=page.html\n\n<script>x</script>\n--b--\n",
        )
        .unwrap();
        core.import(&mbox, &Default::default()).unwrap();
        let out = dispatch_json(&core, r#"{"cmd":"read_message","args":{"id":1}}"#).await;
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"]["type"], "message", "{out}");
        let m = &v["ok"]["data"];
        assert_eq!(m["subject"], "a");
        assert!(!m["html"].as_str().unwrap().contains("script"));
        let att = m["attachments"][0]["id"].as_i64().unwrap();
        // An HTML attachment is served as plain text, never as a page.
        let a = asset(&core, &format!("attachment/{att}")).await.unwrap();
        assert_eq!(a.mime_type, "text/plain");
        assert_eq!(a.data, b"<script>x</script>");
        assert!(asset(&core, "../etc/passwd").await.is_err());
        assert!(asset(&core, "thumb/../../x").await.is_err());

        let out = dispatch_json(
            &core,
            r#"{"cmd":"set_flags","args":{"ids":[1],"flagged":true}}"#,
        )
        .await;
        assert!(out.contains(r#""count":1"#), "{out}");
    }

    #[tokio::test]
    async fn import_dry_run_over_json() {
        let (d, core) = core();
        let mbox = d.path().join("x.mbox");
        std::fs::write(&mbox, "From - Sat Dec  5 10:40:38 2026\nSubject: a\n\nb\n").unwrap();
        let cmd = serde_json::json!({"cmd": "import", "args": {"path": mbox, "dry_run": true}});
        let out = dispatch_json(&core, &cmd.to_string()).await;
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"]["type"], "import", "{out}");
        assert_eq!(v["ok"]["data"]["imported"], 1);
        assert_eq!(v["ok"]["data"]["kind"], "mbox");
        assert_eq!(core.status().unwrap().messages, 0);
    }

    #[tokio::test]
    async fn search_and_views_over_json() {
        let (d, core) = core();
        let mbox = d.path().join("x.mbox");
        std::fs::write(
            &mbox,
            "From - Sat Dec  5 10:40:38 2026\nFrom: A <a@example.org>\nSubject: hello there\nDate: Sat, 5 Dec 2026 10:40:38 +0000\n\nbody\n\n\
             From - Sat Dec  5 11:40:38 2026\nFrom: B <b@example.org>\nSubject: other\nDate: Sat, 5 Dec 2026 11:40:38 +0000\n\nbody\n",
        )
        .unwrap();
        core.import(&mbox, &Default::default()).unwrap();
        let run = |cmd: serde_json::Value| {
            let core = core.clone();
            async move {
                let out = dispatch_json(&core, &cmd.to_string()).await;
                serde_json::from_str::<serde_json::Value>(&out).unwrap()
            }
        };
        let v = run(serde_json::json!({"cmd": "search", "args": {"query": "subject:hello"}})).await;
        assert_eq!(v["ok"]["type"], "search", "{v}");
        assert_eq!(v["ok"]["data"]["total"], 1);
        assert_eq!(v["ok"]["data"]["messages"][0]["from_addr"], "a@example.org");
        assert_eq!(v["ok"]["data"]["messages"][0]["location"], "device");

        let v = run(serde_json::json!({"cmd": "search", "args": {"query": "frm:x"}})).await;
        assert_eq!(v["err"]["kind"], "invalid_input", "{v}");
        assert!(v["err"]["message"].as_str().unwrap().contains("frm"));

        let v = run(serde_json::json!({"cmd": "save_view", "args": {"name": "From A", "query": "from:a@example.org sort:date"}})).await;
        assert_eq!(v["ok"]["type"], "view", "{v}");
        let id = v["ok"]["data"]["id"].as_str().unwrap().to_owned();
        assert_eq!(v["ok"]["data"]["sort"], "date");
        let v = run(serde_json::json!({"cmd": "run_view", "args": {"id": id}})).await;
        assert_eq!(v["ok"]["data"]["total"], 1);
        let v = run(serde_json::json!({"cmd": "list_views"})).await;
        assert_eq!(v["ok"]["data"].as_array().unwrap().len(), 8);
        let v = run(serde_json::json!({"cmd": "delete_view", "args": {"id": id}})).await;
        assert_eq!(v["ok"]["type"], "done");
        let v = run(serde_json::json!({"cmd": "delete_view", "args": {"id": "inbox"}})).await;
        assert_eq!(v["err"]["kind"], "invalid_input");
        let v =
            run(serde_json::json!({"cmd": "run_view", "args": {"id": "inbox", "limit": 0}})).await;
        assert_eq!(v["ok"]["data"]["total"], 2);
        assert_eq!(v["ok"]["data"]["messages"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn query_ast_round_trip() {
        let (_d, core) = core();
        let text =
            "from:anna (list:rust OR -is:read) \"exact words\" attachment:type:pdf group:year";
        let ast = match dispatch(&core, Command::ParseQuery { text: text.into() })
            .await
            .unwrap()
        {
            Response::Query(q) => q,
            r => panic!("unexpected {r:?}"),
        };
        assert_eq!(ast.group.as_deref(), Some("year"));
        let json = serde_json::to_value(&ast).unwrap();
        assert_eq!(json["filter"]["op"], "and");
        assert_eq!(json["filter"]["items"][0]["field"], "from");
        assert_eq!(json["filter"]["items"][2]["field"], "text");
        assert_eq!(json["filter"]["items"][3]["field"], "attachment:type");
        match dispatch(&core, Command::PrintQuery { query: ast })
            .await
            .unwrap()
        {
            Response::QueryText { text: t } => assert_eq!(t, text),
            r => panic!("unexpected {r:?}"),
        }
        let bad = QueryAst {
            filter: Some(QueryExpr::Term {
                field: "colour".into(),
                value: "red".into(),
            }),
            ..Default::default()
        };
        assert!(
            dispatch(&core, Command::PrintQuery { query: bad })
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn boxes_filters_and_tags_over_json() {
        let (d, core) = core();
        let mbox = d.path().join("x.mbox");
        std::fs::write(
            &mbox,
            "From - Sat Dec  5 10:40:38 2026\nFrom: A <a@example.org>\nTo: t@example.net\nSubject: hello there\nList-Id: <news.example.org>\n\nbody\n\n\
             From - Sat Dec  5 11:40:38 2026\nFrom: B <b@example.org>\nSubject: other\nX-Mozilla-Keys: $label1 stuff\n\nbody\n",
        )
        .unwrap();
        core.import(&mbox, &Default::default()).unwrap();
        let run = |cmd: serde_json::Value| {
            let core = core.clone();
            async move {
                let out = dispatch_json(&core, &cmd.to_string()).await;
                serde_json::from_str::<serde_json::Value>(&out).unwrap()
            }
        };
        let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();
        let v = run(json(
            r#"{"cmd": "save_box", "args": {"name": "News", "stay_until_read": false}}"#,
        ))
        .await;
        assert_eq!(v["ok"]["type"], "mail_box", "{v}");
        assert_eq!(v["ok"]["data"]["notify"], true);
        let v = run(json(
            r##"{"cmd": "save_tag", "args": {"name": "Read later", "color": "#336699"}}"##,
        ))
        .await;
        assert_eq!(v["ok"]["data"]["keyword"], "read_later", "{v}");
        let tag = v["ok"]["data"]["id"].as_str().unwrap().to_owned();
        let v = run(json(
            r#"{"cmd": "suggest_rules", "args": {"message_id": 1}}"#,
        ))
        .await;
        let list = v["ok"]["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["kind"] == "list")
            .unwrap()["query"]
            .clone();
        assert_eq!(list, "list:news.example.org");
        let args = serde_json::json!({"query": list, "box_id": "news", "tags": ["read later"]});
        let v = run(serde_json::json!({"cmd": "preview_rule", "args": args})).await;
        assert_eq!(v["ok"]["data"]["matches"], 1, "{v}");
        assert_eq!(v["ok"]["data"]["run"]["boxes"][0]["added"], 1);
        assert_eq!(v["ok"]["data"]["run"]["tags"][0]["server_copies"], 0);
        let v = run(serde_json::json!({"cmd": "save_rule", "args": args})).await;
        assert_eq!(v["ok"]["type"], "rule", "{v}");
        let rule = v["ok"]["data"]["id"].as_str().unwrap().to_owned();
        let v = run(json(r#"{"cmd": "run_rules", "args": {"dry_run": true}}"#)).await;
        assert_eq!(v["ok"]["data"]["boxes"][0]["added"], 1, "{v}");
        let v = run(serde_json::json!({"cmd": "run_rules", "args": {"rule": rule}})).await;
        assert_eq!(v["ok"]["data"]["tags"][0]["added"], 1, "{v}");
        let v = run(json(r#"{"cmd": "run_view", "args": {"id": "inbox"}}"#)).await;
        assert_eq!(v["ok"]["data"]["total"], 1);
        // Show only: the tag, and nothing that has no account is on one.
        let scope = serde_json::json!({"tags": [tag]});
        let v =
            run(serde_json::json!({"cmd": "search", "args": {"query": "", "scope": scope}})).await;
        assert_eq!(v["ok"]["data"]["total"], 1, "{v}");
        assert_eq!(v["ok"]["data"]["messages"][0]["tags"][0], tag.as_str());
        let v = run(json(r#"{"cmd": "run_view", "args": {"id": "all", "scope": {"location": "device_only", "accounts": ["none"]}}}"#)).await;
        assert_eq!(v["ok"]["data"]["total"], 2, "{v}");
        let v = run(json(
            r#"{"cmd": "run_view", "args": {"id": "all", "scope": {"colour": "red"}}}"#,
        ))
        .await;
        assert_eq!(v["err"]["kind"], "invalid_input", "{v}");

        let v = run(json(
            r#"{"cmd": "move_to_box", "args": {"box": "news", "message_ids": [2]}}"#,
        ))
        .await;
        assert_eq!(v["ok"]["data"]["count"], 1, "{v}");
        let v = run(json(r#"{"cmd": "read_message", "args": {"id": 2}}"#)).await;
        assert_eq!(v["ok"]["data"]["box"]["source"], "hand", "{v}");
        assert_eq!(v["ok"]["data"]["tags"][0]["name"], "Important");
        let v = run(json(r#"{"cmd": "list_boxes"}"#)).await;
        assert_eq!(v["ok"]["type"], "mail_boxes");
        assert_eq!(v["ok"]["data"][0]["builtin"], "junk");
        assert_eq!(v["ok"]["data"][1]["total"], 2);
        let v = run(json(
            r#"{"cmd": "to_inbox", "args": {"message_ids": [1, 2]}}"#,
        ))
        .await;
        assert_eq!(v["ok"]["data"]["count"], 2);
        let v = run(json(r#"{"cmd": "unknown_keywords"}"#)).await;
        assert_eq!(v["ok"]["data"][0]["keyword"], "stuff", "{v}");
        let v = run(json(
            r#"{"cmd": "adopt_keyword", "args": {"keyword": "stuff"}}"#,
        ))
        .await;
        assert_eq!(v["ok"]["data"]["total"], 1, "{v}");
        let v = run(serde_json::json!({"cmd": "untag_messages", "args": {"tag": tag, "message_ids": [1, 2]}})).await;
        assert_eq!(v["ok"]["data"]["count"], 1);
        let v = run(
            serde_json::json!({"cmd": "tag_messages", "args": {"tag": tag, "message_ids": [1, 2]}}),
        )
        .await;
        assert_eq!(v["ok"]["data"]["count"], 2);
        let v = run(serde_json::json!({"cmd": "delete_tag", "args": {"id": tag, "dry_run": true}}))
            .await;
        assert_eq!(v["ok"]["data"]["messages"], 2, "{v}");
        let v = run(json(r#"{"cmd": "list_rules"}"#)).await;
        assert_eq!(v["ok"]["data"].as_array().unwrap().len(), 2);
        let v = run(serde_json::json!({"cmd": "order_rules", "args": {"ids": [rule]}})).await;
        assert_eq!(v["ok"]["type"], "done");
        let v = run(
            serde_json::json!({"cmd": "delete_rule", "args": {"id": rule, "remove_members": true}}),
        )
        .await;
        assert_eq!(v["ok"]["data"]["count"], 0, "{v}");
        let v = run(json(
            r#"{"cmd": "save_rule", "args": {"query": "box:x", "box_id": "news"}}"#,
        ))
        .await;
        assert_eq!(v["err"]["kind"], "invalid_input");
        let v = run(json(r#"{"cmd": "delete_box", "args": {"id": "junk"}}"#)).await;
        assert_eq!(v["err"]["kind"], "invalid_input");

        // The collected address book.
        let v = run(json(
            r#"{"cmd": "list_addresses", "args": {"sort": "recent", "limit": 2}}"#,
        ))
        .await;
        assert_eq!(v["ok"]["type"], "addresses", "{v}");
        assert_eq!(v["ok"]["data"]["total"], 3);
        assert_eq!(v["ok"]["data"]["addresses"][0]["address"], "b@example.org");
        let filter = serde_json::json!({"filter": {"domain": "example.org"}, "dry_run": true});
        let v = run(serde_json::json!({"cmd": "hide_addresses", "args": filter})).await;
        assert_eq!(v["ok"]["data"]["count"], 2, "{v}");
        let v = run(json(
            r#"{"cmd": "hide_address", "args": {"address": "a@example.org"}}"#,
        ))
        .await;
        assert_eq!(v["ok"]["type"], "done");
        let v = run(json(
            r#"{"cmd": "list_addresses", "args": {"filter": {"hidden": true}}}"#,
        ))
        .await;
        assert_eq!(v["ok"]["data"]["total"], 1);
        let v = run(json(
            r#"{"cmd": "unhide_addresses", "args": {"filter": {}}}"#,
        ))
        .await;
        assert_eq!(v["ok"]["data"]["count"], 1);
        let v = run(json(
            r#"{"cmd": "list_contacts", "args": {"sort": "recent"}}"#,
        ))
        .await;
        assert_eq!(v["ok"]["data"]["total"], 0, "{v}");
    }

    #[tokio::test]
    async fn bulk_duplicates_and_trash_over_json() {
        let (d, core) = core();
        let mbox = d.path().join("x.mbox");
        let one = "From: A <a@example.org>\nMessage-ID: <m1@example.org>\nDate: Sat, 5 Dec 2026 10:40:38 +0000\nSubject: hi\n\nsame body\n";
        std::fs::write(
            &mbox,
            format!(
                "From - Sat Dec  5 10:40:38 2026\n{one}\nFrom - Sat Dec  5 10:41:38 2026\nReceived: from x by y; Sat, 5 Dec 2026 10:41:38 +0000\n{one}\nFrom - Sat Dec  5 10:42:38 2026\n{one}"
            ),
        )
        .unwrap();
        core.import(&mbox, &Default::default()).unwrap();
        let run = |cmd: serde_json::Value| {
            let core = core.clone();
            async move {
                let out = dispatch_json(&core, &cmd.to_string()).await;
                serde_json::from_str::<serde_json::Value>(&out).unwrap()
            }
        };
        let v = run(serde_json::json!({"cmd": "find_duplicates", "args": {}})).await;
        assert_eq!(v["ok"]["type"], "duplicates", "{v}");
        assert_eq!(v["ok"]["data"]["message_id"], 1);
        assert_eq!(v["ok"]["data"]["identical"], 1);
        assert_eq!(
            v["ok"]["data"]["groups"][0]["others"][0]["level"],
            "message_id"
        );
        let v =
            run(serde_json::json!({"cmd": "trash_duplicates", "args": {"dry_run": true}})).await;
        assert_eq!(v["ok"]["data"]["changed"], 1, "{v}");
        let v = run(serde_json::json!({"cmd": "trash_duplicates", "args": {}})).await;
        let id = v["ok"]["data"]["action_id"].as_i64().unwrap();
        let v = run(serde_json::json!({"cmd": "undo_bulk", "args": {"action_id": id}})).await;
        assert_eq!(v["ok"]["data"]["changed"], 1, "{v}");
        let v = run(serde_json::json!({"cmd": "bulk", "args": {"action": {"action": "trash"}, "query": "", "dry_run": false}})).await;
        assert_eq!(v["ok"]["data"]["changed"], 2, "{v}");
        let v = run(serde_json::json!({"cmd": "bulk", "args": {"action": {"action": "move_to_box", "box": "x"}, "query": ""}})).await;
        assert_eq!(v["err"]["kind"], "not_found", "{v}");
        let v = run(serde_json::json!({"cmd": "list_bulk_actions", "args": {}})).await;
        assert_eq!(v["ok"]["data"].as_array().unwrap().len(), 2);
        assert_eq!(v["ok"]["data"][0]["action"]["action"], "trash");
        let v = run(serde_json::json!({"cmd": "empty_trash", "args": {"older_than_days": 0, "dry_run": true}})).await;
        assert_eq!(v["ok"]["data"]["messages"], 2, "{v}");
        let v =
            run(serde_json::json!({"cmd": "save_settings", "args": {"trash_retention_days": 7}}))
                .await;
        assert_eq!(v["ok"]["type"], "done", "{v}");
        let v = run(serde_json::json!({"cmd": "get_settings"})).await;
        assert_eq!(v["ok"]["data"]["trash_retention_days"], 7);
    }

    #[tokio::test]
    async fn contacts_over_json() {
        let (d, core) = core();
        let run = |cmd: serde_json::Value| {
            let core = core.clone();
            async move {
                let out = dispatch_json(&core, &cmd.to_string()).await;
                serde_json::from_str::<serde_json::Value>(&out).unwrap()
            }
        };
        let v = run(serde_json::json!({"cmd": "save_contact", "args": {"display_name": "Kari", "addresses": [{"address": "Kari@Example.org"}], "groups": ["Kor"]}})).await;
        assert_eq!(v["ok"]["type"], "contact", "{v}");
        assert_eq!(
            v["ok"]["data"]["addresses"][0]["address"],
            "kari@example.org"
        );
        let id = v["ok"]["data"]["id"].as_str().unwrap().to_owned();
        let v = run(serde_json::json!({"cmd": "list_contact_groups"})).await;
        assert_eq!(v["ok"]["data"][0]["members"], 1);
        let v =
            run(serde_json::json!({"cmd": "suggest_recipients", "args": {"text": "KAR"}})).await;
        assert_eq!(v["ok"]["data"][0]["kind"], "contact", "{v}");
        let v = run(serde_json::json!({"cmd": "recipients_of", "args": {"people": [id], "recipients": [{"address": "x@y.z"}]}})).await;
        assert_eq!(
            v["ok"]["data"]["text"], "Kari <kari@example.org>, x@y.z",
            "{v}"
        );
        let v = run(serde_json::json!({"cmd": "add_to_group", "args": {"group": "Kor", "recipients": [{"name": "Ola", "address": "ola@example.org"}]}})).await;
        assert_eq!(v["ok"]["data"]["group"]["members"], 2, "{v}");
        let v = run(serde_json::json!({"cmd": "contact_for_address", "args": {"address": "ola@example.org"}})).await;
        let ola = v["ok"]["data"]["contact"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let v = run(serde_json::json!({"cmd": "delete_contact", "args": {"id": ola}})).await;
        assert_eq!(v["ok"]["type"], "done");
        let v =
            run(serde_json::json!({"cmd": "parse_recipients", "args": {"text": "a@b.c, x"}})).await;
        assert_eq!(v["ok"]["data"].as_array().unwrap().len(), 2);
        let v =
            run(serde_json::json!({"cmd": "people_in_mail", "args": {"message_ids": []}})).await;
        assert_eq!(v["ok"]["type"], "recipients", "{v}");
        let v =
            run(serde_json::json!({"cmd": "people_query", "args": {"people": ["a@b.c"]}})).await;
        assert_eq!(v["ok"]["data"]["text"], "from:a@b.c");
        let v =
            run(serde_json::json!({"cmd": "account_for", "args": {"addresses": ["a@b.c"]}})).await;
        assert_eq!(v["ok"]["data"]["id"], serde_json::Value::Null);
        let v =
            run(serde_json::json!({"cmd": "parse_mailto", "args": {"link": "mailto:a@b.c"}})).await;
        assert_eq!(v["ok"]["data"]["to"][0]["address"], "a@b.c", "{v}");
        let v = run(serde_json::json!({"cmd": "contact_for_address", "args": {"address": "kari@example.org"}})).await;
        assert_eq!(v["ok"]["data"]["contact"]["id"], id.as_str());
        let file = d.path().join("out.vcf");
        let v = run(serde_json::json!({"cmd": "export_vcards", "args": {"path": file}})).await;
        assert_eq!(v["ok"]["type"], "done", "{v}");
        let v = run(serde_json::json!({"cmd": "export_vcards", "args": {"path": file}})).await;
        assert_eq!(v["err"]["kind"], "invalid_input");
        let v = run(serde_json::json!({"cmd": "delete_contact", "args": {"id": id}})).await;
        assert_eq!(v["ok"]["type"], "done");
        let v = run(serde_json::json!({"cmd": "import_vcards", "args": {"path": file}})).await;
        assert_eq!(v["ok"]["data"]["created"], 1, "{v}");
        let v = run(serde_json::json!({"cmd": "list_contacts", "args": {}})).await;
        assert_eq!(v["ok"]["data"]["contacts"][0]["id"], id.as_str());
        let v = run(serde_json::json!({"cmd": "contact_suggestions", "args": {}})).await;
        assert_eq!(v["ok"]["data"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn accounts_and_moves_over_json() {
        let d = tempfile::tempdir().unwrap();
        let secrets = Arc::new(lalia_core::secrets::MemorySecrets::default());
        let core = Arc::new(Core::open_with_secrets(d.path(), secrets).unwrap());
        let run = |cmd: serde_json::Value| {
            let core = core.clone();
            async move {
                let out = dispatch_json(&core, &cmd.to_string()).await;
                serde_json::from_str::<serde_json::Value>(&out).unwrap()
            }
        };
        let v = run(serde_json::json!({"cmd": "save_account", "args": {
            "email": "me@example.org",
            "imap": {"host": "127.0.0.1", "port": 1143, "security": "none"},
            "smtp": {"host": "127.0.0.1", "port": 1025, "security": "none"},
            "password": "pw-not-echoed"}}))
        .await;
        assert_eq!(v["ok"]["type"], "account", "{v}");
        assert!(!v.to_string().contains("pw-not-echoed"));
        assert_eq!(v["ok"]["data"]["has_password"], true);
        assert_eq!(v["ok"]["data"]["username"], "me@example.org");
        let id = v["ok"]["data"]["id"].as_str().unwrap().to_owned();
        let v = run(serde_json::json!({"cmd": "save_account", "args": {
            "email": "me@example.org",
            "imap": {"host": "mail.example.org", "port": 143, "security": "none"}}}))
        .await;
        assert_eq!(v["err"]["kind"], "invalid_input");
        let v = run(serde_json::json!({"cmd": "save_account", "args": {
            "email": "me@example.org", "auth_method": "oauth2"}}))
        .await;
        assert_eq!(v["err"]["kind"], "unsupported");
        let v = run(serde_json::json!({"cmd": "list_accounts"})).await;
        assert_eq!(v["ok"]["data"].as_array().unwrap().len(), 1);
        let v = run(serde_json::json!({"cmd": "list_folders", "args": {"account": id}})).await;
        assert_eq!(v["ok"]["type"], "folders");
        let v = run(
            serde_json::json!({"cmd": "move_to_device", "args": {"query": "", "dry_run": true}}),
        )
        .await;
        assert_eq!(v["ok"]["data"]["matched"], 0, "{v}");
        let v = run(serde_json::json!({"cmd": "move_to_server", "args": {"query": "", "account": id, "folder": "INBOX"}})).await;
        assert_eq!(v["err"]["kind"], "not_found");
        let v = run(serde_json::json!({"cmd": "list_pending_ops", "args": {}})).await;
        assert_eq!(v["ok"]["data"].as_array().unwrap().len(), 0);
        // Nothing listens on the port: a network error, per account.
        let v = run(serde_json::json!({"cmd": "sync", "args": {}})).await;
        assert_eq!(v["ok"]["data"][0]["error"]["kind"], "network", "{v}");
        // That counted as a check, so the automatic check is not due;
        // at start-up it is.
        let v = run(serde_json::json!({"cmd": "sync_due", "args": {}})).await;
        assert_eq!(v["ok"]["data"].as_array().unwrap().len(), 0, "{v}");
        let v = run(serde_json::json!({"cmd": "sync_due", "args": {"startup": true}})).await;
        assert_eq!(v["ok"]["data"][0]["error"]["kind"], "network", "{v}");
        // The watch over the servers: nothing is watched before it is asked
        // for, and the first call says where its news begins.
        let v = run(serde_json::json!({"cmd": "watch_status"})).await;
        assert_eq!(v["ok"]["data"], serde_json::json!([]), "{v}");
        let v = run(serde_json::json!({"cmd": "watch", "args": {}})).await;
        assert_eq!(v["ok"]["type"], "watch", "{v}");
        assert_eq!(
            v["ok"]["data"],
            serde_json::json!({"seq": 0, "outcomes": []})
        );
        // The account has never been synced, so its folders are not known
        // and its watcher leaves the server alone.
        let mut state = serde_json::Value::Null;
        for _ in 0..200 {
            state = run(serde_json::json!({"cmd": "watch_status"})).await["ok"]["data"].take();
            if state[0]["stage"] == "resting" {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            state,
            serde_json::json!([{"account_id": id, "stage": "resting", "error": null}])
        );
        let v = run(serde_json::json!({"cmd": "send", "args": {"draft": {
            "account": id, "to": [{"address": "you@example.net"}], "subject": "s", "text": "t"},
            "dry_run": true}}))
        .await;
        assert_eq!(v["ok"]["type"], "sent", "{v}");
        assert_eq!(v["ok"]["data"]["recipients"], 1);
        let v = run(
            serde_json::json!({"cmd": "reply_draft", "args": {"message": 99, "kind": "reply"}}),
        )
        .await;
        assert_eq!(v["err"]["kind"], "not_found");
        let v = run(serde_json::json!({"cmd": "delete_account", "args": {"id": id}})).await;
        assert_eq!(v["ok"]["type"], "account_removal");
    }

    #[test]
    fn command_wire_format_is_stable() {
        assert_eq!(
            serde_json::to_string(&Command::Status).unwrap(),
            r#"{"cmd":"status"}"#
        );
    }
}
