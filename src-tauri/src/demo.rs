//! Demo mode (`STOKE_DEMO=1`): fictional German sample data written through the normal store
//! functions, and an engine that behaves like a server accepting everything. It exercises the
//! command layer before real sync exists. All people and addresses are made up; company
//! senders use their public role addresses only so their logos show.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use stoke_core::{
    AccountInput, AccountState, Address, AttachmentInput, BodyInput, Category, ComposeMode,
    ContactInput, ContactPatch, DraftInput, FolderInput, FolderRole, Id, IncomingMessage,
    McpAccess, McpSettingsPatch, MessageFlags, MessageHeaders, OpPayload, OpResult, Origin,
    RuleAction, RuleCondition, RuleField, RuleHit, RuleInput, RuleMatch, RuleOp, Security,
    ServerConfig, SettingsPatch, StokeEvent, Store, ThreadAction,
};

use crate::core::now_ms;
use crate::engine::{EngineError, EngineFuture, MailEngine};
use crate::events::EventSink;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
const DAY: i64 = 24 * HOUR;
const ME: &str = "Mara Keller";

fn fail(e: impl std::fmt::Display) -> EngineError {
    EngineError::from_display(e)
}

// ---------- Images and files ----------

/// A PNG drawn by `pixel`, stored without compression. Enough for demo images and tests.
pub fn png(width: u32, height: u32, pixel: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(((width * 3 + 1) * height) as usize);
    for y in 0..height {
        raw.push(0);
        for x in 0..width {
            raw.extend_from_slice(&pixel(x, y));
        }
    }
    let mut zlib = vec![0x78, 0x01];
    let blocks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, block) in blocks.iter().enumerate() {
        zlib.push(u8::from(i + 1 == blocks.len()));
        let len = block.len() as u16;
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(block);
    }
    if blocks.is_empty() {
        zlib.extend_from_slice(&[1, 0, 0, 0xff, 0xff]);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in &raw {
        a = (a + u32::from(byte)) % 65_521;
        b = (b + a) % 65_521;
    }
    zlib.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];
    for (kind, data) in [(b"IHDR", ihdr), (b"IDAT", zlib), (b"IEND", Vec::new())] {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let start = out.len();
        out.extend_from_slice(kind);
        out.extend_from_slice(&data);
        let crc = crc32(&out[start..]);
        out.extend_from_slice(&crc.to_be_bytes());
    }
    out
}

pub fn solid_png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    png(width, height, |_, _| rgb)
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xedb8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

