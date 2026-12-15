//! `cargo test -p stoke-core --release -- --ignored --nocapture bench_100k`

use std::time::{Duration, Instant};

use crate::Store;
use crate::ingest::{BodyInput, IncomingMessage};
use crate::testutil::{MsgExt, add_account, msg};
use crate::types::*;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn pick<'a>(&mut self, items: &'a [&'a str]) -> &'a str {
        items[self.below(items.len() as u64) as usize]
    }
}

const WORDS: &[&str] = &[
    "Offerte",
    "Rechnung",
    "Termin",
    "Projekt",
    "Sitzung",
    "Bericht",
    "Lieferung",
    "Bestellung",
    "Anfrage",
    "Vertrag",
    "Budget",
    "Planung",
    "Feedback",
    "Entwurf",
    "Abstimmung",
    "Reise",
    "Konzept",
    "Update",
    "Zahlung",
    "Einladung",
    "Protokoll",
    "Workshop",
    "Freigabe",
    "Kunde",
];
const FILLER: &[&str] = &[
    "bitte",
    "danke",
    "morgen",
    "heute",
    "nächste",
    "Woche",
    "kurz",
    "noch",
    "gerne",
    "wegen",
    "zusammen",
    "Unterlagen",
    "anbei",
    "melden",
    "Frage",
    "Antwort",
    "Zeit",
    "Bern",
    "Zürich",
    "Basel",
    "Luzern",
    "neu",
    "alt",
    "wichtig",
];

fn median(mut v: Vec<Duration>) -> Duration {
    v.sort();
    v[v.len() / 2]
}

fn time<T>(runs: usize, mut f: impl FnMut() -> T) -> Duration {
    median(
        (0..runs)
            .map(|_| {
                let t = Instant::now();
                std::hint::black_box(f());
                t.elapsed()
            })
            .collect(),
    )
}

