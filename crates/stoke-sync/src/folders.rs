//! Folder roles from SPECIAL-USE attributes, with well-known English and German names as the
//! fallback, and the folder list in the shape `Store::folders_sync` takes.

use std::collections::{HashMap, HashSet};

use stoke_core::FolderInput;
use stoke_core::types::FolderRole;

use crate::imap::RemoteFolder;
use crate::utf7;

/// Names per role, best first. Compared case-insensitively with the decoded last segment.
const NAMES: &[(FolderRole, &[&str])] = &[
    (
        FolderRole::Drafts,
        &[
            "drafts",
            "draft",
            "entwürfe",
            "entwurf",
            "brouillons",
            "bozze",
        ],
    ),
    (
        FolderRole::Sent,
        &[
            "sent",
            "sent items",
            "sent messages",
            "sent mail",
            "gesendet",
            "gesendete objekte",
            "gesendete elemente",
            "gesendete nachrichten",
            "envoyés",
            "posta inviata",
        ],
    ),
    (
        FolderRole::Trash,
        &[
            "trash",
            "deleted",
            "deleted items",
            "deleted messages",
            "papierkorb",
            "gelöschte objekte",
            "gelöschte elemente",
            "gelöscht",
            "corbeille",
            "cestino",
            "bin",
        ],
    ),
    (
        FolderRole::Spam,
        &[
            "spam",
            "junk",
            "junk e-mail",
            "junk email",
            "junk-e-mail",
            "bulk mail",
            "unerwünscht",
            "werbung",
            "courrier indésirable",
        ],
    ),
    (
        FolderRole::Archive,
        &["archive", "archiv", "archives", "archived", "archivio"],
    ),
];

fn special_use(f: &RemoteFolder) -> Option<(FolderRole, u32)> {
    [
        ("\\drafts", FolderRole::Drafts, 0),
        ("\\sent", FolderRole::Sent, 0),
        ("\\trash", FolderRole::Trash, 0),
        ("\\junk", FolderRole::Spam, 0),
        ("\\archive", FolderRole::Archive, 0),
        // Gmail-style "All Mail" only when nothing is marked \Archive.
        ("\\all", FolderRole::Archive, 1),
    ]
    .into_iter()
    .find(|(attr, _, _)| f.has_attribute(attr))
    .map(|(_, role, prio)| (role, prio))
}

fn is_inbox(path: &str) -> bool {
    path.eq_ignore_ascii_case("INBOX")
}

fn segments(f: &RemoteFolder) -> Vec<&str> {
    match f.delimiter.as_deref() {
        Some(d) if !d.is_empty() => f.path.split(d).collect(),
        _ => vec![f.path.as_str()],
    }
}

/// Decoded display name: the last path segment.
pub(crate) fn display_name(f: &RemoteFolder) -> String {
    let last = segments(f).last().copied().unwrap_or(&f.path);
    utf7::decode(last)
}

/// Top-level folders and direct children of INBOX (servers with an `INBOX.` namespace) may
/// take a role by name; "Projekte/Sent" may not.
fn name_candidate(f: &RemoteFolder) -> bool {
    let segs = segments(f);
    segs.len() == 1 || (segs.len() == 2 && is_inbox(segs[0]))
}

fn name_role(f: &RemoteFolder) -> Option<(FolderRole, u32)> {
    if !name_candidate(f) {
        return None;
    }
    let name = display_name(f).to_lowercase();
    NAMES.iter().find_map(|(role, names)| {
        names
            .iter()
            .position(|n| *n == name)
            .map(|pos| (*role, 10 + pos as u32))
    })
}

fn role_order(role: FolderRole) -> i64 {
    match role {
        FolderRole::Inbox => 0,
        FolderRole::Drafts => 1,
        FolderRole::Sent => 2,
        FolderRole::Archive => 3,
        FolderRole::Spam => 4,
        FolderRole::Trash => 5,
        FolderRole::Custom => 100,
    }
}

