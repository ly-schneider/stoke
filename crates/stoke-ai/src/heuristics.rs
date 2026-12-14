//! Free, offline sorting. Conservative: a rule that is not clearly right returns `Unsure` and
//! the caller may ask the model.
//!
//! Core stores `category` but has no category logic; this is the only place with it.

use stoke_core::{Address, Category};

use crate::types::{Certainty, Classification};

/// What the store knows when a message arrives.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HeuristicInput {
    pub from: Address,
    pub subject: String,
    pub list_id: Option<String>,
    pub list_unsubscribe: Option<String>,
    pub auto_submitted: Option<String>,
    pub precedence: Option<String>,
    /// The owner has sent mail to this address.
    pub written_to: bool,
    /// The message has a `text/calendar` part.
    pub has_calendar_part: bool,
}

const AUTOMATED_LOCAL_PARTS: &[&str] = &[
    "noreply",
    "no-reply",
    "no_reply",
    "donotreply",
    "do-not-reply",
    "do_not_reply",
    "notification",
    "notifications",
    "notify",
    "alert",
    "alerts",
    "automailer",
    "auto-reply",
    "autoreply",
];

const BOUNCE_LOCAL_PARTS: &[&str] = &["mailer-daemon", "postmaster", "mail-daemon"];

const BOUNCE_SUBJECTS: &[&str] = &[
    "undelivered mail returned to sender",
    "delivery status notification",
    "mail delivery failed",
    "mail delivery system",
    "returned mail",
    "undeliverable",
    "delivery failure",
    "nicht zustellbar",
    "zustellung fehlgeschlagen",
    "unzustellbar",
    "rückläufer",
];

const RECEIPT_SUBJECTS: &[&str] = &[
    "rechnung",
    "quittung",
    "zahlungsbestätigung",
    "zahlungsbestaetigung",
    "bestellbestätigung",
    "bestellbestaetigung",
    "kaufbeleg",
    "beleg zu ihrer",
    "zahlungseingang",
    "invoice",
    "receipt",
    "order confirmation",
    "payment confirmation",
    "payment received",
    "your payment to",
    "your order #",
];

const SHIPPING_SUBJECTS: &[&str] = &[
    "versandbestätigung",
    "versandbestaetigung",
    "ihr paket",
    "paket wurde zugestellt",
    "paketankündigung",
    "paketankuendigung",
    "sendungsverfolgung",
    "sendungsnummer",
    "sendung ist unterwegs",
    "sendung wurde zugestellt",
    "bestellung versandt",
    "bestellung wurde versandt",
    "versand ihrer bestellung",
    "lieferstatus",
    "lieferung ist unterwegs",
    "zustellung heute",
    "has shipped",
    "out for delivery",
    "your package",
    "tracking number",
    "delivery update",
];

const CALENDAR_SUBJECTS: &[&str] = &[
    "einladung:",
    "terminerinnerung",
    "terminänderung",
    "invitation:",
    "updated invitation",
    "accepted:",
    "declined:",
    "angenommen:",
    "abgelehnt:",
    "canceled event",
    "event reminder",
];

const MARKETING_SUBJECT_MARKERS: &[&str] = &["% rabatt", "% off", "gutschein", "angebot", "sale"];

fn local_part(email: &str) -> String {
    email
        .rsplit_once('@')
        .map_or(email, |(l, _)| l)
        .trim()
        .to_lowercase()
}

fn is_automated_sender(email: &str) -> bool {
    let local = local_part(email);
    let base = local.split('+').next().unwrap_or(&local);
    AUTOMATED_LOCAL_PARTS.contains(&base)
}

