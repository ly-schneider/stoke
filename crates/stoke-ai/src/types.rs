use stoke_core::{Address, Category};

/// The only mail data that ever goes on the wire: sender, subject, text. The type has no
/// field for recipients, headers, attachments or accounts, so none of them can leak by mistake.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MailForAi {
    pub from: Address,
    pub subject: String,
    /// Visible plain text. The crate trims it; pass the whole body or `html_to_text` output.
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Certainty {
    /// A rule matched, or the model answered within the schema.
    Certain,
    /// Heuristics have a weak guess at best: ask the model.
    Unsure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Classification {
    pub category: Category,
    pub important: bool,
    pub certainty: Certainty,
}

/// What a call cost, from the response's `usage` object. `cost_usd` is 0.0 when the response
/// carries none.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Usage {
    pub cost_usd: f64,
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Classified {
    pub classification: Classification,
    pub usage: Usage,
}

/// Plain text, at most `SUMMARY_MAX_CHARS`, no control characters. The UI must render it as
/// text, never as HTML or Markdown.
#[derive(Debug, Clone, PartialEq)]
pub struct Summary {
    pub text: String,
    pub usage: Usage,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rewritten {
    pub text: String,
    pub usage: Usage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Credit {
    Available,
    /// The key's own spending limit is used up. An empty account balance is only visible as
    /// `AiError::NoCredit` on a request.
    Exhausted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EuAccess {
    Available,
    Unavailable,
    /// The probe failed for a reason that says nothing about the plan (network, 5xx, 402).
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyCheck {
    Invalid,
    Valid { eu: EuAccess, credit: Credit },
}

impl KeyCheck {
    /// For `settings_set_api_key_valid`.
    pub fn key_valid(&self) -> bool {
        matches!(self, KeyCheck::Valid { .. })
    }

    /// For `settings_set_eu_available`. `None` when not known.
    pub fn eu_available(&self) -> Option<bool> {
        match self {
            KeyCheck::Valid {
                eu: EuAccess::Available,
                ..
            } => Some(true),
            KeyCheck::Valid {
                eu: EuAccess::Unavailable,
                ..
            } => Some(false),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Freshness {
    Fresh,
    /// The network failed; this is the last good list.
    Stale,
    /// The network failed and there was no earlier list: only the configured model.
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelList {
    pub models: Vec<stoke_core::AiModel>,
    pub freshness: Freshness,
}
