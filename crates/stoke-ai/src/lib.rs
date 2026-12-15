//! Stoke's AI: free local heuristics ([`heuristics`]) and an OpenRouter client ([`Client`]).
//!
//! Every request goes out with `provider: { zdr: true, data_collection: "deny" }`, to the EU
//! region when `eu_only` is set, and carries only what [`MailForAi`] holds. The crate has no
//! Keychain code: the caller passes the key per client.

mod assisted;
mod client;
mod error;
pub mod heuristics;
mod models;
mod prompts;
pub mod sift;
mod text;
mod types;

pub use client::{Client, ClientConfig, EU_BASE_URL, Endpoints, GLOBAL_BASE_URL};
pub use error::{AiError, Result};
pub use heuristics::HeuristicInput;
pub use models::ModelCatalog;
pub use prompts::{
    CLASSIFY_TEXT_CHARS, REWRITE_MAX_INPUT_CHARS, REWRITE_MAX_OUTPUT_CHARS, SUMMARY_MAX_CHARS,
    SUMMARY_MAX_MESSAGES, SUMMARY_MESSAGE_CHARS, SUMMARY_TOTAL_CHARS,
};
pub use sift::{AiSiftDecision, AiSiftVerdict, SIFT_BATCH_SIZE};
pub use types::*;