#[test]
#[ignore]
fn bench_100k() {
    const ACCOUNTS: usize = 5;
    const PER_ACCOUNT: u32 = 20_000;
    const BATCH: usize = 1_000;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("bench.db")).unwrap();
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let day = 86_400_000i64;
    let start = 1_700_000_000_000i64;

    let t_ingest = Instant::now();
    let mut sample_thread = 0;
    for a in 0..ACCOUNTS {
        let acc = add_account(&store, &format!("konto{a}@example.org"));
        let folders = [
            (acc.inbox, 60u64),
            (acc.archive, 20),
            (acc.sent, 12),
            (acc.custom, 5),
            (acc.trash, 3),
        ];
        let mut batches: Vec<Vec<(i64, IncomingMessage)>> = Vec::new();
        let mut pending: std::collections::HashMap<Id, Vec<IncomingMessage>> = Default::default();
        for i in 0..PER_ACCOUNT {
            let date = start
                + i64::from(i) * (365 * day / i64::from(PER_ACCOUNT))
                + (rng.below(60_000) as i64);
            let roll = rng.below(100);
            let mut acc_pick = 0;
            let mut folder = acc.inbox;
            for (f, w) in folders {
                acc_pick += w;
                if roll < acc_pick {
                    folder = f;
                    break;
                }
            }
            let topic = format!("{} {} {}", rng.pick(WORDS), rng.pick(WORDS), rng.below(500));
            let from = if folder == acc.sent {
                format!("konto{a}@example.org")
            } else {
                format!(
                    "person{}@firma{}.example.com",
                    rng.below(400),
                    rng.below(60)
                )
            };
            let mut m = msg(i + 1, &topic, &from, date).with_id(&format!("m{a}.{i}@bench"));
            // About 40 % are replies to one of the previous 300 messages.
            if i > 0 && rng.below(100) < 40 {
                let parent = i - 1 - (rng.below(u64::from(i.min(300))) as u32);
                m = m.reply_to_ids(
                    &format!("m{a}.{parent}@bench"),
                    &[&format!("m{a}.{parent}@bench")],
                );
                m.subject = format!("Re: {}", m.subject);
            }
            m.flags.seen = rng.below(100) < 85;
            m.flags.starred = rng.below(100) < 2;
            m.category = Some(match rng.below(10) {
                0..=3 => Category::Person,
                4..=5 => Category::Newsletter,
                6..=7 => Category::Notification,
                8 => Category::Receipt,
                _ => Category::Other,
            });
            m.important = Some(rng.below(100) < 8);
            let body: Vec<&str> = (0..40).map(|_| rng.pick(FILLER)).collect();
            m.body = Some(BodyInput {
                html: None,
                text: Some(format!("Grüezi, {} {}", topic, body.join(" "))),
            });
            m.snippet = None;
            pending.entry(folder).or_default().push(m);
            if pending.values().map(Vec::len).sum::<usize>() >= BATCH {
                batches.push(
                    pending
                        .drain()
                        .flat_map(|(f, v)| v.into_iter().map(move |m| (f, m)))
                        .collect(),
                );
            }
        }
        batches.push(
            pending
                .drain()
                .flat_map(|(f, v)| v.into_iter().map(move |m| (f, m)))
                .collect(),
        );
        for batch in batches {
            let mut by_folder: std::collections::BTreeMap<Id, Vec<IncomingMessage>> =
                Default::default();
            for (f, m) in batch {
                by_folder.entry(f).or_default().push(m);
            }
            for (f, msgs) in by_folder {
                let r = store.messages_upsert(f, &msgs).unwrap();
                if sample_thread == 0 {
                    sample_thread = r.inserted[0].thread_id;
                }
            }
        }
    }
    let ingest = t_ingest.elapsed();

    let inbox = ThreadQuery {
        view: MailboxView::Unified {
            role: UnifiedRole::Inbox,
        },
        filter: ThreadFilter::All,
        limit: 100,
        cursor: None,
    };
    let first = store.threads_list(&inbox).unwrap();
    let mut deep = first.clone();
    for _ in 0..20 {
        deep = store
            .threads_list(&ThreadQuery {
                cursor: deep.next_cursor.clone(),
                ..inbox.clone()
            })
            .unwrap();
    }
    let deep_cursor = deep.next_cursor.clone();
    // Pick a thread with several messages for thread_get.
    let big_thread = first
        .threads
        .iter()
        .max_by_key(|t| t.message_count)
        .map_or(sample_thread, |t| t.id);

    let runs = 50;
    let t_list = time(runs, || store.threads_list(&inbox).unwrap());
    let t_list_deep = time(runs, || {
        store
            .threads_list(&ThreadQuery {
                cursor: deep_cursor.clone(),
                ..inbox.clone()
            })
            .unwrap()
    });
    let t_unread = time(runs, || {
        store
            .threads_list(&ThreadQuery {
                filter: ThreadFilter::Unread,
                ..inbox.clone()
            })
            .unwrap()
    });
    let t_people = time(runs, || {
        store
            .threads_list(&ThreadQuery {
                filter: ThreadFilter::People,
                ..inbox.clone()
            })
            .unwrap()
    });
    let visible: Vec<Id> = store
        .accounts_list()
        .unwrap()
        .iter()
        .skip(1)
        .map(|a| a.id)
        .collect();
    let t_scoped = time(runs, || {
        store.threads_list_scoped(&inbox, &visible).unwrap()
    });
    let t_search_scoped = time(runs, || {
        store.search_scoped("Offerte", 50, &visible).unwrap()
    });
    let t_triage = time(runs, || {
        store.triage_next(crate::TriageState::Pending, 100).unwrap()
    });
    let t_folder = time(runs, || {
        store
            .threads_list(&ThreadQuery {
                view: MailboxView::Folder { folder_id: 1 },
                ..inbox.clone()
            })
            .unwrap()
    });
    let t_get = time(runs, || store.thread_get(big_thread).unwrap());
    let t_search_common = time(runs, || store.search("Offerte", 50).unwrap());
    let t_search_rare = time(runs, || store.search("Rechnung 42", 50).unwrap());
    let t_search_from = time(runs, || store.search("from:person7", 50).unwrap());
    if std::env::var_os("STOKE_BENCH_EXPLAIN").is_some() {
        for sql in [
            "SELECT count(*) FROM thread_folders tf WHERE tf.role = 'inbox' AND (tf.snoozed_until IS NULL OR tf.snoozed_until <= 0) AND tf.category = 'person'",
            "SELECT count(*) FROM thread_folders tf WHERE tf.role = 'inbox' AND (tf.snoozed_until IS NULL OR tf.snoozed_until <= 0) AND tf.category = 'person' AND tf.unread_count > 0",
            "SELECT count(*) FROM thread_folders tf WHERE tf.role = 'inbox' AND (tf.snoozed_until IS NULL OR tf.snoozed_until <= 0)",
        ] {
            let plan: Vec<String> = store
                .read(|c| {
                    let mut s = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                    let rows = s.query_map([], |r| r.get::<_, String>(3))?;
                    Ok(rows.collect::<rusqlite::Result<_>>()?)
                })
                .unwrap();
            let t = time(20, || {
                store
                    .read(|c| Ok(c.query_row(sql, [], |r| r.get::<_, i64>(0))?))
                    .unwrap()
            });
            println!("{t:>10.2?}  {plan:?}\n            {sql}");
        }
    }
    let t_action = time(10, || {
        let ids: Vec<Id> = first.threads.iter().take(5).map(|t| t.id).collect();
        store
            .apply_thread_action(&ids, &ThreadAction::MarkRead, Actor::User)
            .unwrap();
        store
            .apply_thread_action(&ids, &ThreadAction::MarkUnread, Actor::User)
            .unwrap()
    });

    let msgs = ACCOUNTS as u32 * PER_ACCOUNT;
    let threads: i64 = store
        .read(|c| Ok(c.query_row("SELECT count(*) FROM threads", [], |r| r.get(0))?))
        .unwrap();
    let size = std::fs::metadata(dir.path().join("bench.db"))
        .map(|m| m.len())
        .unwrap_or(0)
        + std::fs::metadata(dir.path().join("bench.db-wal"))
            .map(|m| m.len())
            .unwrap_or(0);
    println!(
        "\n--- stoke-core bench: {msgs} messages, {threads} threads, {} accounts ---",
        ACCOUNTS
    );
    println!(
        "ingest (batches of ~{BATCH}, bodies + FTS)  {:>10.2?}  ({:.0} msg/s)",
        ingest,
        f64::from(msgs) / ingest.as_secs_f64()
    );
    println!(
        "db size incl. WAL                          {:>10.1} MB",
        size as f64 / 1e6
    );
    println!(
        "inbox total={} unread={} importantUnread={}",
        first.total, first.unread, first.important_unread
    );
    println!("threads_list unified inbox, 100, page 1    {t_list:>10.2?}");
    println!("threads_list unified inbox, 100, page 22   {t_list_deep:>10.2?}");
    println!("threads_list unified inbox, unread filter  {t_unread:>10.2?}");
    println!("threads_list unified inbox, people filter  {t_people:>10.2?}");
    println!("threads_list single folder, 100            {t_folder:>10.2?}");
    println!("threads_list_scoped inbox, 4 of 5 accounts {t_scoped:>10.2?}");
    println!("search_scoped \"Offerte\", 4 of 5 accounts  {t_search_scoped:>10.2?}");
    println!("triage_next pending, 100                   {t_triage:>10.2?}");
    println!(
        "thread_get ({} msgs)                        {t_get:>10.2?}",
        store.thread_get(big_thread).unwrap().len()
    );
    println!("search \"Offerte\" (common), 50 threads     {t_search_common:>10.2?}");
    println!("search \"Rechnung 42\", 50 threads          {t_search_rare:>10.2?}");
    println!("search \"from:person7\", 50 threads         {t_search_from:>10.2?}");
    println!("markRead+markUnread on 5 threads           {t_action:>10.2?}");
}

