use std::path::PathBuf;

use stoke_core::Id;

/// Why the CLI could not start.
#[derive(Debug, thiserror::Error)]
pub enum SetupError {
    #[error("Could not find your home directory. Set STOKE_DB to the path of stoke.db.")]
    NoHome,

    #[error(
        "There is no Stoke database at {0}. Open the Stoke app once so it creates the database, then start the server again."
    )]
    Missing(PathBuf),

    #[error(
        "The Stoke database at {path} has schema version {found}, but this stoke command needs {expected}. The database was left unchanged. Open the Stoke app once so it updates the database; if the app is older than this stoke command, update the app first."
    )]
    AppBehind {
        path: PathBuf,
        found: i64,
        expected: i64,
    },

    #[error(
        "The Stoke database at {path} has schema version {found}, newer than this stoke command supports ({supported}). The database was left unchanged. Update the stoke command to the version that came with the Stoke app."
    )]
    CliBehind {
        path: PathBuf,
        found: i64,
        supported: i64,
    },

    #[error("Could not open the Stoke database at {path}: {source}")]
    Open {
        path: PathBuf,
        source: stoke_core::Error,
    },

    #[error("Could not start the server: {0}")]
    Io(#[from] std::io::Error),
}

/// A tool call that did not succeed. The message goes to the model as the tool result, so it
/// is English, says what to do, and never repeats mail content.
#[derive(Debug, thiserror::Error)]
pub enum ToolError {
    /// A permission switch or an account's access level forbids the call.
    #[error("{0}")]
    Denied(String),

    /// Also returned for items in accounts Claude may not see, so their existence is not leaked.
    #[error("No {what} with id {id}.")]
    NotFound { what: &'static str, id: Id },

    #[error("{0}")]
    Invalid(String),

    #[error("Unknown tool «{0}».")]
    UnknownTool(String),

    #[error("Invalid arguments: {0}")]
    Arguments(String),

    #[error("Stoke could not do this: {0}")]
    Core(String),
}

impl ToolError {
    pub fn not_found(what: &'static str, id: Id) -> Self {
        ToolError::NotFound { what, id }
    }

    pub fn invalid(msg: impl Into<String>) -> Self {
        ToolError::Invalid(msg.into())
    }
}

/// Core's messages are German and written for the app; the item names are mapped so a
/// not-found reads the same whether the item is missing or hidden.
impl From<stoke_core::Error> for ToolError {
    fn from(e: stoke_core::Error) -> Self {
        match e {
            stoke_core::Error::NotFound { what, id } => ToolError::NotFound {
                what: english_item(what),
                id,
            },
            stoke_core::Error::MissingFolder { role, .. } => ToolError::Invalid(format!(
                "This account has no {} folder set up in Stoke.",
                role.as_str()
            )),
            stoke_core::Error::Invalid(msg) => ToolError::Invalid(format!("Stoke refused: {msg}")),
            other => ToolError::Core(other.to_string()),
        }
    }
}

fn english_item(what: &'static str) -> &'static str {
    match what {
        "Konversation" => "thread",
        "Nachricht" => "message",
        "Entwurf" => "draft",
        "Kontakt" => "contact",
        "Regel" => "rule",
        "Eintrag" => "activity entry",
        "Ordner" => "folder",
        "Konto" => "account",
        "Anhang" => "attachment",
        _ => "item",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_not_found_becomes_english() {
        let e: ToolError = stoke_core::Error::NotFound {
            what: "Konversation",
            id: 7,
        }
        .into();
        assert_eq!(e.to_string(), "No thread with id 7.");
    }
}
