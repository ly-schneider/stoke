//! One Tauri command per `StokeApi` method (`src/lib/api/types.ts`). Each runs the matching
//! `Core` method on the blocking pool and turns errors into short German strings.

use std::sync::Arc;

use stoke_core::{
    Account, AccountInput, ActionResult, ActivityEntry, AiModel, ComposeMode, Contact,
    ContactDetail, ContactFilter, ContactInput, ContactPatch, Draft, DraftInput, Folder, Id,
    McpAccess, MessageDetail, RemoteImageScope, RewriteRequest, Rule, RuleInput, Settings,
    SettingsPatch, SiftApplyInput, SiftApplyResult, SiftAssessment, SiftQueue, SparkImportPreview,
    SparkImportResult, SparkImportSelection, ThreadAction, ThreadPage, ThreadQuery, ThreadSummary,
    UnixMs, UnsubscribeResult,
};
use tauri::State;

use crate::core::Core;
use crate::error::{AppResult, INTERNAL};

type Shared<'a> = State<'a, Arc<Core>>;

async fn run<T, F>(core: &Arc<Core>, f: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce(&Core) -> AppResult<T> + Send + 'static,
{
    let core = Arc::clone(core);
    match tauri::async_runtime::spawn_blocking(move || f(&core)).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => {
            tracing::debug!(error = ?e, "command failed");
            Err(e.to_string())
        }
        Err(e) => {
            tracing::error!(error = %e, "command panicked");
            Err(INTERNAL.to_owned())
        }
    }
}

// ---------- Accounts ----------

#[tauri::command]
pub async fn accounts_list(core: Shared<'_>) -> Result<Vec<Account>, String> {
    run(&core, |c| c.accounts_list()).await
}

#[tauri::command]
pub async fn account_test(
    core: Shared<'_>,
    input: AccountInput,
    password: Option<String>,
) -> Result<(), String> {
    run(&core, move |c| c.account_test(&input, password.as_deref())).await
}

#[tauri::command]
pub async fn account_add(
    core: Shared<'_>,
    input: AccountInput,
    password: String,
) -> Result<Account, String> {
    run(&core, move |c| c.account_add(&input, &password)).await
}

