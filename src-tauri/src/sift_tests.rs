use stoke_core::{
    Address, AttachmentInput, BodyInput, Category, FolderRole, Id, IncomingMessage, OpKind,
    SiftApplyInput, SiftCard, SiftDecision, SiftQueue, SiftSection, SiftSource, SiftTarget,
    StokeEvent, ThreadAction, UnsubscribeMethod,
};
use stoke_sync::SecretStore;
use stoke_sync::secrets::OPENROUTER_KEY;

use crate::core::now_ms;
use crate::fake_openrouter::{FakeOpenRouter, Req, Resp, chat};
use crate::testutil::{ACCOUNT_EMAIL, TestApp, inbox_message};
use crate::triage::AI_DAILY_CAP;

const KEY: &str = "sk-or-v1-test-0000";
const DAY: i64 = 86_400_000;

fn with_ai(handler: impl Fn(&Req) -> Resp + Send + Sync + 'static) -> (TestApp, FakeOpenRouter) {
    let server = FakeOpenRouter::start(handler);
    let app = TestApp::with_ai(server.config());
    (app, server)
}

fn store_key(app: &TestApp) {
    app.secrets.set(OPENROUTER_KEY, KEY).unwrap();
    app.core.remember_openrouter_key(Some(KEY)).unwrap();
}

fn folder(app: &TestApp, role: FolderRole) -> Id {
    app.core
        .store
        .folders_list()
        .unwrap()
        .into_iter()
        .find(|f| f.role == role)
        .unwrap()
        .id
}

fn mail(uid: u32, subject: &str, from: &str, category: Category, days_old: i64) -> IncomingMessage {
    let mut m = inbox_message(uid, subject, from);
    m.date = now_ms() - days_old * DAY - i64::from(uid) * 1_000;
    m.category = Some(category);
    m.headers.message_id = Some(format!("<m{uid}@sift.example>"));
    m
}

fn with_text(mut m: IncomingMessage, text: &str) -> IncomingMessage {
    m.body = Some(BodyInput {
        html: None,
        text: Some(text.into()),
    });
    m
}

fn put(app: &TestApp, folder: Id, m: IncomingMessage) -> (Id, Id) {
    let r = app.core.store.messages_upsert(folder, &[m]).unwrap();
    (r.inserted[0].id, r.inserted[0].thread_id)
}

fn card<'a>(queue: &'a SiftQueue, key: &str) -> &'a SiftCard {
    queue
        .cards
        .iter()
        .find(|c| c.key == key)
        .unwrap_or_else(|| panic!("no card {key}"))
}

fn apply_input(card: &SiftCard, decision: SiftDecision) -> SiftApplyInput {
    SiftApplyInput {
        targets: card
            .threads
            .iter()
            .map(|t| SiftTarget {
                thread_id: t.thread.id,
                snapshot: t.snapshot.clone(),
            })
            .collect(),
        decision,
        sender_email: Some(card.sender.email.clone()),
        future: false,
    }
}

fn folders_of(app: &TestApp, thread: Id) -> Vec<Id> {
    app.core
        .store
        .thread_get(thread)
        .unwrap()
        .iter()
        .map(|m| m.folder_id)
        .collect()
}