/// A one-page PDF with a line of text.
fn pdf(text: &str) -> Vec<u8> {
    let content = format!("BT /F1 22 Tf 72 760 Td ({text}) Tj ET");
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R \
         /Resources << /Font << /F1 5 0 R >> >> >>"
            .to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
    ];
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (i, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{body}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str(&format!(
        "xref\n0 {}\n0000000000 65535 f \n",
        objects.len() + 1
    ));
    for o in offsets {
        out.push_str(&format!("{o:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

// ---------- Seed ----------

struct Acc {
    id: Id,
    email: String,
    inbox: Id,
    archive: Id,
    sent: Id,
    spam: Id,
    custom: Vec<(String, Id)>,
}

impl Acc {
    fn folder(&self, name: &str) -> Option<Id> {
        self.custom
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, id)| *id)
    }
}

struct Mail(IncomingMessage);

impl Mail {
    fn new(from: (&str, &str), to: &Acc, subject: &str, at: i64) -> Mail {
        Mail(IncomingMessage {
            date: at,
            internal_date: Some(at),
            subject: subject.into(),
            from: Address::new(Some(from.0), from.1),
            to: vec![Address::new(Some(ME), &to.email)],
            ..Default::default()
        })
    }

    fn sent(from: &Acc, to: (&str, &str), subject: &str, at: i64) -> Mail {
        let mut m = Mail::new((ME, &from.email), from, subject, at);
        m.0.to = vec![Address::new(Some(to.0), to.1)];
        m.0.flags.seen = true;
        m
    }

    fn id(mut self, id: &str) -> Self {
        self.0.headers.message_id = Some(format!("<{id}>"));
        self
    }

    fn replying(mut self, parent: &str, refs: &[&str]) -> Self {
        self.0.headers.in_reply_to = Some(format!("<{parent}>"));
        self.0.headers.references = Some(
            refs.iter()
                .map(|r| format!("<{r}>"))
                .collect::<Vec<_>>()
                .join(" "),
        );
        self
    }

    fn html(mut self, html: &str) -> Self {
        self.0.body = Some(BodyInput {
            html: Some(html.into()),
            text: None,
        });
        self
    }

    fn text(mut self, text: &str) -> Self {
        self.0.body = Some(BodyInput {
            html: None,
            text: Some(text.into()),
        });
        self
    }

    fn pending(mut self, snippet: &str) -> Self {
        self.0.body = None;
        self.0.snippet = Some(snippet.into());
        self
    }

    fn seen(mut self) -> Self {
        self.0.flags.seen = true;
        self
    }

    fn starred(mut self) -> Self {
        self.0.flags.starred = true;
        self
    }

    fn verified(mut self, domain: &str) -> Self {
        self.0.headers.authentication_results = Some(format!(
            "mx.stoke-demo.example; dkim=pass header.d={domain}; spf=pass smtp.mailfrom={domain}"
        ));
        self
    }

    fn list(mut self, unsubscribe: &str, one_click: bool, list_id: &str) -> Self {
        self.0.headers = MessageHeaders {
            list_unsubscribe: Some(unsubscribe.into()),
            list_unsubscribe_post: one_click.then(|| "List-Unsubscribe=One-Click".into()),
            list_id: Some(list_id.into()),
            ..self.0.headers
        };
        self
    }

    fn attach(mut self, a: AttachmentInput) -> Self {
        self.0.attachments.get_or_insert_with(Vec::new).push(a);
        self
    }
}

struct Seed<'a> {
    store: &'a Store,
    attachments: &'a Path,
    now: i64,
    uid: u32,
}

impl Seed<'_> {
    fn account(
        &self,
        name: &str,
        email: &str,
        custom: &[&str],
        access: McpAccess,
    ) -> stoke_core::Result<Acc> {
        let domain = email.split('@').nth(1).unwrap_or("example.com");
        let server = |host: &str, port: u16| ServerConfig {
            host: format!("{host}.{domain}"),
            port,
            security: Security::Tls,
            username: email.into(),
        };
        let account = self.store.account_add(&AccountInput {
            name: name.into(),
            email: email.into(),
            display_name: ME.into(),
            imap: server("imap", 993),
            smtp: server("smtp", 465),
        })?;
        let folder = |path: &str, role: FolderRole, order: i64| FolderInput {
            path: path.into(),
            name: path.into(),
            parent_path: None,
            delimiter: Some("/".into()),
            role,
            sort_order: order,
        };
        let mut inputs = vec![
            folder("INBOX", FolderRole::Inbox, 0),
            folder("Entwürfe", FolderRole::Drafts, 1),
            folder("Gesendet", FolderRole::Sent, 2),
            folder("Archiv", FolderRole::Archive, 3),
            folder("Spam", FolderRole::Spam, 4),
            folder("Papierkorb", FolderRole::Trash, 5),
        ];
        for (i, c) in custom.iter().enumerate() {
            inputs.push(folder(c, FolderRole::Custom, 10 + i as i64));
        }
        let folders = self.store.folders_sync(account.id, &inputs)?;
        let by_role = |role: FolderRole| {
            folders
                .iter()
                .find(|f| f.role == role)
                .map(|f| f.id)
                .unwrap_or_default()
        };
        self.store.account_set_mcp_access(account.id, access)?;
        self.store
            .account_set_state(account.id, &AccountState::Ok)?;
        self.store
            .account_set_last_sync(account.id, self.now - 2 * MINUTE)?;
        Ok(Acc {
            id: account.id,
            email: email.into(),
            inbox: by_role(FolderRole::Inbox),
            archive: by_role(FolderRole::Archive),
            sent: by_role(FolderRole::Sent),
            spam: by_role(FolderRole::Spam),
            custom: folders
                .iter()
                .filter(|f| f.role == FolderRole::Custom)
                .map(|f| (f.name.clone(), f.id))
                .collect(),
        })
    }

    /// Stores one message and returns (message id, thread id).
    fn put(&mut self, folder: Id, mail: Mail) -> stoke_core::Result<(Id, Id)> {
        self.uid += 1;
        let mut msg = mail.0;
        msg.uid = self.uid;
        let report = self.store.messages_upsert(folder, &[msg])?;
        let m = report.inserted.first().ok_or_else(|| {
            stoke_core::Error::Invalid("Demo-Nachricht wurde nicht gespeichert.".into())
        })?;
        Ok((m.id, m.thread_id))
    }

    /// Writes the file of an attachment into the cache, as the engine would after a download.
    fn cache_file(&self, message_id: Id, filename: &str, bytes: &[u8]) -> stoke_core::Result<()> {
        let record = self.store.message_get(message_id)?;
        let Some(att) = record
            .attachments
            .iter()
            .find(|a| a.attachment.filename == filename)
        else {
            return Ok(());
        };
        let path = self
            .attachments
            .join(format!("{}-{}", att.attachment.id, filename));
        if std::fs::write(&path, bytes).is_ok() {
            self.store
                .attachment_set_local_path(att.attachment.id, Some(&path.to_string_lossy()))?;
        }
        Ok(())
    }

    fn ago(&self, ms: i64) -> i64 {
        self.now - ms
    }
}