fn is_bounce_sender(email: &str) -> bool {
    BOUNCE_LOCAL_PARTS.contains(&local_part(email).as_str())
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

fn present(v: &Option<String>) -> bool {
    v.as_deref().is_some_and(|s| !s.trim().is_empty())
}

fn certain(category: Category, important: bool) -> Classification {
    Classification {
        category,
        important,
        certainty: Certainty::Certain,
    }
}

fn unsure(category: Category) -> Classification {
    Classification {
        category,
        important: false,
        certainty: Certainty::Unsure,
    }
}

pub fn classify(input: &HeuristicInput) -> Classification {
    let subject = input.subject.to_lowercase();
    let list_mail = present(&input.list_id) || present(&input.list_unsubscribe);
    let auto = input
        .auto_submitted
        .as_deref()
        .map(|v| v.trim().to_lowercase())
        .is_some_and(|v| !v.is_empty() && v != "no");
    let precedence = input
        .precedence
        .as_deref()
        .map(|v| v.trim().to_lowercase())
        .unwrap_or_default();
    let bulk_precedence = matches!(precedence.as_str(), "bulk" | "junk");
    let automated = list_mail || auto || bulk_precedence || is_automated_sender(&input.from.email);

    if is_bounce_sender(&input.from.email) || contains_any(&subject, BOUNCE_SUBJECTS) && auto {
        return certain(Category::Notification, false);
    }

    let receipt = contains_any(&subject, RECEIPT_SUBJECTS);
    if receipt && automated && !(list_mail && contains_any(&subject, MARKETING_SUBJECT_MARKERS)) {
        return certain(Category::Receipt, false);
    }

    if present(&input.list_id) || present(&input.list_unsubscribe) {
        return certain(Category::Newsletter, false);
    }
    if precedence == "list" {
        return certain(Category::Newsletter, false);
    }

    if auto || is_automated_sender(&input.from.email) {
        return certain(Category::Notification, false);
    }

    if input.written_to {
        return certain(Category::Person, true);
    }

    if bulk_precedence {
        return unsure(Category::Newsletter);
    }
    if receipt {
        return unsure(Category::Receipt);
    }
    if input.has_calendar_part
        || contains_any(&subject, SHIPPING_SUBJECTS)
        || contains_any(&subject, CALENDAR_SUBJECTS)
    {
        return unsure(Category::Notification);
    }
    unsure(Category::Other)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Case {
        name: &'static str,
        input: HeuristicInput,
        expect: (Category, bool, Certainty),
    }

    fn input(from: &str, subject: &str) -> HeuristicInput {
        HeuristicInput {
            from: Address::new(None, from),
            subject: subject.into(),
            ..Default::default()
        }
    }

    fn with(mut i: HeuristicInput, f: impl FnOnce(&mut HeuristicInput)) -> HeuristicInput {
        f(&mut i);
        i
    }

    fn some(s: &str) -> Option<String> {
        Some(s.into())
    }

    #[test]
    fn table() {
        use Category::*;
        use Certainty::*;
        let cases = vec![
            Case {
                name: "newsletter by List-Unsubscribe (de)",
                input: with(
                    input("news@beispiel-shop.example", "Neu im Sortiment"),
                    |i| i.list_unsubscribe = some("<mailto:u@beispiel-shop.example>"),
                ),
                expect: (Newsletter, false, Certain),
            },
            Case {
                name: "newsletter by List-Id (en)",
                input: with(input("digest@devweekly.example", "Issue 214"), |i| {
                    i.list_id = some("Dev Weekly <devweekly.example>")
                }),
                expect: (Newsletter, false, Certain),
            },
            Case {
                name: "mailing list via Precedence list",
                input: with(input("anna.muster@verein.example", "Re: Sitzung"), |i| {
                    i.precedence = some("list")
                }),
                expect: (Newsletter, false, Certain),
            },
            Case {
                name: "noreply sender",
                input: input("noreply@bank.example", "Ihr Kontoauszug ist bereit"),
                expect: (Notification, false, Certain),
            },
            Case {
                name: "no-reply with plus tag",
                input: input("no-reply+x1@cloud.example", "New sign-in to your account"),
                expect: (Notification, false, Certain),
            },
            Case {
                name: "Auto-Submitted out of office",
                input: with(
                    input("hans.beispiel@firma.example", "Abwesenheit: Re: Offerte"),
                    |i| i.auto_submitted = some("auto-replied"),
                ),
                expect: (Notification, false, Certain),
            },
            Case {
                name: "Auto-Submitted no is a normal mail",
                input: with(input("hans.beispiel@firma.example", "Kurze Frage"), |i| {
                    i.auto_submitted = some("no")
                }),
                expect: (Other, false, Unsure),
            },
            Case {
                name: "known contact",
                input: with(
                    input("lena.beispiel@example.org", "Kaffee am Donnerstag?"),
                    |i| i.written_to = true,
                ),
                expect: (Person, true, Certain),
            },
            Case {
                name: "known contact but list mail stays newsletter",
                input: with(input("kontakt@yoga-studio.example", "Neue Kurse"), |i| {
                    i.written_to = true;
                    i.list_unsubscribe = some("<https://yoga-studio.example/u/1>")
                }),
                expect: (Newsletter, false, Certain),
            },
            Case {
                name: "invoice from automated sender (de)",
                input: input("noreply@stromwerk.example", "Ihre Rechnung Dezember 2026"),
                expect: (Receipt, false, Certain),
            },
            Case {
                name: "receipt with list headers (en)",
                input: with(
                    input("billing@saas.example", "Your receipt from Saas Inc."),
                    |i| i.list_unsubscribe = some("<mailto:u@saas.example>"),
                ),
                expect: (Receipt, false, Certain),
            },
            Case {
                name: "marketing that mentions invoice words stays newsletter",
                input: with(
                    input("hello@shop.example", "20% Rabatt auf jede Rechnung"),
                    |i| i.list_id = some("<shop.example>"),
                ),
                expect: (Newsletter, false, Certain),
            },
            Case {
                name: "invoice from a human stranger is unsure",
                input: input("buchhaltung@handwerker.example", "Rechnung 2026-114"),
                expect: (Receipt, false, Unsure),
            },
            Case {
                name: "known contact sending an invoice stays a person",
                input: with(
                    input("lena.beispiel@example.org", "Rechnung 2026-114"),
                    |i| i.written_to = true,
                ),
                expect: (Person, true, Certain),
            },
            Case {
                name: "bounce by sender",
                input: input(
                    "MAILER-DAEMON@mx.example",
                    "Undelivered Mail Returned to Sender",
                ),
                expect: (Notification, false, Certain),
            },
            Case {
                name: "bounce by sender (de)",
                input: input("postmaster@mx.example", "Zustellung fehlgeschlagen"),
                expect: (Notification, false, Certain),
            },
            Case {
                name: "shipping notice from a human-looking sender is unsure",
                input: input("versand@kleinshop.example", "Ihr Paket ist unterwegs"),
                expect: (Notification, false, Unsure),
            },
            Case {
                name: "German tracking number is an unsure notification",
                input: input("service@shop.example", "Ihre Sendungsnummer: 12345"),
                expect: (Notification, false, Unsure),
            },
            Case {
                name: "German delivery confirmation is an unsure notification",
                input: input("service@shop.example", "Paket wurde zugestellt"),
                expect: (Notification, false, Unsure),
            },
            Case {
                name: "calendar part",
                input: with(
                    input("tom.beispiel@firma.example", "Besprechung Projekt"),
                    |i| i.has_calendar_part = true,
                ),
                expect: (Notification, false, Unsure),
            },
            Case {
                name: "calendar subject (en)",
                input: input(
                    "tom.beispiel@firma.example",
                    "Invitation: Planning @ Mon 10:00",
                ),
                expect: (Notification, false, Unsure),
            },
            Case {
                name: "Precedence bulk alone is unsure",
                input: with(input("info@verband.example", "Mitteilung"), |i| {
                    i.precedence = some("bulk")
                }),
                expect: (Newsletter, false, Unsure),
            },
            Case {
                name: "stranger asking a question",
                input: input("p.beispiel@gmail.example", "Frage zu Ihrem Inserat"),
                expect: (Other, false, Unsure),
            },
            Case {
                name: "stranger in English",
                input: input("alex@startup.example", "Quick intro"),
                expect: (Other, false, Unsure),
            },
            Case {
                name: "info@ is not treated as automated",
                input: input("info@praxis.example", "Terminbestätigung Montag"),
                expect: (Other, false, Unsure),
            },
            Case {
                name: "empty header values do not count",
                input: with(input("lena.beispiel@example.org", "Hallo"), |i| {
                    i.list_id = some("  ");
                    i.list_unsubscribe = some("");
                }),
                expect: (Other, false, Unsure),
            },
            Case {
                name: "subject keywords alone do not make a bounce",
                input: input("anna@example.org", "Undeliverable parcels: what to do"),
                expect: (Other, false, Unsure),
            },
        ];
        for c in cases {
            let got = classify(&c.input);
            assert_eq!(
                (got.category, got.important, got.certainty),
                c.expect,
                "{}",
                c.name
            );
        }
    }
}
