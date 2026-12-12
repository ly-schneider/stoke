//! Accounts and sync.

use stoke_core::{Account, AccountInput, Id, McpAccess, ServerConfig, StokeEvent};

use crate::core::Core;
use crate::error::{AppError, AppResult};

fn check_server(label: &str, s: &ServerConfig) -> AppResult<()> {
    let host = s.host.trim();
    if host.is_empty() || host.contains(char::is_whitespace) || host.contains('/') {
        return Err(AppError::invalid(format!(
            "Bitte einen gültigen {label}-Server angeben."
        )));
    }
    if s.port == 0 {
        return Err(AppError::invalid(format!(
            "Bitte einen gültigen {label}-Port angeben."
        )));
    }
    if s.username.trim().is_empty() {
        return Err(AppError::invalid(format!(
            "Bitte den {label}-Benutzernamen angeben."
        )));
    }
    Ok(())
}

pub(crate) fn check_input(input: &AccountInput) -> AppResult<()> {
    let email = input.email.trim();
    let valid_email = email.split_once('@').is_some_and(|(local, domain)| {
        !local.is_empty() && domain.contains('.') && !email.contains(char::is_whitespace)
    });
    if !valid_email {
        return Err(AppError::invalid(
            "Bitte eine gültige E-Mail-Adresse angeben.",
        ));
    }
    if input.name.trim().is_empty() {
        return Err(AppError::invalid(
            "Bitte einen Namen für das Konto angeben.",
        ));
    }
    check_server("IMAP", &input.imap)?;
    check_server("SMTP", &input.smtp)
}

fn check_password(password: &str) -> AppResult<()> {
    if password.is_empty() {
        return Err(AppError::invalid("Bitte das Passwort angeben."));
    }
    Ok(())
}

impl Core {
    pub fn accounts_list(&self) -> AppResult<Vec<Account>> {
        Ok(self.store.accounts_list()?)
    }

    pub fn account_test(&self, input: &AccountInput, password: Option<&str>) -> AppResult<()> {
        check_input(input)?;
        match password {
            Some(p) => check_password(p)?,
            None => {
                let email = input.email.trim();
                let known = self
                    .store
                    .accounts_list()?
                    .iter()
                    .any(|a| a.email.eq_ignore_ascii_case(email));
                if !known {
                    return Err(AppError::invalid("Bitte das Passwort angeben."));
                }
            }
        }
        Ok(self.wait(self.engine.test_account(input, password))?)
    }

    /// Stores the account, then hands it with its password to the engine (Keychain, sync).
    pub fn account_add(&self, input: &AccountInput, password: &str) -> AppResult<Account> {
        check_input(input)?;
        check_password(password)?;
        let account = self.store.account_add(input)?;
        let connected = self.wait(self.engine.connect_account(&account, Some(password)));
        let account = self.store.account_get(account.id)?;
        self.emit(StokeEvent::AccountsChanged);
        connected?;
        Ok(account)
    }

    pub fn account_update(
        &self,
        id: Id,
        input: &AccountInput,
        password: Option<&str>,
    ) -> AppResult<Account> {
        check_input(input)?;
        if let Some(p) = password {
            check_password(p)?;
        }
        let account = self.store.account_update(id, input)?;
        let connected = self.wait(self.engine.connect_account(&account, password));
        let account = self.store.account_get(id)?;
        self.emit(StokeEvent::AccountsChanged);
        connected?;
        Ok(account)
    }

    pub fn account_remove(&self, id: Id) -> AppResult<()> {
        self.store.account_get(id)?;
        if let Err(e) = self.wait(self.engine.disconnect_account(id)) {
            tracing::warn!(error = %e, "disconnect account");
        }
        self.store.account_remove(id)?;
        self.emit(StokeEvent::AccountsChanged);
        self.emit(StokeEvent::MailChanged {
            account_ids: vec![id],
        });
        Ok(())
    }

    pub fn account_set_mcp_access(&self, id: Id, access: McpAccess) -> AppResult<()> {
        self.store.account_set_mcp_access(id, access)?;
        self.emit(StokeEvent::AccountsChanged);
        Ok(())
    }

    pub fn sync_now(&self, account_id: Option<Id>) -> AppResult<()> {
        if let Some(id) = account_id {
            self.store.account_get(id)?;
        }
        Ok(self.wait(self.engine.sync_now(account_id))?)
    }
}