const OFFER_HTML: &str = r#"<p>Hallo Mara</p>
<p>Anbei die überarbeitete Offerte für den Umbau der Werkstatt. Die Position Eichenparkett habe ich nach unserem Termin angepasst, die Skizze zeigt die neue Aufteilung.</p>
<table style="border-collapse:collapse;width:100%;max-width:480px">
<tr><td style="padding:6px 0">Rückbau und Entsorgung</td><td style="text-align:right">CHF 3'400.00</td></tr>
<tr><td style="padding:6px 0">Eichenparkett, geölt</td><td style="text-align:right">CHF 9'850.00</td></tr>
<tr><td style="padding:6px 0">Einbauschrank</td><td style="text-align:right">CHF 5'400.00</td></tr>
<tr><td style="padding:6px 0;font-weight:600">Total</td><td style="text-align:right;font-weight:600">CHF 18'650.00</td></tr>
</table>
<p><img src="cid:skizze@brunner-holzbau.example" width="320" height="160" alt="Skizze Werkstatt"></p>
<p>Wir könnten im Februar starten. Gib mir bis Ende Monat Bescheid.</p>
<p>Gruss<br>Jonas</p>"#;

const NEWSLETTER_HTML: &str = r##"<div style="max-width:600px;margin:0 auto;font-family:Helvetica,Arial,sans-serif;color:#1d1d1b;background:#ffffff">
<div style="display:none;max-height:0;overflow:hidden">Tageskarten ab CHF 39, nur bis Sonntag.</div>
<img src="https://picsum.photos/seed/stoke-alpina/600/240" width="600" height="240" alt="Verschneite Berge">
<h1 style="font-size:28px;margin:24px 0 8px">Winterangebote</h1>
<p style="font-size:16px;line-height:24px">Die Pisten sind präpariert, die Sessellifte laufen. Wer bis Sonntag bucht, fährt mit der Tageskarte ab CHF 39.</p>
<p><a href="https://www.bergbahnen-alpina.example/angebote?utm_source=newsletter&amp;utm_medium=email&amp;utm_campaign=winter" style="display:inline-block;padding:12px 20px;background:#1d1d1b;color:#ffffff;border-radius:24px;text-decoration:none">Zu den Angeboten</a></p>
<img src="https://picsum.photos/seed/stoke-piste/600/300" width="600" height="300" alt="Piste am Morgen">
<p style="font-size:13px;color:#6b6b66">Sie erhalten diesen Newsletter, weil Sie sich angemeldet haben. <a href="https://news.bergbahnen-alpina.example/abmelden?u=4711">Abmelden</a></p>
<img src="https://awstrack.me/I0/0107018f/open.gif" width="1" height="1" alt="">
</div>"##;

const RECEIPT_HTML: &str = r#"<div style="max-width:560px;font-family:Helvetica,Arial,sans-serif">
<p><img src="https://picsum.photos/seed/stoke-paket/560/200" width="560" height="200" alt="Paket"></p>
<h2>Deine Bestellung ist unterwegs</h2>
<p>Bestellung 31415926 wurde heute verschickt und kommt voraussichtlich morgen an.</p>
<table style="width:100%"><tr><td>Stirnlampe, 400 Lumen</td><td style="text-align:right">CHF 49.90</td></tr>
<tr><td>Thermosflasche 0.75 l</td><td style="text-align:right">CHF 32.50</td></tr></table>
</div>"#;

