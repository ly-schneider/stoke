//! Contacts.

use stoke_core::{Contact, ContactDetail, ContactFilter, ContactInput, ContactPatch, Id, Origin};

use crate::core::Core;
use crate::error::AppResult;

impl Core {
    pub fn contacts_list(
        &self,
        filter: ContactFilter,
        query: Option<&str>,
    ) -> AppResult<Vec<Contact>> {
        Ok(self.store.contacts_list(filter, query)?)
    }

    pub fn contact_get(&self, id: Id) -> AppResult<ContactDetail> {
        Ok(self.store.contact_get(id)?)
    }

    pub fn contact_create(&self, input: &ContactInput) -> AppResult<Contact> {
        let contact = self.store.contact_create(input, Origin::User)?;
        self.mail_changed(Vec::new());
        Ok(contact)
    }

    /// Importance, blocking and image trust show up in the mail views too, hence `mailChanged`.
    pub fn contact_update(&self, id: Id, patch: &ContactPatch) -> AppResult<Contact> {
        let contact = self.store.contact_update(id, patch, Origin::User)?;
        let accounts = self
            .store
            .contact_get(id)
            .map(|d| d.account_ids)
            .unwrap_or_default();
        self.mail_changed(accounts);
        Ok(contact)
    }
}
