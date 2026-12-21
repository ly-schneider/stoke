import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ApiError } from "./errors";
import type { StokeApi, StokeEvent } from "./types";

async function call<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (err) {
    throw new ApiError(typeof err === "string" ? err : String(err));
  }
}

export function createTauriApi(): StokeApi {
  return {
    accountsList: () => call("accounts_list"),
    accountTest: (input, password) => call("account_test", { input, password }),
    accountAdd: (input, password) => call("account_add", { input, password }),
    accountUpdate: (id, input, password) => call("account_update", { id, input, password }),
    accountRemove: (id) => call("account_remove", { id }),
    accountSetMcpAccess: (id, access) => call("account_set_mcp_access", { id, access }),
    accountSetSignature: (id, signature) => call("account_set_signature", { id, signature }),
    syncNow: (accountId) => call("sync_now", { accountId }),

    foldersList: () => call("folders_list"),

    threadsList: (query) => call("threads_list", { query }),
    threadGet: (threadId) => call("thread_get", { threadId }),
    threadsAction: (threadIds, action) => call("threads_action", { threadIds, action }),
    messageAllowRemoteImages: (messageId, scope) => call("message_allow_remote_images", { messageId, scope }),
    messageUnsubscribe: (messageId) => call("message_unsubscribe", { messageId }),
    attachmentOpen: (attachmentId) => call("attachment_open", { attachmentId }),
    attachmentSave: (attachmentId) => call("attachment_save", { attachmentId }),
    search: (query, limit) => call("search", { query, limit }),

    contactsList: (filter, query) => call("contacts_list", { filter, query }),
    contactGet: (id) => call("contact_get", { id }),
    contactCreate: (input) => call("contact_create", { input }),
    contactUpdate: (id, patch) => call("contact_update", { id, patch }),

    draftCreate: (mode, accountId, sourceMessageId) => call("draft_create", { mode, accountId, sourceMessageId }),
    draftGet: (id) => call("draft_get", { id }),
    draftSave: (input) => call("draft_save", { input }),
    draftDelete: (id) => call("draft_delete", { id }),
    draftAttach: (id) => call("draft_attach", { id }),
    draftDetach: (id, attachmentId) => call("draft_detach", { id, attachmentId }),
    draftSend: (id, sendAt) => call("draft_send", { id, sendAt }),
    draftCancelSend: (id) => call("draft_cancel_send", { id }),

    aiRewrite: (request) => call("ai_rewrite", { request }),
    aiWriteDraft: (draftId, brief) => call("ai_write_draft", { draftId, brief }),
    aiModels: () => call("ai_models"),

    siftQueue: (accountId) => call("sift_queue", { accountId }),
    siftAssess: (threadIds) => call("sift_assess", { threadIds }),
    siftApply: (input) => call("sift_apply", { input }),

    rulesList: () => call("rules_list"),
    ruleSave: (input) => call("rule_save", { input }),
    ruleDelete: (id) => call("rule_delete", { id }),

    settingsGet: () => call("settings_get"),
    settingsUpdate: (patch) => call("settings_update", { patch }),
    settingsSetOpenRouterKey: (key) => call("settings_set_open_router_key", { key }),
    settingsCheckOpenRouterKey: () => call("settings_check_open_router_key"),

    activityList: (limit) => call("activity_list", { limit }),
    activityUndo: (id) => call("activity_undo", { id }),

    sparkImportPreview: () => call("spark_import_preview"),
    sparkImportRun: (selections) => call("spark_import_run", { selections }),

    onEvent: (handler) => listen<StokeEvent>("stoke://event", (event) => handler(event.payload)),
  };
}