/// Fills an empty store. Returns `false` (and changes nothing) when accounts already exist.
pub fn seed(store: &Store, attachments: &Path) -> stoke_core::Result<bool> {
    if !store.accounts_list()?.is_empty() {
        return Ok(false);
    }
    let mut s = Seed {
        store,
        attachments,
        now: now_ms(),
        uid: 0,
    };

    let atelier = s.account(
        "Atelier Nord",
        "mara@atelier-nord.example",
        &["Aufträge", "Rechnungen"],
        McpAccess::Triage,
    )?;
    let wanderlog = s.account(
        "Wanderlog",
        "team@wanderlog.example",
        &["Investoren"],
        McpAccess::Triage,
    )?;
    let privat = s.account(
        "Privat",
        "mara@kellerpost.example",
        &["Reisen"],
        McpAccess::Triage,
    )?;
    let tramhaus = s.account(
        "Tramhaus",
        "hallo@tramhaus.example",
        &["Programm"],
        McpAccess::Read,
    )?;
    let ruderclub = s.account(
        "Ruderclub",
        "vorstand@ruderclub-see.example",
        &[],
        McpAccess::Read,
    )?;

    let jonas = ("Jonas Brunner", "jonas@brunner-holzbau.example");
    let selina = ("Selina Marti", "selina@studio-marti.example");
    let timo = ("Timo Frei", "timo@wanderlog.example");
    let tanja = ("Tanja Weber", "tanja@weber-ventures.example");
    let reto = ("Reto Vogel", "reto@vogelnest.example");
    let lea = ("Lea Zbinden", "lea.zbinden@tramhaus.example");
    let nora = ("Nora Aebi", "nora.aebi@ruderclub-see.example");
    let marco = ("Marco Wyss", "kasse@ruderclub-see.example");

    // Atelier Nord: a three-message thread with an inline image and a PDF.
    let at = s.ago(2 * DAY + 3 * HOUR);
    s.put(atelier.inbox, Mail::new(jonas, &atelier, "Offerte Umbau Werkstatt", at)
        .id("offerte-1@brunner-holzbau.example")
        .text("Hallo Mara\n\nWie besprochen schicke ich dir bis Ende Woche die Offerte für den Umbau. Passt dir ein Termin vor Ort am Donnerstag?\n\nGruss\nJonas")
        .seen())?;
    let at = s.ago(DAY + 5 * HOUR);
    s.put(
        atelier.sent,
        Mail::sent(&atelier, jonas, "Re: Offerte Umbau Werkstatt", at)
            .id("antwort-1@atelier-nord.example")
            .replying(
                "offerte-1@brunner-holzbau.example",
                &["offerte-1@brunner-holzbau.example"],
            )
            .text("Hoi Jonas\n\nDonnerstag passt, 14 Uhr in der Werkstatt.\n\nLiebe Grüsse\nMara"),
    )?;
    let at = s.ago(47 * MINUTE);
    let (offer, _) = s.put(
        atelier.inbox,
        Mail::new(jonas, &atelier, "Re: Offerte Umbau Werkstatt", at)
            .id("offerte-2@brunner-holzbau.example")
            .replying(
                "antwort-1@atelier-nord.example",
                &[
                    "offerte-1@brunner-holzbau.example",
                    "antwort-1@atelier-nord.example",
                ],
            )
            .html(OFFER_HTML)
            .verified("brunner-holzbau.example")
            .attach(AttachmentInput {
                part_id: Some("2".into()),
                filename: "Offerte-2026-114.pdf".into(),
                mime: "application/pdf".into(),
                size: 2_048,
                inline: false,
                content_id: None,
            })
            .attach(AttachmentInput {
                part_id: Some("3".into()),
                filename: "skizze.png".into(),
                mime: "image/png".into(),
                size: 4_096,
                inline: true,
                content_id: Some("<skizze@brunner-holzbau.example>".into()),
            }),
    )?;
    s.cache_file(
        offer,
        "Offerte-2026-114.pdf",
        &pdf("Offerte 2026-114, Brunner Holzbau"),
    )?;
    let sketch = png(320, 160, |x, y| {
        let line =
            x < 3 || y < 3 || x > 316 || y > 156 || (x == 190 && y > 40) || (y == 90 && x < 190);
        if line { [70, 60, 50] } else { [246, 242, 233] }
    });
    s.cache_file(offer, "skizze.png", &sketch)?;
    store.message_set_summary(offer, Some("Jonas schickt die überarbeitete Offerte über CHF 18'650 und könnte im Februar starten."))?;

    let (_, figma_thread) = s.put(atelier.inbox, Mail::new(("Figma", "notifications@figma.example"), &atelier, "Selina Marti hat dich in «Website Relaunch» erwähnt", s.ago(3 * HOUR))
        .html("<p><strong>Selina Marti</strong> hat dich in einem Kommentar erwähnt:</p><blockquote>Kannst du die Farben im Header noch einmal prüfen?</blockquote>")
        .verified("figma.example"))?;
    let (stripe, _) = s.put(atelier.inbox, Mail::new(("Stripe", "notifications@stripe.example"), &atelier, "Auszahlung über CHF 4'280.00 ist unterwegs", s.ago(DAY + 2 * HOUR))
        .html("<p>Eine Auszahlung über <strong>CHF 4'280.00</strong> ist unterwegs auf dein Konto bei der Bank. Sie sollte in zwei Arbeitstagen ankommen.</p>")
        .verified("stripe.example")
        .seen())?;
    s.put(atelier.inbox, Mail::new(selina, &atelier, "Moodboard für Tramhaus", s.ago(5 * HOUR))
        .html("<p>Hoi Mara</p><p>Ich habe das Moodboard für das Tramhaus-Plakat ergänzt: mehr Holz, weniger Grau. Sag mir, was du davon hältst.</p><p>Selina</p>"))?;

    // Wanderlog
    let (_, github_thread) = s.put(wanderlog.inbox, Mail::new(("GitHub", "notifications@github.example"), &wanderlog, "[wanderlog/app] Offline-Karten für Touren (PR #482)", s.ago(25 * MINUTE))
        .text("timo-frei requested your review on this pull request.\n\nOffline-Karten werden jetzt pro Tour vorgeladen.\n\n3 files changed")
        .verified("github.example"))?;
    s.put(wanderlog.inbox, Mail::new(timo, &wanderlog, "Investoren-Update Dezember", s.ago(DAY + 4 * HOUR))
        .html("<p>Hallo zusammen</p><p>Kurz zum Dezember:</p><ul><li>12'400 aktive Wandernde (+18 %)</li><li>Offline-Karten gehen nächste Woche live</li><li>Runway bis Oktober 2027</li></ul><p>Timo</p>")
        .starred()
        .seen())?;
    let (_, tanja_thread) = s.put(wanderlog.inbox, Mail::new(tanja, &wanderlog, "Termin nächste Woche?", s.ago(6 * HOUR))
        .text("Hallo Mara\n\nHast du nächste Woche Zeit für einen Kaffee? Ich würde gerne über die Seed-Runde sprechen.\n\nBeste Grüsse\nTanja"))?;

    // Privat
    s.put(privat.inbox, Mail::new(("Bergbahnen Alpina", "news@bergbahnen-alpina.example"), &privat, "Winterangebote: Tageskarte ab CHF 39", s.ago(2 * HOUR))
        .html(NEWSLETTER_HTML)
        .verified("bergbahnen-alpina.example")
        .list(
            "<mailto:abmelden@bergbahnen-alpina.example?subject=Abmelden>, <https://news.bergbahnen-alpina.example/abmelden?u=4711>",
            true,
            "<winter.bergbahnen-alpina.example>",
        ))?;
    s.put(
        privat.inbox,
        Mail::new(
            ("Galaxus", "info@galaxus.example"),
            &privat,
            "Deine Bestellung 31415926 ist unterwegs",
            s.ago(4 * HOUR),
        )
        .html(RECEIPT_HTML)
        .verified("galaxus.example")
        .seen(),
    )?;
    s.put(privat.inbox, Mail::new(reto, &privat, "Velotour am Sonntag", s.ago(DAY))
        .text("Hoi Mara\n\nSonntag 9 Uhr beim Bahnhof? Wir fahren dem See entlang bis Brunnen und nehmen das Schiff zurück.\n\nReto"))?;
    s.put(privat.spam, Mail::new(("Gewinn-Aktion", "promo@gewinn-aktion.example"), &privat, "Sie haben gewonnen!!!", s.ago(2 * DAY))
        .html("<p>Herzlichen Glückwunsch! Klicken Sie <a href=\"https://gewinn-aktion.example/claim?id=1\">hier</a>, um Ihren Preis abzuholen.</p>"))?;

    // Tramhaus
    s.put(tramhaus.inbox, Mail::new(lea, &tramhaus, "Programm Januar: letzte Korrekturen", s.ago(90 * MINUTE))
        .html("<p>Hallo Mara</p><p>Im Programm Januar fehlt noch die Lesung vom 17. Kannst du die Seite bis morgen ergänzen? Der Druck ist am Freitag.</p><p>Danke und Gruss<br>Lea</p>"))?;
    s.put(tramhaus.inbox, Mail::new(("Infomaniak", "billing@infomaniak.example"), &tramhaus, "Ihre Rechnung 2026-12", s.ago(2 * DAY + HOUR))
        .html("<p>Guten Tag</p><p>Ihre Rechnung für Dezember über <strong>CHF 19.80</strong> ist bereit. Der Betrag wird am 20. Dezember belastet.</p>")
        .verified("infomaniak.example")
        .seen())?;

    // Ruderclub: one body is not downloaded yet.
    s.put(ruderclub.inbox, Mail::new(nora, &ruderclub, "Generalversammlung 2027", s.ago(30 * MINUTE))
        .html("<p>Liebe Mara</p><p>Für die Generalversammlung am 24. Januar brauchen wir noch den Jahresbericht des Vorstands. Schaffst du das bis zum 10.?</p><p>Herzlich<br>Nora</p>"))?;
    s.put(
        ruderclub.inbox,
        Mail::new(
            marco,
            &ruderclub,
            "Mitgliederbeiträge 2027",
            s.ago(DAY + 6 * HOUR),
        )
        .pending("Die Rechnungen für die Mitgliederbeiträge 2027 sind bereit zum Versand …"),
    )?;

    // Mail the owner sent earlier: the triage worker knows these people as correspondents.
    s.put(
        wanderlog.sent,
        Mail::sent(&wanderlog, timo, "Board-Meeting im Januar", s.ago(9 * DAY))
            .text("Hoi Timo\n\nPasst dir der 14. Januar für das Board-Meeting?\n\nMara"),
    )?;
    s.put(
        tramhaus.sent,
        Mail::sent(&tramhaus, lea, "Programm Dezember", s.ago(20 * DAY)).text(
            "Hallo Lea\n\nDas Programm Dezember ist im Druck. Danke fürs Gegenlesen!\n\nMara",
        ),
    )?;
    s.put(
        ruderclub.sent,
        Mail::sent(&ruderclub, nora, "Jahresbericht", s.ago(12 * DAY))
            .text("Liebe Nora\n\nDen Jahresbericht schicke ich dir Anfang Januar.\n\nMara"),
    )?;

    // Contacts
    let patch = |email: &str, p: ContactPatch| -> stoke_core::Result<()> {
        if let Some(c) = store.contact_by_email(email)? {
            store.contact_update(c.id, &p, Origin::User)?;
        }
        Ok(())
    };
    patch(
        jonas.1,
        ContactPatch {
            company: Some(Some("Brunner Holzbau".into())),
            phone: Some(Some("+41 00 000 00 01".into())),
            important: Some(true),
            ..Default::default()
        },
    )?;
    patch(
        nora.1,
        ContactPatch {
            important: Some(true),
            ..Default::default()
        },
    )?;
    patch(
        "info@galaxus.example",
        ContactPatch {
            trust_images: Some(true),
            ..Default::default()
        },
    )?;
    patch(
        "promo@gewinn-aktion.example",
        ContactPatch {
            blocked: Some(true),
            spam: Some(true),
            ..Default::default()
        },
    )?;
    store.contact_create(
        &ContactInput {
            name: "Anna Schmid".into(),
            email: "anna@schmid-treuhand.example".into(),
            company: Some("Schmid Treuhand".into()),
            phone: Some("+41 00 000 00 02".into()),
        },
        Origin::User,
    )?;

    // Drafts: one written by Claude over MCP, one by the user.
    let reply = store.draft_create(ComposeMode::Reply, None, Some(offer), Origin::Mcp)?;
    store.draft_save(
        &DraftInput {
            id: reply.id,
            account_id: reply.account_id,
            to: reply.to.clone(),
            cc: reply.cc.clone(),
            bcc: Vec::new(),
            subject: reply.subject.clone(),
            body_html: format!(
                "<p>Hallo Jonas</p><p>Danke für die Offerte. Wir starten gerne im Februar. Kannst du die Position Eichenparkett noch einmal prüfen?</p><p>Liebe Grüsse<br>Mara</p>{}",
                reply.body_html
            ),
        },
        Origin::Mcp,
    )?;
    let note = store.draft_create(ComposeMode::New, Some(privat.id), None, Origin::User)?;
    store.draft_save(
        &DraftInput {
            id: note.id,
            account_id: note.account_id,
            to: vec![Address::new(Some(reto.0), reto.1)],
            cc: Vec::new(),
            bcc: Vec::new(),
            subject: "Packliste Velotour".into(),
            body_html:
                "<p>Hoi Reto</p><p>Ich bringe Flickzeug und Kaffee mit. Nimmst du die Pumpe?</p>"
                    .into(),
        },
        Origin::User,
    )?;

    // Rules, and what MCP and a rule did.
    let rechnungen = atelier.folder("Rechnungen").unwrap_or(atelier.archive);
    let rule = store.rule_save(
        &RuleInput {
            id: None,
            name: "Stripe-Belege ablegen".into(),
            enabled: true,
            account_id: Some(atelier.id),
            match_mode: RuleMatch::All,
            conditions: vec![RuleCondition {
                field: RuleField::From,
                op: RuleOp::EndsWith,
                value: "@stripe.example".into(),
            }],
            actions: vec![RuleAction::Move {
                folder_id: rechnungen,
            }],
        },
        Origin::Mcp,
    )?;
    store.apply_rule(
        stripe,
        &RuleHit {
            rule_id: rule.id,
            rule_name: rule.name.clone(),
            actions: rule.actions.clone(),
        },
    )?;
    store.rule_save(
        &RuleInput {
            id: None,
            name: "GitHub als Benachrichtigung".into(),
            enabled: true,
            account_id: Some(wanderlog.id),
            match_mode: RuleMatch::All,
            conditions: vec![RuleCondition {
                field: RuleField::From,
                op: RuleOp::EndsWith,
                value: "@github.example".into(),
            }],
            actions: vec![RuleAction::SetCategory {
                category: Category::Notification,
            }],
        },
        Origin::User,
    )?;
    store.apply_thread_action(&[figma_thread], &ThreadAction::Archive, Origin::Mcp)?;
    store.apply_thread_action(&[github_thread], &ThreadAction::MarkRead, Origin::Mcp)?;
    store.apply_thread_action(
        &[tanja_thread],
        &ThreadAction::Snooze {
            until: s.now + 2 * DAY,
        },
        Origin::User,
    )?;

    store.settings_update(&SettingsPatch {
        mcp: Some(McpSettingsPatch {
            allow_read: Some(true),
            allow_drafts: Some(true),
            allow_organize: Some(true),
            ..Default::default()
        }),
        ..Default::default()
    })?;
    Ok(true)
}

