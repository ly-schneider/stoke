//! Contacts, created from mail during ingest and edited by the user (or MCP).

use rusqlite::{Connection, OptionalExtension, Row, params};

use crate::activity::{self, Change};
use crate::error::{Error, OrNotFound, Result};
use crate::ingest::IncomingMessage;
use crate::queries;
use crate::rules;
use crate::store::Store;
use crate::types::{
    Address, Contact, ContactDetail, ContactFilter, ContactInput, ContactKind, ContactPatch, Id,
    Origin,
};
use crate::util::{guess_contact_kind, logo_domain, normalize_email};

const RECENT_THREADS: u32 = 20;

const CONTACT_COLS: &str = "id, name, email, kind, company, phone, logo_domain, important, blocked, \
     spam, trust_images, received_count + sent_count, first_seen, last_seen";

fn contact_from_row(r: &Row<'_>) -> rusqlite::Result<Contact> {
    Ok(Contact {
        id: r.get(0)?,
        name: r.get(1)?,
        email: r.get(2)?,
        kind: r.get(3)?,
        company: r.get(4)?,
        phone: r.get(5)?,
        logo_domain: r.get(6)?,
        important: r.get(7)?,
        blocked: r.get(8)?,
        spam: r.get(9)?,
        trust_images: r.get(10)?,
        message_count: r.get(11)?,
        first_seen: r.get(12)?,
        last_seen: r.get(13)?,
    })
}

pub(crate) fn contact_get(conn: &Connection, id: Id) -> Result<Contact> {
    let sql = format!("SELECT {CONTACT_COLS} FROM contacts WHERE id = ?1");
    conn.prepare_cached(&sql)?
        .query_row([id], contact_from_row)
        .or_not_found("Kontakt", id)
}

/// Whether a contact is manual or observed in an account in the JSON array `?{param}`.
fn contact_in_scope(param: u8) -> String {
    format!(
        "(contacts.manual = 1 OR EXISTS (SELECT 1 FROM contact_observations co WHERE co.contact_id = contacts.id
                                           AND co.account_id IN (SELECT value FROM json_each(?{param}))))"
    )
}

