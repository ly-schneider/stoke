//! What the owner allows Claude to do, read fresh from the database for every tool call.

use stoke_core::{Account, Id, McpAccess, McpSettings, Store};

use crate::error::ToolError;

/// Where the owner finds the switches, as the app labels it.
pub const SETTINGS_PLACE: &str = "Einstellungen > KI & Claude";
pub const ACCOUNTS_PLACE: &str = "Einstellungen > Konten";

/// The global switches in the app's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Permission {
    Read,
    Drafts,
    Organize,
    Contacts,
    Rules,
}

impl Permission {
    pub const ALL: [Permission; 5] = [
        Permission::Read,
        Permission::Drafts,
        Permission::Organize,
        Permission::Contacts,
        Permission::Rules,
    ];

    /// The switch's label in the app.
    pub fn label_de(self) -> &'static str {
        match self {
            Permission::Read => "Lesen und suchen",
            Permission::Drafts => "Entwürfe schreiben",
            Permission::Organize => "Verschieben, archivieren, markieren",
            Permission::Contacts => "Kontakte lesen",
            Permission::Rules => "Regeln und Blockliste ändern",
        }
    }

    fn activity(self) -> &'static str {
        match self {
            Permission::Read => "read or search mail",
            Permission::Drafts => "write drafts",
            Permission::Organize => "move, archive or mark mail",
            Permission::Contacts => "read contacts",
            Permission::Rules => "change rules or the block list",
        }
    }

    pub fn is_on(self, s: &McpSettings) -> bool {
        match self {
            Permission::Read => s.allow_read,
            Permission::Drafts => s.allow_drafts,
            Permission::Organize => s.allow_organize,
            Permission::Contacts => s.allow_contacts,
            Permission::Rules => s.allow_rules,
        }
    }
}

/// The app's label for an account's access level.
pub fn access_label_de(level: McpAccess) -> &'static str {
    match level {
        McpAccess::None => "Kein Zugriff",
        McpAccess::Read => "Lesen",
        McpAccess::Triage => "Sortieren",
    }
}

/// A snapshot of the switches and every account's access level.
#[derive(Debug, Clone)]
pub struct Access {
    settings: McpSettings,
    accounts: Vec<Account>,
    visible_ids: Vec<Id>,
}

impl Access {
    pub fn load(store: &Store) -> Result<Access, ToolError> {
        let accounts = store.accounts_list()?;
        let visible_ids = accounts
            .iter()
            .filter(|a| a.mcp_access != McpAccess::None)
            .map(|a| a.id)
            .collect();
        Ok(Access {
            settings: store.settings_get()?.mcp,
            accounts,
            visible_ids,
        })
    }

    /// The scope handed to core's `_scoped` reads.
    pub fn visible_ids(&self) -> &[Id] {
        &self.visible_ids
    }

    pub fn allows(&self, p: Permission) -> bool {
        p.is_on(&self.settings)
    }

    pub fn require(&self, p: Permission) -> Result<(), ToolError> {
        if self.allows(p) {
            return Ok(());
        }
        Err(ToolError::Denied(format!(
            "The owner has not allowed Claude to {} in Stoke. They can turn on «{}» in the Stoke app under {SETTINGS_PLACE}.",
            p.activity(),
            p.label_de()
        )))
    }

    pub fn is_visible(&self, account_id: Id) -> bool {
        self.visible_ids.contains(&account_id)
    }

    /// Accounts set to "Kein Zugriff" exist for Claude in no form at all.
    pub fn visible(&self, account_id: Id) -> Result<&Account, ToolError> {
        self.accounts
            .iter()
            .find(|a| a.id == account_id && a.mcp_access != McpAccess::None)
            .ok_or(ToolError::not_found("account", account_id))
    }

    pub fn visible_accounts(&self) -> impl Iterator<Item = &Account> {
        self.accounts
            .iter()
            .filter(|a| a.mcp_access != McpAccess::None)
    }

    pub fn hides_any(&self) -> bool {
        self.accounts
            .iter()
            .any(|a| a.mcp_access == McpAccess::None)
    }

    /// The account is visible and set to triage, so Claude may change its mail.
    pub fn require_triage(&self, account_id: Id) -> Result<&Account, ToolError> {
        let account = self.visible(account_id)?;
        if account.mcp_access == McpAccess::Triage {
            return Ok(account);
        }
        Err(ToolError::Denied(format!(
            "The account «{}» ({}) is set to «{}» for Claude, so Claude can read it but not change it. The owner can set it to «{}» in the Stoke app under {ACCOUNTS_PLACE}.",
            account.name,
            account.email,
            access_label_de(account.mcp_access),
            access_label_de(McpAccess::Triage)
        )))
    }

    /// For changes that reach every account, such as a rule without an account.
    pub fn require_triage_everywhere(&self, what: &str) -> Result<(), ToolError> {
        let limited: Vec<String> = self
            .accounts
            .iter()
            .filter(|a| a.mcp_access != McpAccess::Triage)
            .filter_map(|a| match a.mcp_access {
                McpAccess::None => None,
                level => Some(format!("«{}» ({})", a.name, access_label_de(level))),
            })
            .collect();
        if limited.is_empty() && !self.hides_any() {
            return Ok(());
        }
        let triage = access_label_de(McpAccess::Triage);
        let mut msg = format!(
            "{what} would affect every account, which Claude may only do when every account is set to «{triage}». Give an accountId instead"
        );
        if !limited.is_empty() {
            msg.push_str(&format!(". Not set to «{triage}»: {}", limited.join(", ")));
        }
        msg.push_str(&format!(
            ". The owner can change this in the Stoke app under {ACCOUNTS_PLACE}."
        ));
        Err(ToolError::Denied(msg))
    }
}