// ---------- Engine ----------

/// Behaves like a mail server that accepts everything: logins work, ops succeed, sent mail
/// lands in Sent, missing bodies and attachments arrive after a short delay.
pub struct DemoEngine {
    store: Arc<Store>,
    attachments: PathBuf,
    /// Accounts whose ops to drain; `None` drains all.
    wake: tokio::sync::mpsc::UnboundedSender<Option<Id>>,
}

impl DemoEngine {
    pub fn start(store: Arc<Store>, events: Arc<dyn EventSink>, attachments: PathBuf) -> Self {
        let (wake, mut rx) = tokio::sync::mpsc::unbounded_channel::<Option<Id>>();
        let worker_store = Arc::clone(&store);
        tauri::async_runtime::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(2));
            loop {
                let target = tokio::select! {
                    Some(target) = rx.recv() => target,
                    _ = tick.tick() => None,
                };
                tokio::time::sleep(Duration::from_millis(300)).await;
                let store = Arc::clone(&worker_store);
                let drained = tokio::task::spawn_blocking(move || {
                    let accounts: Vec<Id> = match target {
                        Some(id) => vec![id],
                        None => store
                            .accounts_list()
                            .map(|a| a.into_iter().map(|a| a.id).collect())
                            .unwrap_or_default(),
                    };
                    accounts
                        .into_iter()
                        .filter(|&a| drain(&store, a) > 0)
                        .collect::<Vec<Id>>()
                })
                .await
                .unwrap_or_default();
                if !drained.is_empty() {
                    events.emit(StokeEvent::MailChanged {
                        account_ids: drained,
                    });
                }
            }
        });
        DemoEngine {
            store,
            attachments,
            wake,
        }
    }

    fn mark_synced(&self, account_id: Option<Id>) -> Result<(), EngineError> {
        let ids: Vec<Id> = match account_id {
            Some(id) => vec![id],
            None => self
                .store
                .accounts_list()
                .map_err(fail)?
                .into_iter()
                .map(|a| a.id)
                .collect(),
        };
        for id in ids {
            self.store
                .account_set_state(id, &AccountState::Ok)
                .map_err(fail)?;
            self.store
                .account_set_last_sync(id, now_ms())
                .map_err(fail)?;
        }
        Ok(())
    }
}