#[tauri::command]
pub async fn account_update(
    core: Shared<'_>,
    id: Id,
    input: AccountInput,
    password: Option<String>,
) -> Result<Account, String> {
    run(&core, move |c| {
        c.account_update(id, &input, password.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn account_remove(core: Shared<'_>, id: Id) -> Result<(), String> {
    run(&core, move |c| c.account_remove(id)).await
}

#[tauri::command]
pub async fn account_set_mcp_access(
    core: Shared<'_>,
    id: Id,
    access: McpAccess,
) -> Result<(), String> {
    run(&core, move |c| c.account_set_mcp_access(id, access)).await
}

#[tauri::command]
pub async fn account_set_signature(
    core: Shared<'_>,
    id: Id,
    signature: String,
) -> Result<(), String> {
    run(&core, move |c| c.account_set_signature(id, &signature)).await
}

#[tauri::command]
pub async fn sync_now(core: Shared<'_>, account_id: Option<Id>) -> Result<(), String> {
    run(&core, move |c| c.sync_now(account_id)).await
}

// ---------- Folders, threads, messages ----------

#[tauri::command]
pub async fn folders_list(core: Shared<'_>) -> Result<Vec<Folder>, String> {
    run(&core, |c| c.folders_list()).await
}

#[tauri::command]
pub async fn threads_list(core: Shared<'_>, query: ThreadQuery) -> Result<ThreadPage, String> {
    run(&core, move |c| c.threads_list(&query)).await
}

#[tauri::command]
pub async fn thread_get(core: Shared<'_>, thread_id: Id) -> Result<Vec<MessageDetail>, String> {
    run(&core, move |c| c.thread_get(thread_id)).await
}

#[tauri::command]
pub async fn threads_action(
    core: Shared<'_>,
    thread_ids: Vec<Id>,
    action: ThreadAction,
) -> Result<ActionResult, String> {
    run(&core, move |c| c.threads_action(&thread_ids, &action)).await
}

#[tauri::command]
pub async fn message_allow_remote_images(
    core: Shared<'_>,
    message_id: Id,
    scope: RemoteImageScope,
) -> Result<MessageDetail, String> {
    run(&core, move |c| {
        c.message_allow_remote_images(message_id, scope)
    })
    .await
}

#[tauri::command]
pub async fn message_unsubscribe(
    core: Shared<'_>,
    message_id: Id,
) -> Result<UnsubscribeResult, String> {
    run(&core, move |c| c.message_unsubscribe(message_id)).await
}

#[tauri::command]
pub async fn attachment_open(core: Shared<'_>, attachment_id: Id) -> Result<(), String> {
    run(&core, move |c| c.attachment_open(attachment_id)).await
}

#[tauri::command]
pub async fn attachment_save(core: Shared<'_>, attachment_id: Id) -> Result<(), String> {
    run(&core, move |c| c.attachment_save(attachment_id)).await
}

#[tauri::command]
pub async fn search(
    core: Shared<'_>,
    query: String,
    limit: u32,
) -> Result<Vec<ThreadSummary>, String> {
    run(&core, move |c| c.search(&query, limit)).await
}

// ---------- Contacts ----------

#[tauri::command]
pub async fn contacts_list(
    core: Shared<'_>,
    filter: ContactFilter,
    query: Option<String>,
) -> Result<Vec<Contact>, String> {
    run(&core, move |c| c.contacts_list(filter, query.as_deref())).await
}

#[tauri::command]
pub async fn contact_get(core: Shared<'_>, id: Id) -> Result<ContactDetail, String> {
    run(&core, move |c| c.contact_get(id)).await
}

#[tauri::command]
pub async fn contact_create(core: Shared<'_>, input: ContactInput) -> Result<Contact, String> {
    run(&core, move |c| c.contact_create(&input)).await
}

#[tauri::command]
pub async fn contact_update(
    core: Shared<'_>,
    id: Id,
    patch: ContactPatch,
) -> Result<Contact, String> {
    run(&core, move |c| c.contact_update(id, &patch)).await
}

// ---------- Drafts ----------

#[tauri::command]
pub async fn draft_create(
    core: Shared<'_>,
    mode: ComposeMode,
    account_id: Option<Id>,
    source_message_id: Option<Id>,
) -> Result<Draft, String> {
    run(&core, move |c| {
        c.draft_create(mode, account_id, source_message_id)
    })
    .await
}

#[tauri::command]
pub async fn draft_get(core: Shared<'_>, id: Id) -> Result<Draft, String> {
    run(&core, move |c| c.draft_get(id)).await
}

#[tauri::command]
pub async fn draft_save(core: Shared<'_>, input: DraftInput) -> Result<Draft, String> {
    run(&core, move |c| c.draft_save(&input)).await
}

#[tauri::command]
pub async fn draft_delete(core: Shared<'_>, id: Id) -> Result<(), String> {
    run(&core, move |c| c.draft_delete(id)).await
}

#[tauri::command]
pub async fn draft_attach(core: Shared<'_>, id: Id) -> Result<Draft, String> {
    run(&core, move |c| c.draft_attach(id)).await
}

#[tauri::command]
pub async fn draft_detach(core: Shared<'_>, id: Id, attachment_id: Id) -> Result<Draft, String> {
    run(&core, move |c| c.draft_detach(id, attachment_id)).await
}

#[tauri::command]
pub async fn draft_send(
    core: Shared<'_>,
    id: Id,
    send_at: Option<UnixMs>,
) -> Result<UnixMs, String> {
    run(&core, move |c| c.draft_send(id, send_at)).await
}

#[tauri::command]
pub async fn draft_cancel_send(core: Shared<'_>, id: Id) -> Result<Draft, String> {
    run(&core, move |c| c.draft_cancel_send(id)).await
}

// ---------- AI ----------

#[tauri::command]
pub async fn ai_rewrite(core: Shared<'_>, request: RewriteRequest) -> Result<String, String> {
    run(&core, move |c| c.ai_rewrite(&request)).await
}

#[tauri::command]
pub async fn ai_write_draft(
    core: Shared<'_>,
    draft_id: Id,
    brief: String,
) -> Result<String, String> {
    run(&core, move |c| c.ai_write_draft(draft_id, &brief)).await
}

#[tauri::command]
pub async fn ai_models(core: Shared<'_>) -> Result<Vec<AiModel>, String> {
    run(&core, |c| c.ai_models()).await
}

// ---------- Sichten ----------

#[tauri::command]
pub async fn sift_queue(core: Shared<'_>, account_id: Option<Id>) -> Result<SiftQueue, String> {
    run(&core, move |c| c.sift_queue(account_id)).await
}

#[tauri::command]
pub async fn sift_assess(
    core: Shared<'_>,
    thread_ids: Vec<Id>,
) -> Result<Vec<SiftAssessment>, String> {
    run(&core, move |c| c.sift_assess(&thread_ids)).await
}

#[tauri::command]
pub async fn sift_apply(
    core: Shared<'_>,
    input: SiftApplyInput,
) -> Result<SiftApplyResult, String> {
    run(&core, move |c| c.sift_apply(&input)).await
}

// ---------- Rules ----------

#[tauri::command]
pub async fn rules_list(core: Shared<'_>) -> Result<Vec<Rule>, String> {
    run(&core, |c| c.rules_list()).await
}

#[tauri::command]
pub async fn rule_save(core: Shared<'_>, input: RuleInput) -> Result<Rule, String> {
    run(&core, move |c| c.rule_save(&input)).await
}

#[tauri::command]
pub async fn rule_delete(core: Shared<'_>, id: Id) -> Result<(), String> {
    run(&core, move |c| c.rule_delete(id)).await
}

// ---------- Settings ----------

#[tauri::command]
pub async fn settings_get(core: Shared<'_>) -> Result<Settings, String> {
    run(&core, |c| c.settings_get()).await
}

#[tauri::command]
pub async fn settings_update(core: Shared<'_>, patch: SettingsPatch) -> Result<Settings, String> {
    run(&core, move |c| c.settings_update(&patch)).await
}

#[tauri::command]
pub async fn settings_check_open_router_key(core: Shared<'_>) -> Result<Settings, String> {
    run(&core, Core::check_openrouter_key).await
}

#[tauri::command]
pub async fn settings_set_open_router_key(
    core: Shared<'_>,
    key: Option<String>,
) -> Result<Settings, String> {
    run(&core, move |c| {
        c.settings_set_open_router_key(key.as_deref())
    })
    .await
}

// ---------- Activity ----------

#[tauri::command]
pub async fn activity_list(core: Shared<'_>, limit: u32) -> Result<Vec<ActivityEntry>, String> {
    run(&core, move |c| c.activity_list(limit)).await
}

#[tauri::command]
pub async fn activity_undo(core: Shared<'_>, id: Id) -> Result<(), String> {
    run(&core, move |c| c.activity_undo(id)).await
}

// ---------- Spark import ----------

#[tauri::command]
pub async fn spark_import_preview(core: Shared<'_>) -> Result<SparkImportPreview, String> {
    run(&core, |c| c.spark_import_preview()).await
}

#[tauri::command]
pub async fn spark_import_run(
    core: Shared<'_>,
    selections: Vec<SparkImportSelection>,
) -> Result<Vec<SparkImportResult>, String> {
    run(&core, move |c| c.spark_import_run(&selections)).await
}
