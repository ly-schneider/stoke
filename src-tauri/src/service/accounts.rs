//! Accounts and sync.

use stoke_core::{
    Account, AccountInput, Id, McpAccess, ServerConfig, SparkImportPreview, SparkImportResult,
    SparkImportSelection, StokeEvent,
};
use stoke_import::SparkData;
use stoke_sync::account_password_name;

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

    fn account_by_email(&self, email: &str) -> AppResult<Option<Account>> {
        let email = email.trim();
        Ok(self
            .store
            .accounts_list()?
            .into_iter()
            .find(|a| a.email.trim().eq_ignore_ascii_case(email)))
    }

    /// Without a password (editing an account without retyping it) the test uses the one
    /// stored for the existing account with this address.
    pub fn account_test(&self, input: &AccountInput, password: Option<&str>) -> AppResult<()> {
        check_input(input)?;
        let stored;
        let password = match password {
            Some(p) => {
                check_password(p)?;
                p
            }
            None => {
                let account = self
                    .account_by_email(&input.email)?
                    .ok_or_else(|| AppError::invalid("Bitte das Passwort angeben."))?;
                stored = self
                    .secrets
                    .get(&account_password_name(account.id))?
                    .ok_or_else(|| {
                        AppError::invalid(
                            "Für dieses Konto ist kein Passwort gespeichert. Bitte gib es ein.",
                        )
                    })?;
                stored.expose()
            }
        };
        Ok(self.wait(self.engine.test_account(input, password))?)
    }

    /// Stores the account and its password (Keychain), then starts syncing it.
    pub fn account_add(&self, input: &AccountInput, password: &str) -> AppResult<Account> {
        check_input(input)?;
        check_password(password)?;
        if self.account_by_email(&input.email)?.is_some() {
            return Err(AppError::invalid("Dieses Konto ist schon eingerichtet."));
        }
        let account = self.store.account_add(input)?;
        if let Err(e) = self
            .secrets
            .set(&account_password_name(account.id), password)
        {
            // Without its password the account could never sync; do not keep half of it.
            self.store.account_remove(account.id)?;
            return Err(e.into());
        }
        self.accounts_changed();
        self.engine.sync_now(Some(account.id));
        self.emit(StokeEvent::AccountsChanged);
        Ok(self.store.account_get(account.id)?)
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
        if self
            .account_by_email(&input.email)?
            .is_some_and(|other| other.id != id)
        {
            return Err(AppError::invalid(
                "Diese Adresse gehört schon zu einem anderen Konto.",
            ));
        }
        let account = self.store.account_update(id, input)?;
        if let Some(p) = password {
            self.secrets.set(&account_password_name(id), p)?;
        }
        self.accounts_changed();
        if password.is_some() {
            self.engine.sync_now(Some(id));
        }
        self.emit(StokeEvent::AccountsChanged);
        Ok(account)
    }

    /// Removes the account, its mail and its Keychain entry (SQLite may reuse the id).
    pub fn account_remove(&self, id: Id) -> AppResult<()> {
        self.store.account_remove(id)?;
        if let Err(e) = self.secrets.delete(&account_password_name(id)) {
            tracing::warn!(error = %e, "delete account password");
        }
        self.accounts_changed();
        self.emit(StokeEvent::AccountsChanged);
        self.emit(StokeEvent::MailChanged {
            account_ids: vec![id],
        });
        Ok(())
    }

    /// Lets the engine start, restart or stop workers. A failure here is logged: the account
    /// is stored and the engine picks it up at the next start.
    fn accounts_changed(&self) {
        if let Err(e) = self.wait(self.engine.accounts_changed()) {
            tracing::warn!(error = %e, "reload accounts");
        }
    }

    pub fn account_set_mcp_access(&self, id: Id, access: McpAccess) -> AppResult<()> {
        self.store.account_set_mcp_access(id, access)?;
        self.emit(StokeEvent::AccountsChanged);
        Ok(())
    }

    pub fn account_set_signature(&self, id: Id, signature: &str) -> AppResult<()> {
        self.store.account_set_signature(id, signature)?;
        self.emit(StokeEvent::AccountsChanged);
        Ok(())
    }

    pub fn sync_now(&self, account_id: Option<Id>) -> AppResult<()> {
        if let Some(id) = account_id {
            self.store.account_get(id)?;
        }
        self.engine.sync_now(account_id);
        Ok(())
    }

    /// What Spark has to offer, or `found: false` when Spark is not on this Mac.
    pub fn spark_import_preview(&self) -> AppResult<SparkImportPreview> {
        match self.spark_data()? {
            Some(data) => Ok(stoke_import::preview(&data, &self.store)?),
            None => Ok(stoke_import::not_found_preview()),
        }
    }

    pub fn spark_import_run(
        &self,
        selections: &[SparkImportSelection],
    ) -> AppResult<Vec<SparkImportResult>> {
        let data = self
            .spark_data()?
            .ok_or_else(|| AppError::invalid("Spark wurde auf diesem Mac nicht gefunden."))?;
        self.import_spark(&data, selections)
    }

    fn spark_data(&self) -> AppResult<Option<SparkData>> {
        match (self.spark_dir)() {
            Some(dir) => Ok(Some(stoke_import::read(&dir)?)),
            None => Ok(None),
        }
    }

    /// Adds each selected account whose login works with the typed password; a failure is
    /// that item's error and does not stop the others. Then imports the contacts once.
    pub(crate) fn import_spark(
        &self,
        data: &SparkData,
        selections: &[SparkImportSelection],
    ) -> AppResult<Vec<SparkImportResult>> {
        let mut results = Vec::with_capacity(selections.len());
        for selection in selections {
            let outcome = match stoke_import::account_input(data, selection.index) {
                None => Err(AppError::invalid(
                    "Dieses Konto gibt es in Spark nicht mehr.",
                )),
                Some(mut input) => {
                    if input.name.trim().is_empty() {
                        input.name = input.email.clone();
                    }
                    self.account_test(&input, Some(&selection.password))
                        .and_then(|()| self.account_add(&input, &selection.password))
                }
            };
            results.push(match outcome {
                Ok(account) => SparkImportResult {
                    index: selection.index,
                    ok: true,
                    account_id: Some(account.id),
                    error: None,
                },
                Err(e) => SparkImportResult {
                    index: selection.index,
                    ok: false,
                    account_id: None,
                    error: Some(e.to_string()),
                },
            });
        }
        match stoke_import::import_contacts(&self.store, data) {
            Ok(report) => tracing::info!(
                created = report.created,
                updated = report.updated,
                failed = report.failed,
                "spark contacts imported"
            ),
            Err(e) => tracing::warn!(error = %e, "spark contacts"),
        }
        self.emit(StokeEvent::AccountsChanged);
        self.mail_changed(Vec::new());
        Ok(results)
    }
}