/// A small but varied inbox: bulk senders with history, a signed and an unsigned newsletter,
/// notifications, a receipt, correspondence with a reply and a stranger.
fn realistic(app: &TestApp) {
    let (inbox, trash, sent) = (
        app.inbox,
        folder(app, FolderRole::Trash),
        folder(app, FolderRole::Sent),
    );
    for i in 0..5 {
        let mut m = mail(
            100 + i,
            &format!("Wochenangebot {i}"),
            "news@laden.example",
            Category::Newsletter,
            i64::from(i) + 1,
        );
        m.headers.list_unsubscribe = Some("<mailto:ab@laden.example?subject=Abmelden>".into());
        put(app, inbox, m);
    }
    for i in 0..12 {
        let mut old = mail(
            150 + i,
            &format!("Alter Newsletter {i}"),
            "news@laden.example",
            Category::Newsletter,
            100 + i64::from(i),
        );
        old.flags.seen = i == 0;
        put(app, trash, old);
    }
    let mut signed = mail(
        200,
        "Magazin",
        "magazin@verlag.example",
        Category::Newsletter,
        2,
    );
    signed.headers.list_unsubscribe = Some("<https://verlag.example/u/1>".into());
    signed.headers.list_unsubscribe_post = Some("List-Unsubscribe=One-Click".into());
    signed.headers.authentication_results =
        Some("mx.atelier-nord.example; dkim=pass header.d=verlag.example".into());
    signed.flags.seen = true;
    put(app, inbox, signed);
    for i in 0..3 {
        put(
            app,
            inbox,
            mail(
                300 + i,
                &format!("Anmeldung {i}"),
                "alarm@konto.example",
                Category::Notification,
                20 + i64::from(i),
            ),
        );
    }
    put(
        app,
        inbox,
        mail(400, "Quittung", "shop@kasse.example", Category::Receipt, 3),
    );

    let question = mail(
        500,
        "Offerte Gartenhaus",
        "lina@freunde.example",
        Category::Person,
        2,
    );
    put(app, inbox, question);
    let mut answer = inbox_message(501, "Re: Offerte Gartenhaus", ACCOUNT_EMAIL);
    answer.date = now_ms() - 3 * DAY;
    answer.to = vec![Address::new(Some("Lina"), "lina@freunde.example")];
    answer.headers.message_id = Some("<old-answer@sift.example>".into());
    answer.flags.seen = true;
    put(app, sent, answer);
    put(
        app,
        inbox,
        mail(502, "Kaffee?", "fremd@neu.example", Category::Other, 1),
    );
}

// ---------- Queue ----------

#[test]
fn sift_queue_builds_cards_with_suggestions_and_unsubscribe() {
    let app = TestApp::new();
    realistic(&app);
    let queue = app.core.sift_queue(None).unwrap();
    let keys: Vec<&str> = queue.cards.iter().map(|c| c.key.as_str()).collect();
    let lina_thread = queue
        .cards
        .iter()
        .find(|c| c.sender.email == "lina@freunde.example")
        .unwrap()
        .threads[0]
        .thread
        .id;
    assert_eq!(
        keys,
        vec![
            "sender:newsletter:news@laden.example",
            "sender:newsletter:magazin@verlag.example",
            "sender:notification:alarm@konto.example",
            "sender:receipt:shop@kasse.example",
            "sender:newSender:fremd@neu.example",
            format!("thread:{lina_thread}").as_str(),
        ]
    );
    assert_eq!(queue.thread_count, 12);

    let news = card(&queue, "sender:newsletter:news@laden.example");
    assert_eq!(news.threads.len(), 5);
    assert_eq!(news.history.received, 17);
    assert_eq!(news.history.trashed, 12);
    assert_eq!(
        news.unsubscribe.as_ref().map(|u| u.method),
        Some(UnsubscribeMethod::Mailto)
    );
    assert_eq!(news.suggestion.decision, SiftDecision::Trash);
    assert_eq!(news.suggestion.reason, "Du hast 12 von 12 gelöscht");
    assert_eq!(news.suggestion.source, SiftSource::History);
    assert!(news.suggestion.sure);

    let magazine = card(&queue, "sender:newsletter:magazin@verlag.example");
    let info = magazine.unsubscribe.as_ref().unwrap();
    assert_eq!(
        info.method,
        UnsubscribeMethod::OneClick,
        "signed: one click"
    );
    assert_eq!(info.target, "https://verlag.example/u/1");
    assert_eq!(magazine.suggestion.reason, "Schon gelesen");

    let alarm = card(&queue, "sender:notification:alarm@konto.example");
    assert_eq!(alarm.suggestion.reason, "Älter als zwei Wochen");
    assert!(alarm.unsubscribe.is_none());
    let receipt = card(&queue, "sender:receipt:shop@kasse.example");
    assert_eq!(receipt.suggestion.decision, SiftDecision::Archive);

    let lina = card(&queue, &format!("thread:{lina_thread}"));
    assert_eq!(lina.section, SiftSection::Person);
    assert_eq!(lina.history.sent, 1);
    assert!(lina.threads[0].awaiting_reply);
    assert_eq!(lina.suggestion.decision, SiftDecision::Important);
    let stranger = card(&queue, "sender:newSender:fremd@neu.example");
    assert_eq!(stranger.suggestion.reason, "Neuer Absender");

    let json = serde_json::to_value(&queue).unwrap();
    let first = &json["cards"][0];
    for field in [
        "key",
        "section",
        "sender",
        "contactId",
        "logoDomain",
        "senderImportant",
        "threads",
        "history",
        "unsubscribe",
        "suggestion",
    ] {
        assert!(first.get(field).is_some(), "{field}");
    }
    assert!(first["threads"][0]["snapshot"][0].is_array());
    assert!(first["threads"][0].get("awaitingReply").is_some());
    assert_eq!(json["threadCount"], 12);

    assert_eq!(
        app.core.sift_queue(Some(app.account)).unwrap().thread_count,
        12
    );
    assert!(app.core.sift_queue(Some(9_999)).is_err());
}

