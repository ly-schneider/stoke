use stoke_core::{ContactInput, ContactPatch, Origin, Store};

use crate::{ImportError, SparkData};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ContactImportReport {
    pub created: usize,
    /// Existing contacts that got a name or the blocked flag from Spark.
    pub updated: usize,
    pub unchanged: usize,
    pub blocked: usize,
    pub failed: usize,
}

/// Adds Spark's contacts to Stoke's address book. Never overwrites a name the owner already has
/// and never unblocks anyone.
pub fn import_contacts(
    store: &Store,
    data: &SparkData,
) -> Result<ContactImportReport, ImportError> {
    let mut report = ContactImportReport::default();
    for spark in &data.contacts {
        let Some(existing) = store.contact_by_email(&spark.email)? else {
            let input = ContactInput {
                name: spark.name.clone(),
                email: spark.email.clone(),
                company: None,
                phone: None,
            };
            let Ok(created) = store.contact_create(&input, Origin::User) else {
                report.failed += 1;
                continue;
            };
            report.created += 1;
            if spark.blocked {
                set_blocked(store, created.id, &mut report)?;
            }
            continue;
        };

        let patch = ContactPatch {
            name: (existing.name.trim().is_empty() && !spark.name.is_empty())
                .then(|| spark.name.clone()),
            blocked: (spark.blocked && !existing.blocked).then_some(true),
            ..ContactPatch::default()
        };
        if patch == ContactPatch::default() {
            report.unchanged += 1;
            continue;
        }
        if patch.blocked.is_some() {
            report.blocked += 1;
        }
        store.contact_update(existing.id, &patch, Origin::User)?;
        report.updated += 1;
    }
    Ok(report)
}

fn set_blocked(
    store: &Store,
    id: stoke_core::Id,
    report: &mut ContactImportReport,
) -> Result<(), ImportError> {
    let patch = ContactPatch {
        blocked: Some(true),
        ..ContactPatch::default()
    };
    store.contact_update(id, &patch, Origin::User)?;
    report.blocked += 1;
    Ok(())
}