/// Runs every due op of an account as if the server accepted it. Returns how many ran.
fn drain(store: &Store, account_id: Id) -> usize {
    let mut done = 0;
    while let Ok(Some(op)) = store.ops_claim_next(account_id) {
        if let OpPayload::Send { draft_id } = op.payload
            && let Err(e) = file_sent_copy(store, draft_id)
        {
            tracing::warn!(error = %e, "demo send");
        }
        if let Err(e) = store.ops_mark_done(op.id, &OpResult::default()) {
            tracing::warn!(error = %e, "demo op");
            break;
        }
        done += 1;
    }
    done
}

/// Puts what was sent into the Sent folder, like the server copy a real send produces.
fn file_sent_copy(store: &Store, draft_id: Id) -> stoke_core::Result<()> {
    let record = store.draft_record(draft_id)?;
    let Some(sent) = store.folder_by_role(record.draft.account_id, FolderRole::Sent)? else {
        return Ok(());
    };
    let uid = store.folder_uids(sent.id)?.last().copied().unwrap_or(1000) + 1;
    let now = now_ms();
    let refs: Vec<String> = record.references.iter().map(|r| format!("<{r}>")).collect();
    store.messages_upsert(
        sent.id,
        &[IncomingMessage {
            uid,
            flags: MessageFlags {
                seen: true,
                ..Default::default()
            },
            date: now,
            internal_date: Some(now),
            subject: record.draft.subject.clone(),
            from: record.from.clone(),
            to: record.draft.to.clone(),
            cc: record.draft.cc.clone(),
            bcc: record.draft.bcc.clone(),
            headers: MessageHeaders {
                message_id: Some(format!("<{}>", record.message_id_header)),
                in_reply_to: record.in_reply_to.as_ref().map(|r| format!("<{r}>")),
                references: (!refs.is_empty()).then(|| refs.join(" ")),
                ..Default::default()
            },
            body: Some(BodyInput {
                html: Some(record.draft.body_html.clone()),
                text: None,
            }),
            ..Default::default()
        }],
    )?;
    Ok(())
}