/// `cargo test -p stoke-core --release -- --ignored --nocapture bench_sift`
#[test]
#[ignore]
fn bench_sift_queue_1k_inbox_threads_in_100k() {
    const ACCOUNTS: usize = 5;
    const PER_ACCOUNT: u32 = 20_000;
    const INBOX_PER_ACCOUNT: u32 = 200;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path().join("bench.db")).unwrap();
    let mut rng = Rng(0x2545_F491_4F6C_DD1D);
    let day = 86_400_000i64;
    let start = 1_700_000_000_000i64;
    store.set_clock(Some(start + 400 * day));
    for a in 0..ACCOUNTS {
        let acc = add_account(&store, &format!("konto{a}@example.org"));
        let mut by_folder: std::collections::BTreeMap<Id, Vec<IncomingMessage>> =
            Default::default();
        for i in 0..PER_ACCOUNT {
            let date = start + i64::from(i) * (365 * day / i64::from(PER_ACCOUNT));
            let newsletter = rng.below(100) < 40;
            let from = if newsletter {
                format!("news{}@shop{}.example.com", rng.below(20), rng.below(10))
            } else {
                format!(
                    "person{}@firma{}.example.com",
                    rng.below(300),
                    rng.below(40)
                )
            };
            let folder = if i >= PER_ACCOUNT - INBOX_PER_ACCOUNT {
                acc.inbox
            } else {
                match rng.below(100) {
                    0..=59 => acc.archive,
                    60..=74 => acc.trash,
                    75..=84 => acc.custom,
                    85..=89 => acc.spam,
                    _ => acc.sent,
                }
            };
            let from = if folder == acc.sent {
                format!("konto{a}@example.org")
            } else {
                from
            };
            let mut m = msg(i + 1, &format!("Betreff {a} {i}"), &from, date)
                .with_id(&format!("s{a}.{i}@bench"));
            m.flags.seen = rng.below(100) < 70;
            m.category = Some(if newsletter {
                Category::Newsletter
            } else {
                match rng.below(4) {
                    0 => Category::Notification,
                    1 => Category::Other,
                    _ => Category::Person,
                }
            });
            if newsletter {
                m.headers.list_unsubscribe = Some("<mailto:ab@shop.example.com>".into());
            }
            m.snippet = None;
            by_folder.entry(folder).or_default().push(m);
        }
        for (folder, msgs) in by_folder {
            for chunk in msgs.chunks(1_000) {
                store.messages_upsert(folder, chunk).unwrap();
            }
        }
    }
    let facts = store.sift_queue_facts(None).unwrap();
    let t = time(20, || store.sift_queue_facts(None).unwrap());
    println!(
        "\n--- sift_queue_facts: {} inbox threads in {} cards, 100k messages: {t:.2?} ---",
        facts.thread_count,
        facts.cards.len()
    );
}