/// Assigns roles (each to at most one folder) and builds the input for `folders_sync`.
pub fn plan_folders(remote: &[RemoteFolder]) -> Vec<FolderInput> {
    let listed: Vec<&RemoteFolder> = remote
        .iter()
        .filter(|f| !f.has_attribute("\\nonexistent"))
        .collect();

    let mut best: HashMap<FolderRole, (u32, usize)> = HashMap::new();
    for (i, f) in listed.iter().enumerate() {
        if !f.selectable() {
            continue;
        }
        let candidate = if is_inbox(&f.path) {
            Some((FolderRole::Inbox, 0))
        } else {
            special_use(f).or_else(|| name_role(f))
        };
        if let Some((role, prio)) = candidate {
            let better = best.get(&role).is_none_or(|&(p, _)| prio < p);
            if better {
                best.insert(role, (prio, i));
            }
        }
    }
    let roles: HashMap<usize, FolderRole> = best.into_iter().map(|(r, (_, i))| (i, r)).collect();

    let paths: HashSet<&str> = listed.iter().map(|f| f.path.as_str()).collect();
    let mut custom: Vec<(String, usize)> = listed
        .iter()
        .enumerate()
        .filter(|(i, _)| !roles.contains_key(i))
        .map(|(i, f)| (f.path.to_lowercase(), i))
        .collect();
    custom.sort();
    let custom_rank: HashMap<usize, i64> = custom
        .iter()
        .enumerate()
        .map(|(rank, (_, i))| (*i, rank as i64))
        .collect();

    listed
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let role = roles.get(&i).copied().unwrap_or(FolderRole::Custom);
            let parent_path = if role == FolderRole::Custom {
                f.delimiter
                    .as_deref()
                    .filter(|d| !d.is_empty())
                    .and_then(|d| f.path.rsplit_once(d))
                    .map(|(parent, _)| parent)
                    .filter(|p| paths.contains(p) && !is_inbox(p))
                    .map(str::to_owned)
            } else {
                None
            };
            FolderInput {
                path: f.path.clone(),
                name: if role == FolderRole::Inbox {
                    "INBOX".into()
                } else {
                    display_name(f)
                },
                parent_path,
                delimiter: f.delimiter.clone(),
                role,
                sort_order: role_order(role) + custom_rank.get(&i).copied().unwrap_or(0),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(path: &str, delim: &str, attrs: &[&str]) -> RemoteFolder {
        RemoteFolder {
            path: path.into(),
            delimiter: Some(delim.into()),
            attributes: attrs.iter().map(|a| a.to_lowercase()).collect(),
        }
    }

    fn role_of(plan: &[FolderInput], path: &str) -> FolderRole {
        plan.iter().find(|f| f.path == path).unwrap().role
    }

    #[test]
    fn special_use_wins_over_names() {
        let plan = plan_folders(&[
            folder("INBOX", "/", &[]),
            folder("Sent", "/", &[]),
            folder("Gesendete Objekte", "/", &["\\Sent", "\\HasNoChildren"]),
            folder("Trash", "/", &["\\Trash"]),
            folder("Archive", "/", &[]),
            folder("All Mail", "/", &["\\All"]),
        ]);
        assert_eq!(role_of(&plan, "INBOX"), FolderRole::Inbox);
        assert_eq!(role_of(&plan, "Gesendete Objekte"), FolderRole::Sent);
        assert_eq!(role_of(&plan, "Sent"), FolderRole::Custom);
        assert_eq!(role_of(&plan, "Trash"), FolderRole::Trash);
        assert_eq!(role_of(&plan, "All Mail"), FolderRole::Archive);
        assert_eq!(role_of(&plan, "Archive"), FolderRole::Custom);
    }

    #[test]
    fn german_names_under_inbox_namespace() {
        let plan = plan_folders(&[
            folder("INBOX", ".", &["\\HasChildren"]),
            folder("INBOX.Entw&APw-rfe", ".", &[]),
            folder("INBOX.Gesendet", ".", &[]),
            folder("INBOX.Papierkorb", ".", &[]),
            folder("INBOX.Spam", ".", &[]),
            folder("INBOX.Archiv", ".", &[]),
            folder("INBOX.Projekte", ".", &["\\HasChildren"]),
            folder("INBOX.Projekte.Gesendet", ".", &[]),
            folder("INBOX.Projekte.K&APw-che", ".", &[]),
        ]);
        assert_eq!(role_of(&plan, "INBOX.Entw&APw-rfe"), FolderRole::Drafts);
        assert_eq!(role_of(&plan, "INBOX.Gesendet"), FolderRole::Sent);
        assert_eq!(role_of(&plan, "INBOX.Papierkorb"), FolderRole::Trash);
        assert_eq!(role_of(&plan, "INBOX.Spam"), FolderRole::Spam);
        assert_eq!(role_of(&plan, "INBOX.Archiv"), FolderRole::Archive);
        assert_eq!(
            role_of(&plan, "INBOX.Projekte.Gesendet"),
            FolderRole::Custom
        );
        let drafts = plan.iter().find(|f| f.role == FolderRole::Drafts).unwrap();
        assert_eq!(drafts.name, "Entwürfe");
        assert_eq!(drafts.parent_path, None);
        let kueche = plan
            .iter()
            .find(|f| f.path == "INBOX.Projekte.K&APw-che")
            .unwrap();
        assert_eq!(kueche.name, "Küche");
        assert_eq!(kueche.parent_path.as_deref(), Some("INBOX.Projekte"));
        let projekte = plan.iter().find(|f| f.path == "INBOX.Projekte").unwrap();
        assert_eq!(projekte.parent_path, None, "INBOX prefix is a namespace");
        assert!(projekte.sort_order < kueche.sort_order);
        assert!(drafts.sort_order < projekte.sort_order);
    }

    #[test]
    fn noselect_folders_are_listed_but_take_no_role() {
        let plan = plan_folders(&[
            folder("INBOX", "/", &[]),
            folder("Junk", "/", &["\\Noselect"]),
            folder("Junk E-Mail", "/", &[]),
            folder("Gone", "/", &["\\NonExistent"]),
        ]);
        assert_eq!(plan.len(), 3);
        assert_eq!(role_of(&plan, "Junk"), FolderRole::Custom);
        assert_eq!(role_of(&plan, "Junk E-Mail"), FolderRole::Spam);
    }

    #[test]
    fn name_priority_within_a_role() {
        let plan = plan_folders(&[
            folder("INBOX", "/", &[]),
            folder("Deleted Items", "/", &[]),
            folder("Trash", "/", &[]),
        ]);
        assert_eq!(role_of(&plan, "Trash"), FolderRole::Trash);
        assert_eq!(role_of(&plan, "Deleted Items"), FolderRole::Custom);
    }
}