// ---------- Assess ----------

#[test]
fn sift_assess_asks_once_and_downgrades_risky_answers() {
    let answer = serde_json::json!({"items": [
        {"message": 1, "decision": "trash", "reason": "Reine Werbung"},
        {"message": 2, "decision": "spam", "reason": "Verdächtig"},
        {"message": 3, "decision": "trash", "reason": "Unwichtig"},
        {"message": 4, "decision": "archive", "reason": "Beleg erledigt"},
        {"message": 5, "decision": "trash", "reason": "Unwichtig"},
        {"message": 6, "decision": "important", "reason": "Frage zum Termin"},
    ]});
    let (app, server) = with_ai(move |_| chat(&answer.to_string()));
    store_key(&app);
    let sent = folder(&app, FolderRole::Sent);

    let (_, promo) = app.deliver(with_text(
        mail(1, "Rabatt", "promo@laden.example", Category::Newsletter, 1),
        "Nur heute 50 Prozent.",
    ));
    let (_, friend) = app.deliver(mail(2, "Hallo", "tom@freunde.example", Category::Person, 1));
    let mut to_tom = inbox_message(3, "Gruss", ACCOUNT_EMAIL);
    to_tom.to = vec![Address::new(None, "tom@freunde.example")];
    put(&app, sent, to_tom);
    let (_, starred) = app.deliver(mail(
        4,
        "Konto",
        "alarm@konto.example",
        Category::Notification,
        1,
    ));
    app.core
        .store
        .apply_thread_action(&[starred], &ThreadAction::Star, stoke_core::Origin::User)
        .unwrap();
    let (_, receipt) = app.deliver(with_text(
        mail(5, "Quittung", "shop@kasse.example", Category::Receipt, 1),
        "Ihre Quittung.",
    ));
    let mut attached = mail(6, "Unterlagen", "info@firma.example", Category::Other, 1);
    attached.attachments = Some(vec![AttachmentInput {
        filename: "plan.pdf".into(),
        mime: "application/pdf".into(),
        size: 10,
        ..Default::default()
    }]);
    let (_, with_attachment) = app.deliver(attached);
    let (_, meeting) = app.deliver(mail(
        7,
        "Termin",
        "eva@freunde.example",
        Category::Person,
        1,
    ));

    let ids = [
        promo,
        friend,
        starred,
        receipt,
        with_attachment,
        meeting,
        9_999,
    ];
    let assessed = app.core.sift_assess(&ids).unwrap();
    assert_eq!(
        server.count("/eu/chat/completions"),
        1,
        "exactly one request"
    );
    assert_eq!(server.count("/global/chat/completions"), 0);
    let got: Vec<(Id, SiftDecision, &str, bool)> = assessed
        .iter()
        .map(|a| {
            assert_eq!(a.suggestion.source, SiftSource::Ai);
            (
                a.thread_id,
                a.suggestion.decision,
                a.suggestion.reason.as_str(),
                a.suggestion.sure,
            )
        })
        .collect();
    assert_eq!(
        got,
        vec![
            (promo, SiftDecision::Trash, "Reine Werbung", false),
            (friend, SiftDecision::Keep, "Lieber selbst prüfen", false),
            (starred, SiftDecision::Keep, "Lieber selbst prüfen", false),
            (receipt, SiftDecision::Archive, "Beleg erledigt", true),
            (
                with_attachment,
                SiftDecision::Keep,
                "Lieber selbst prüfen",
                false
            ),
            (meeting, SiftDecision::Important, "Frage zum Termin", true),
        ],
        "the unknown thread is left out"
    );

    let body: serde_json::Value = serde_json::from_str(&server.requests()[0].body).unwrap();
    assert_eq!(body["provider"]["zdr"], true);
    assert_eq!(body["provider"]["data_collection"], "deny");
    let user = body["messages"][1]["content"].as_str().unwrap();
    assert!(
        user.contains("Nur heute 50 Prozent."),
        "downloaded bodies go out"
    );
    assert!(
        user.contains("<subject>Hallo</subject>"),
        "without a body: sender and subject"
    );
    assert!(!user.contains(ACCOUNT_EMAIL), "nothing about the owner");
    let system = body["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("untrusted"));
    assert!(app.core.settings_get().unwrap().ai.cost_this_month_usd > 0.0);
    assert_eq!(app.core.store.ai_attempts_today().unwrap(), 1);
    let waited = std::time::Instant::now();
    while *app.engine.bodies.lock().unwrap() == 0
        && waited.elapsed() < std::time::Duration::from_secs(2)
    {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(
        *app.engine.bodies.lock().unwrap() > 0,
        "missing bodies are fetched for later"
    );
}

#[test]
fn sift_assess_without_a_key_or_over_the_limits_sends_nothing() {
    let (app, server) = with_ai(|_| chat("{}"));
    let (_, thread) = app.deliver(mail(1, "Hallo", "tom@freunde.example", Category::Person, 1));
    let err = app.core.sift_assess(&[thread]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Für KI-Vorschläge fehlt der OpenRouter-Schlüssel."
    );
    store_key(&app);
    let too_many: Vec<Id> = (1..=13).collect();
    assert_eq!(
        app.core.sift_assess(&too_many).unwrap_err().to_string(),
        "Höchstens 12 Konversationen auf einmal."
    );
    assert!(app.core.sift_assess(&[]).unwrap().is_empty());
    assert!(app.core.sift_assess(&[9_999]).unwrap().is_empty());

    app.core
        .store
        .ai_attempts_reserve(AI_DAILY_CAP, AI_DAILY_CAP)
        .unwrap();
    assert_eq!(
        app.core.sift_assess(&[thread]).unwrap_err().to_string(),
        "Das KI-Tageslimit ist erreicht."
    );
    assert!(server.requests().is_empty());
}

#[test]
fn sift_assess_rejects_a_malformed_answer() {
    let (app, server) =
        with_ai(|_| chat(r#"{"items": [{"message": 1, "decision": "delete", "reason": "Weg"}]}"#));
    store_key(&app);
    let (_, thread) = app.deliver(mail(1, "Hallo", "tom@freunde.example", Category::Person, 1));
    let err = app.core.sift_assess(&[thread]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Die Antwort des Modells war nicht verwertbar."
    );
    assert_eq!(server.requests().len(), 1);
}

// ---------- Apply ----------

#[test]
fn sift_apply_unsubscribes_by_mailto_then_trashes_and_undoes() {
    let app = TestApp::new();
    realistic(&app);
    let queue = app.core.sift_queue(None).unwrap();
    let news = card(&queue, "sender:newsletter:news@laden.example");
    app.take_events();

    let result = app
        .core
        .sift_apply(&apply_input(news, SiftDecision::Unsubscribe))
        .unwrap();
    let unsubscribe = result.unsubscribe.unwrap();
    assert!(!unsubscribe.ok);
    assert!(unsubscribe.message.contains("Entwürfen"));
    let drafts = app.core.store.drafts_list(None).unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].to[0].email, "ab@laden.example");
    assert_eq!(drafts[0].subject, "Abmelden");
    assert!(
        app.core
            .store
            .ops_list(None, None, 100)
            .unwrap()
            .iter()
            .all(|op| op.kind() != OpKind::Send),
        "an unsubscribe never sends"
    );
    let trash = folder(&app, FolderRole::Trash);
    for t in &news.threads {
        assert_eq!(folders_of(&app, t.thread.id), vec![trash]);
    }
    assert!(result.skipped.is_empty());
    assert!(app.take_events().iter().any(
        |e| matches!(e, StokeEvent::MailChanged { account_ids } if account_ids == &vec![app.account])
    ));
    assert!(app.engine.kicked_account(app.account));

    app.core.activity_undo(result.undo_id.unwrap()).unwrap();
    for t in &news.threads {
        assert_eq!(folders_of(&app, t.thread.id), vec![app.inbox]);
    }
    assert_eq!(
        app.core.store.drafts_list(None).unwrap().len(),
        1,
        "undo leaves the unsubscribe itself"
    );
}

#[test]
fn sift_apply_needs_an_unsubscribe_and_skips_changed_threads() {
    let app = TestApp::new();
    realistic(&app);
    let queue = app.core.sift_queue(None).unwrap();
    let alarm = card(&queue, "sender:notification:alarm@konto.example");
    let err = app
        .core
        .sift_apply(&apply_input(alarm, SiftDecision::Unsubscribe))
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "Dieser Absender bietet keine Abmeldung an."
    );
    for t in &alarm.threads {
        assert_eq!(
            folders_of(&app, t.thread.id),
            vec![app.inbox],
            "nothing changed"
        );
    }

    let changed = alarm.threads[0].thread.id;
    app.core
        .threads_action(&[changed], &ThreadAction::Star)
        .unwrap();
    let mut archive = apply_input(alarm, SiftDecision::Archive);
    archive.future = true;
    let result = app.core.sift_apply(&archive).unwrap();
    assert_eq!(result.skipped, vec![changed]);
    assert_eq!(folders_of(&app, changed), vec![app.inbox]);
    for t in &alarm.threads[1..] {
        assert_eq!(folders_of(&app, t.thread.id), vec![app.archive]);
    }
    let rule_id = result.rule_id.unwrap();
    let rule = app
        .core
        .rules_list()
        .unwrap()
        .into_iter()
        .find(|r| r.id == rule_id)
        .unwrap();
    assert!(rule.name.starts_with("Sichten: "));
    assert!(app.core.activity_list(10).unwrap().is_empty(), "hidden");

    app.core.activity_undo(result.undo_id.unwrap()).unwrap();
    assert!(app.core.rules_list().unwrap().is_empty());
    for t in &alarm.threads {
        assert_eq!(folders_of(&app, t.thread.id), vec![app.inbox]);
    }
}

#[test]
fn sift_apply_keep_takes_threads_out_of_the_queue() {
    let app = TestApp::new();
    realistic(&app);
    let queue = app.core.sift_queue(None).unwrap();
    let stranger = card(&queue, "sender:newSender:fremd@neu.example");
    let result = app
        .core
        .sift_apply(&apply_input(stranger, SiftDecision::Keep))
        .unwrap();
    assert!(result.undo_id.is_some());
    let after = app.core.sift_queue(None).unwrap();
    assert_eq!(after.thread_count, queue.thread_count - 1);
    assert!(after.cards.iter().all(|c| c.key != stranger.key));
    app.core.activity_undo(result.undo_id.unwrap()).unwrap();
    assert_eq!(
        app.core.sift_queue(None).unwrap().thread_count,
        queue.thread_count
    );
}