fn contact_detail(c: &Connection, id: Id, accounts: Option<&[Id]>) -> Result<ContactDetail> {
    let contact = contact_get(c, id)?;
    let mut account_ids: Vec<Id> = {
        let mut stmt = c.prepare_cached(
            "SELECT DISTINCT account_id FROM contact_observations WHERE contact_id = ?1 ORDER BY account_id",
        )?;
        let rows = stmt.query_map([id], |r| r.get(0))?;
        rows.collect::<rusqlite::Result<_>>()?
    };
    if let Some(visible) = accounts {
        let manual: bool = c
            .prepare_cached("SELECT manual FROM contacts WHERE id = ?1")?
            .query_row([id], |r| r.get(0))?;
        let in_scope = account_ids.iter().any(|a| visible.contains(a));
        if !manual && !in_scope {
            return Err(Error::not_found("Kontakt", id));
        }
        account_ids.retain(|a| visible.contains(a));
    }
    let thread_ids: Vec<Id> = {
        let mut stmt = c.prepare_cached(
            "SELECT thread_id, account_id FROM messages WHERE from_email = ?1
             GROUP BY thread_id ORDER BY max(date) DESC",
        )?;
        let rows = stmt.query_map([&contact.email], |r| {
            Ok((r.get::<_, Id>(0)?, r.get::<_, Id>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (thread, account) = row?;
            if accounts.is_none_or(|v| v.contains(&account)) {
                out.push(thread);
                if out.len() >= RECENT_THREADS as usize {
                    break;
                }
            }
        }
        out
    };
    let recent = queries::summaries_by_id(c, &thread_ids)?;
    let mut rule_ids = rules::rules_mentioning(c, &contact.email)?;
    if let Some(visible) = accounts {
        let mut stmt = c.prepare_cached("SELECT account_id FROM rules WHERE id = ?1")?;
        let mut keep = Vec::with_capacity(rule_ids.len());
        for rid in rule_ids {
            let account: Option<Id> = stmt.query_row([rid], |r| r.get(0))?;
            if account.is_none_or(|a| visible.contains(&a)) {
                keep.push(rid);
            }
        }
        rule_ids = keep;
    }
    Ok(ContactDetail {
        contact,
        account_ids,
        recent,
        rule_ids,
    })
}

pub(crate) fn contact_by_email(conn: &Connection, email: &str) -> Result<Option<Contact>> {
    let sql = format!("SELECT {CONTACT_COLS} FROM contacts WHERE email = ?1");
    Ok(conn
        .prepare_cached(&sql)?
        .query_row([normalize_email(email)], contact_from_row)
        .optional()?)
}

fn upsert(conn: &Connection, addr: &Address, kind: ContactKind, at: i64) -> Result<Option<Id>> {
    let email = normalize_email(&addr.email);
    if email.is_empty() || !email.contains('@') {
        return Ok(None);
    }
    let name = addr.name.as_deref().map(str::trim).unwrap_or("");
    let id: Id = conn
        .prepare_cached(
            "INSERT INTO contacts (email, name, kind, logo_domain, received_count, sent_count)
             VALUES (?1, ?2, ?3, ?4, 0, 0)
             ON CONFLICT (email) DO UPDATE SET
               name = CASE
                 WHEN contacts.name_locked = 0 AND excluded.name <> ''
                      AND (contacts.name = '' OR ?5 >= coalesce(contacts.last_seen, 0))
                 THEN excluded.name ELSE contacts.name END,
               kind = CASE WHEN excluded.kind = 'company' THEN 'company' ELSE contacts.kind END
             RETURNING id",
        )?
        .query_row(params![email, name, kind, logo_domain(&email), at], |r| {
            r.get(0)
        })?;
    Ok(Some(id))
}

struct ObservationContext {
    account_id: Id,
    local_message_id: Id,
    logical_key: String,
    at: i64,
}

fn observe_address(
    conn: &Connection,
    context: &ObservationContext,
    addr: &Address,
    direction: &str,
    kind: ContactKind,
) -> Result<()> {
    let Some(contact_id) = upsert(conn, addr, kind, context.at)? else {
        return Ok(());
    };
    let inserted_id: Option<Id> = conn
        .prepare_cached(
            "INSERT INTO contact_observations (account_id, logical_key, contact_id, direction, observed_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (account_id, logical_key, contact_id, direction) DO NOTHING
             RETURNING id",
        )?
        .query_row(
            params![context.account_id, context.logical_key, contact_id, direction, context.at],
            |r| r.get(0),
        )
        .optional()?;
    let observation_id = match inserted_id {
        Some(id) => id,
        None => conn
            .prepare_cached(
                "SELECT id FROM contact_observations
                 WHERE account_id = ?1 AND logical_key = ?2 AND contact_id = ?3 AND direction = ?4",
            )?
            .query_row(
                params![
                    context.account_id,
                    context.logical_key,
                    contact_id,
                    direction
                ],
                |r| r.get(0),
            )?,
    };
    conn.prepare_cached(
        "INSERT OR IGNORE INTO message_contact_observations (message_id, observation_id)
         VALUES (?1, ?2)",
    )?
    .execute(params![context.local_message_id, observation_id])?;
    Ok(())
}

/// Associates each remote copy with one logical message observation for this account.
pub(crate) fn record_message(
    conn: &Connection,
    account_id: Id,
    local_message_id: Id,
    message_id: Option<&str>,
    msg: &IncomingMessage,
    outgoing: bool,
    list_mail: bool,
) -> Result<()> {
    let fallback_key = format!("row:{local_message_id}");
    let context = ObservationContext {
        account_id,
        local_message_id,
        logical_key: message_id
            .map(|id| format!("mid:{id}"))
            .unwrap_or(fallback_key),
        at: msg.date,
    };
    if outgoing {
        for addr in msg.to.iter().chain(&msg.cc).chain(&msg.bcc) {
            observe_address(
                conn,
                &context,
                addr,
                "sent",
                guess_contact_kind(addr, false),
            )?;
        }
    } else {
        let kind = guess_contact_kind(&msg.from, list_mail);
        observe_address(conn, &context, &msg.from, "received", kind)?;
    }
    Ok(())
}

impl Store {
    /// Contacts matching the filter and an optional free-text query (name, email, company),
    /// ordered by name.
    pub fn contacts_list(
        &self,
        filter: ContactFilter,
        query: Option<&str>,
    ) -> Result<Vec<Contact>> {
        self.contacts_list_in(filter, query, None)
    }

    /// Like `contacts_list`, limited to contacts visible with the given accounts: a contact is
    /// visible when mail from or to it was seen in at least one of them, or when created by hand.
    pub fn contacts_list_scoped(
        &self,
        filter: ContactFilter,
        query: Option<&str>,
        accounts: &[Id],
    ) -> Result<Vec<Contact>> {
        self.contacts_list_in(filter, query, Some(accounts))
    }

    fn contacts_list_in(
        &self,
        filter: ContactFilter,
        query: Option<&str>,
        accounts: Option<&[Id]>,
    ) -> Result<Vec<Contact>> {
        let scope = accounts.map(serde_json::to_string).transpose()?;
        self.read(|c| {
            let filter_sql = match filter {
                ContactFilter::All => "blocked = 0",
                ContactFilter::People => "blocked = 0 AND kind = 'person'",
                ContactFilter::Companies => "blocked = 0 AND kind = 'company'",
                ContactFilter::Blocked => "blocked = 1",
            };
            let scope_sql = if scope.is_some() {
                format!(" AND {}", contact_in_scope(2))
            } else {
                String::new()
            };
            let pattern = query
                .map(str::trim)
                .filter(|q| !q.is_empty())
                .map(|q| format!("%{}%", escape_like(&q.to_lowercase())));
            let sql = format!(
                "SELECT {CONTACT_COLS} FROM contacts WHERE {filter_sql}{scope_sql}
                   AND (?1 IS NULL OR lower(name) LIKE ?1 ESCAPE '\\' OR email LIKE ?1 ESCAPE '\\'
                        OR lower(coalesce(company, '')) LIKE ?1 ESCAPE '\\')
                 ORDER BY CASE WHEN name = '' THEN email ELSE name END COLLATE NOCASE, id"
            );
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = match &scope {
                Some(scope) => stmt
                    .query_map(params![pattern, scope], contact_from_row)?
                    .collect::<rusqlite::Result<_>>()?,
                None => stmt
                    .query_map([pattern], contact_from_row)?
                    .collect::<rusqlite::Result<_>>()?,
            };
            Ok(rows)
        })
    }

    pub fn contact_get(&self, id: Id) -> Result<ContactDetail> {
        self.read(|c| contact_detail(c, id, None))
    }

    /// Like `contact_get` for a caller that may see only the given accounts: a contact that is
    /// not visible (see `contacts_list_scoped`) is "not found", and `accountIds`, `recent` and
    /// `ruleIds` leave out the other accounts.
    pub fn contact_get_scoped(&self, id: Id, accounts: &[Id]) -> Result<ContactDetail> {
        self.read(|c| contact_detail(c, id, Some(accounts)))
    }

    /// True when the owner has sent mail to this address (from any account).
    pub fn contact_written_to(&self, email: &str) -> Result<bool> {
        self.read(|c| {
            Ok(
                c.prepare_cached("SELECT sent_count > 0 FROM contacts WHERE email = ?1")?
                    .query_row([normalize_email(email)], |r| r.get(0))
                    .optional()?
                    .unwrap_or(false),
            )
        })
    }

    pub fn contact_by_email(&self, email: &str) -> Result<Option<Contact>> {
        self.read(|c| contact_by_email(c, email))
    }

    /// Creates a contact by hand. Fails if the address is already known. With origin `mcp` or
    /// `rule` the creation is logged and undoable.
    pub fn contact_create(&self, input: &ContactInput, origin: Origin) -> Result<Contact> {
        let email = normalize_email(&input.email);
        let valid = email
            .split_once('@')
            .is_some_and(|(local, domain)| !local.is_empty() && domain.contains('.'))
            && !email.contains(char::is_whitespace);
        if !valid {
            return Err(Error::invalid("Bitte eine gültige E-Mail-Adresse angeben."));
        }
        let name = input.name.trim();
        let clean = |v: &Option<String>| {
            v.as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        self.write(|tx| {
            if contact_by_email(tx, &email)?.is_some() {
                return Err(Error::invalid("Diesen Kontakt gibt es schon."));
            }
            let kind = guess_contact_kind(&Address::new(Some(name), &email), false);
            tx.execute(
                "INSERT INTO contacts (email, name, name_locked, kind, company, phone, logo_domain, manual)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1)",
                params![
                    email,
                    name,
                    !name.is_empty(),
                    kind,
                    clean(&input.company),
                    clean(&input.phone),
                    logo_domain(&email)
                ],
            )?;
            let id = tx.last_insert_rowid();
            if origin.is_logged() {
                let label = if name.is_empty() {
                    email.as_str()
                } else {
                    name
                };
                activity::record(
                    tx,
                    origin,
                    &format!("Kontakt «{label}» erstellt"),
                    None,
                    self.now(),
                    &Change::ContactCreated { contact_id: id },
                )?;
            }
            contact_get(tx, id)
        })
    }

    /// Applies a patch. With origin `mcp` or `rule` the change is logged and undoable.
    pub fn contact_update(&self, id: Id, patch: &ContactPatch, origin: Origin) -> Result<Contact> {
        let now = self.now();
        self.write(|tx| {
            let before = contact_get(tx, id)?;
            apply_patch(tx, id, patch)?;
            let after = contact_get(tx, id)?;
            if origin.is_logged() && before != after {
                let label = if after.name.is_empty() {
                    &after.email
                } else {
                    &after.name
                };
                activity::record(
                    tx,
                    origin,
                    &format!("Kontakt «{label}» geändert"),
                    None,
                    now,
                    &Change::ContactUpdated {
                        contact_id: id,
                        before: restore_patch(&before),
                    },
                )?;
            }
            Ok(after)
        })
    }
}

pub(crate) fn apply_patch(conn: &Connection, id: Id, patch: &ContactPatch) -> Result<()> {
    if let Some(name) = &patch.name {
        let name = name.trim();
        if name.is_empty() {
            return Err(Error::invalid("Der Name darf nicht leer sein."));
        }
        conn.execute(
            "UPDATE contacts SET name = ?2, name_locked = 1 WHERE id = ?1",
            params![id, name],
        )?;
    }
    if let Some(company) = &patch.company {
        conn.execute(
            "UPDATE contacts SET company = ?2 WHERE id = ?1",
            params![
                id,
                company.as_deref().map(str::trim).filter(|s| !s.is_empty())
            ],
        )?;
    }
    if let Some(phone) = &patch.phone {
        conn.execute(
            "UPDATE contacts SET phone = ?2 WHERE id = ?1",
            params![
                id,
                phone.as_deref().map(str::trim).filter(|s| !s.is_empty())
            ],
        )?;
    }
    for (column, value) in [
        ("important", patch.important),
        ("blocked", patch.blocked),
        ("spam", patch.spam),
        ("trust_images", patch.trust_images),
    ] {
        if let Some(v) = value {
            conn.execute(
                &format!("UPDATE contacts SET {column} = ?2 WHERE id = ?1"),
                params![id, v],
            )?;
        }
    }
    Ok(())
}

/// The patch that restores `c`.
pub(crate) fn restore_patch(c: &Contact) -> ContactPatch {
    ContactPatch {
        name: (!c.name.is_empty()).then(|| c.name.clone()),
        company: Some(c.company.clone()),
        phone: Some(c.phone.clone()),
        important: Some(c.important),
        blocked: Some(c.blocked),
        spam: Some(c.spam),
        trust_images: Some(c.trust_images),
    }
}

pub(crate) fn escape_like(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if matches!(ch, '%' | '_' | '\\') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use crate::testutil::*;
    use crate::types::*;

    #[test]
    fn contacts_from_ingest() {
        let (store, acc) = store_with_account();
        let mut news = msg(1, "Angebote", "news@shop.example.com", 1_000);
        news.headers.list_id = Some("<news.shop.example.com>".into());
        let person = msg(2, "Hallo", "Anna.Muster@Example.org", 2_000);
        let person_again = msg(3, "Nochmals", "anna.muster@example.org", 3_000);
        let mut sent = msg(4, "Antwort", "acc@example.org", 4_000);
        sent.to = vec![Address::new(Some("Beat Beispiel"), "beat@gmail.com")];
        store
            .messages_upsert(acc.inbox, &[news, person, person_again])
            .unwrap();
        store.messages_upsert(acc.sent, &[sent]).unwrap();

        let all = store.contacts_list(ContactFilter::All, None).unwrap();
        assert_eq!(all.len(), 3);
        let anna = store
            .contact_by_email("anna.muster@example.org")
            .unwrap()
            .unwrap();
        assert_eq!(anna.kind, ContactKind::Person);
        assert_eq!(anna.message_count, 2);
        assert_eq!(anna.first_seen, Some(2_000));
        assert_eq!(anna.last_seen, Some(3_000));
        assert_eq!(anna.logo_domain.as_deref(), Some("example.org"));
        let shop = store
            .contact_by_email("news@shop.example.com")
            .unwrap()
            .unwrap();
        assert_eq!(shop.kind, ContactKind::Company);
        assert_eq!(shop.logo_domain.as_deref(), Some("example.com"));
        let beat = store.contact_by_email("beat@gmail.com").unwrap().unwrap();
        assert_eq!(beat.logo_domain, None, "free mail has no logo");
        assert_eq!(beat.name, "Beat Beispiel");

        let companies = store.contacts_list(ContactFilter::Companies, None).unwrap();
        assert_eq!(companies.len(), 1);
        let found = store
            .contacts_list(ContactFilter::All, Some("ANNA"))
            .unwrap();
        assert_eq!(found.len(), 1);
        let none = store.contacts_list(ContactFilter::All, Some("%")).unwrap();
        assert!(none.is_empty(), "LIKE wildcards are escaped");

        let detail = store.contact_get(anna.id).unwrap();
        assert_eq!(detail.account_ids, vec![acc.id]);
        assert_eq!(detail.recent.len(), 2);
    }

    #[test]
    fn patch_and_undo_via_mcp() {
        let (store, acc) = store_with_account();
        store
            .messages_upsert(acc.inbox, &[msg(1, "Hallo", "anna@example.org", 1_000)])
            .unwrap();
        let anna = store.contact_by_email("anna@example.org").unwrap().unwrap();
        let patch = ContactPatch {
            name: Some("Anna M.".into()),
            company: Some(Some("Muster AG".into())),
            blocked: Some(true),
            ..Default::default()
        };
        let updated = store.contact_update(anna.id, &patch, Actor::Mcp).unwrap();
        assert_eq!(updated.name, "Anna M.");
        assert!(updated.blocked);
        assert!(
            store
                .contacts_list(ContactFilter::All, None)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .contacts_list(ContactFilter::Blocked, None)
                .unwrap()
                .len(),
            1
        );

        let entries = store.activity_list(10).unwrap();
        assert_eq!(entries.len(), 1);
        store.activity_undo(entries[0].id, Actor::User).unwrap();
        let restored = store.contact_by_email("anna@example.org").unwrap().unwrap();
        assert!(!restored.blocked);
        assert_eq!(restored.company, None);

        // A locked name is not overwritten by later mail.
        store
            .messages_upsert(acc.inbox, &[msg(2, "Re", "anna@example.org", 5_000)])
            .unwrap();
        let after = store.contact_by_email("anna@example.org").unwrap().unwrap();
        assert_eq!(after.name, restored.name);
    }

    #[test]
    fn create_by_hand_and_undo() {
        let (store, acc) = store_with_account();
        let input = ContactInput {
            name: " Beat Beispiel ".into(),
            email: "Beat@Example.net".into(),
            company: Some("Beispiel AG".into()),
            phone: Some("  ".into()),
        };
        let c = store.contact_create(&input, Actor::User).unwrap();
        assert_eq!(c.email, "beat@example.net");
        assert_eq!(c.name, "Beat Beispiel");
        assert_eq!(c.company.as_deref(), Some("Beispiel AG"));
        assert_eq!(c.phone, None);
        assert_eq!(c.message_count, 0);
        assert_eq!(c.logo_domain.as_deref(), Some("example.net"));
        assert!(
            store.activity_list(10).unwrap().is_empty(),
            "user creation is not logged"
        );
        let dup = store.contact_create(&input, Actor::User).unwrap_err();
        assert_eq!(dup.to_string(), "Diesen Kontakt gibt es schon.");
        let bad = ContactInput {
            email: "kein at".into(),
            ..input.clone()
        };
        assert!(store.contact_create(&bad, Actor::User).is_err());

        // The hand-set name survives later mail from the address.
        store
            .messages_upsert(acc.inbox, &[msg(1, "Hallo", "beat@example.net", 1_000)])
            .unwrap();
        let after = store.contact_by_email("beat@example.net").unwrap().unwrap();
        assert_eq!(after.name, "Beat Beispiel");
        assert_eq!(after.message_count, 1);

        let mcp = ContactInput {
            name: String::new(),
            email: "carla@example.com".into(),
            company: None,
            phone: None,
        };
        let created = store.contact_create(&mcp, Actor::Mcp).unwrap();
        let entry = store.activity_list(1).unwrap().remove(0);
        assert_eq!(entry.summary, "Kontakt «carla@example.com» erstellt");
        store.activity_undo(entry.id, Actor::User).unwrap();
        assert!(
            store
                .contact_by_email("carla@example.com")
                .unwrap()
                .is_none()
        );
        assert!(store.contact_get(created.id).is_err());
    }

    #[test]
    fn scoped_contacts_and_written_to() {
        let (store, acc) = store_with_account();
        let hidden = add_account(&store, "geheim@example.net");
        store
            .messages_upsert(acc.inbox, &[msg(1, "Hallo", "anna@example.org", 1_000)])
            .unwrap();
        store
            .messages_upsert(hidden.inbox, &[msg(1, "Geheim", "beat@example.com", 2_000)])
            .unwrap();
        // Anna wrote to both accounts.
        store
            .messages_upsert(
                hidden.inbox,
                &[msg(2, "Auch hier", "anna@example.org", 3_000)],
            )
            .unwrap();
        let hand = store
            .contact_create(
                &ContactInput {
                    name: "Carla".into(),
                    email: "carla@example.com".into(),
                    company: None,
                    phone: None,
                },
                Actor::User,
            )
            .unwrap();

        let visible = [acc.id];
        let emails: Vec<String> = store
            .contacts_list_scoped(ContactFilter::All, None, &visible)
            .unwrap()
            .into_iter()
            .map(|c| c.email)
            .collect();
        assert_eq!(emails, vec!["anna@example.org", "carla@example.com"]);
        assert_eq!(
            store.contacts_list(ContactFilter::All, None).unwrap().len(),
            3
        );
        assert!(
            store
                .contacts_list_scoped(ContactFilter::All, Some("beat"), &visible)
                .unwrap()
                .is_empty()
        );

        let beat = store.contact_by_email("beat@example.com").unwrap().unwrap();
        assert!(matches!(
            store.contact_get_scoped(beat.id, &visible),
            Err(crate::Error::NotFound { .. })
        ));
        let anna = store.contact_by_email("anna@example.org").unwrap().unwrap();
        let detail = store.contact_get_scoped(anna.id, &visible).unwrap();
        assert_eq!(detail.account_ids, vec![acc.id]);
        assert_eq!(detail.recent.len(), 1);
        assert!(detail.recent.iter().all(|t| t.account_id == acc.id));
        assert_eq!(store.contact_get(anna.id).unwrap().recent.len(), 2);
        assert!(
            store.contact_get_scoped(hand.id, &visible).is_ok(),
            "no account: visible"
        );

        // Written to: only outgoing mail counts.
        assert!(!store.contact_written_to("anna@example.org").unwrap());
        let mut reply = msg(1, "Re: Hallo", "acc@example.org", 4_000);
        reply.to = vec![Address::new(Some("Anna"), "Anna@Example.org")];
        store.messages_upsert(acc.sent, &[reply]).unwrap();
        assert!(store.contact_written_to("ANNA@example.org").unwrap());
        assert!(!store.contact_written_to("unbekannt@example.org").unwrap());
    }

    #[test]
    fn mirrored_copies_count_once_and_last_removal_clears_scope() {
        let (store, account) = store_with_account();
        let visible = add_account(&store, "visible@example.net");
        let message = msg(1, "Hallo", "anna@example.org", 1_000).with_id("shared-copy@example.org");
        store
            .messages_upsert(account.inbox, std::slice::from_ref(&message))
            .unwrap();
        let mut mirror = message.clone();
        mirror.uid = 2;
        store.messages_upsert(account.archive, &[mirror]).unwrap();

        let anna = store.contact_by_email("anna@example.org").unwrap().unwrap();
        assert_eq!(anna.message_count, 1);
        store
            .contact_update(
                anna.id,
                &ContactPatch {
                    blocked: Some(true),
                    trust_images: Some(true),
                    ..Default::default()
                },
                Actor::User,
            )
            .unwrap();

        store.messages_remove_uids(account.inbox, &[1]).unwrap();
        assert_eq!(
            store
                .contact_by_email("anna@example.org")
                .unwrap()
                .unwrap()
                .message_count,
            1
        );
        store.messages_remove_uids(account.archive, &[2]).unwrap();

        let anna = store.contact_by_email("anna@example.org").unwrap().unwrap();
        assert_eq!(anna.message_count, 0);
        assert_eq!(anna.first_seen, None);
        assert_eq!(anna.last_seen, None);
        assert!(anna.blocked);
        assert!(anna.trust_images);
        assert!(
            store
                .contacts_list_scoped(ContactFilter::All, None, &[visible.id])
                .unwrap()
                .iter()
                .all(|contact| contact.email != "anna@example.org")
        );
        assert!(matches!(
            store.contact_get_scoped(anna.id, &[visible.id]),
            Err(crate::Error::NotFound { .. })
        ));
    }
}