impl MailEngine for DemoEngine {
    fn test_account<'a>(
        &'a self,
        _input: &'a stoke_core::AccountInput,
        _password: &'a str,
    ) -> EngineFuture<'a, ()> {
        Box::pin(async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            Ok(())
        })
    }

    fn accounts_changed(&self) -> EngineFuture<'_, ()> {
        Box::pin(async move { self.mark_synced(None) })
    }

    fn sync_now(&self, account_id: Option<Id>) {
        if let Err(e) = self.mark_synced(account_id) {
            tracing::warn!(error = %e, "demo sync");
        }
        let _ = self.wake.send(account_id);
    }

    fn ops_changed(&self, account_id: Option<Id>) {
        let _ = self.wake.send(account_id);
    }

    fn fetch_body(&self, message_id: Id) -> EngineFuture<'_, ()> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(800)).await;
            let record = self.store.message_get(message_id).map_err(fail)?;
            let text = format!(
                "{}\n\nDieser Text wurde soeben nachgeladen (Demo).",
                record.snippet.trim_end_matches(['…', ' '])
            );
            self.store
                .message_store_body(
                    message_id,
                    &BodyInput {
                        html: None,
                        text: Some(text),
                    },
                )
                .map_err(fail)
        })
    }

    fn fetch_attachment(&self, attachment_id: Id) -> EngineFuture<'_, PathBuf> {
        Box::pin(async move {
            let record = self.store.attachment_get(attachment_id).map_err(fail)?;
            let name = crate::service::safe_file_name(&record.attachment.filename);
            let path = self.attachments.join(format!("{attachment_id}-{name}"));
            let bytes = if record.attachment.mime.starts_with("image/") {
                solid_png(64, 64, [180, 120, 60])
            } else {
                pdf(&format!("Demo-Anhang {name}"))
            };
            std::fs::write(&path, bytes).map_err(fail)?;
            self.store
                .attachment_set_local_path(attachment_id, Some(&path.to_string_lossy()))
                .map_err(fail)?;
            Ok(path)
        })
    }

    fn stop(&self) -> EngineFuture<'_, ()> {
        Box::pin(async { Ok(()) })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn png_is_valid_and_sized() {
        let bytes = png(300, 250, |x, y| [x as u8, y as u8, 0]);
        let size = stoke_privacy::inspect_raster_image(&bytes).unwrap();
        assert_eq!((size.width, size.height), (300, 250));
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn seeds_an_empty_store_once() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open_in_memory().unwrap();
        assert!(seed(&store, dir.path()).unwrap());
        let accounts = store.accounts_list().unwrap();
        assert_eq!(accounts.len(), 5);
        assert!(
            accounts
                .iter()
                .all(|account| account.email.ends_with(".example"))
        );
        assert!(store.folders_list().unwrap().len() >= 30);
        let contacts = store
            .contacts_list(stoke_core::ContactFilter::All, None)
            .unwrap();
        assert!(contacts.len() >= 10);
        assert!(
            contacts
                .iter()
                .all(|contact| contact.email.ends_with(".example"))
        );

        let mut message_addresses_are_fictional = true;
        for role in [
            stoke_core::UnifiedRole::Inbox,
            stoke_core::UnifiedRole::Sent,
        ] {
            let page = store
                .threads_list(&stoke_core::ThreadQuery {
                    view: stoke_core::MailboxView::Unified { role },
                    filter: stoke_core::ThreadFilter::All,
                    limit: 500,
                    cursor: None,
                })
                .unwrap();
            for thread in page.threads {
                for message in store.thread_get(thread.id).unwrap() {
                    message_addresses_are_fictional &= message.from.email.ends_with(".example");
                    message_addresses_are_fictional &= message
                        .to
                        .iter()
                        .chain(&message.cc)
                        .chain(&message.bcc)
                        .all(|address| address.email.ends_with(".example"));
                }
            }
        }
        assert!(message_addresses_are_fictional);
        assert_eq!(store.drafts_list(None).unwrap().len(), 2);
        assert!(
            store
                .drafts_list(None)
                .unwrap()
                .iter()
                .any(|d| d.origin == stoke_core::DraftOrigin::Mcp)
        );
        assert_eq!(store.rules_list().unwrap().len(), 2);
        let activity = store.activity_list(50).unwrap();
        assert!(activity.iter().any(|e| e.actor == stoke_core::Actor::Mcp));
        assert!(activity.iter().any(|e| e.actor == stoke_core::Actor::Rule));
        assert!(
            !seed(&store, dir.path()).unwrap(),
            "only into an empty store"
        );
    }
}
