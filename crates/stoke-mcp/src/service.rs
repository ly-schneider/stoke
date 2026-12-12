use std::sync::Arc;

use serde_json::Value;
use stoke_core::Store;

use crate::error::ToolError;
use crate::gate::Gate;
use crate::journal::Journal;
use crate::tools;

/// The tools over one store, independent of the MCP transport. Every call takes a fresh
/// permission snapshot, so switches the owner flips in the app apply to the next call.
pub struct Service {
    store: Arc<Store>,
    journal: Journal,
}

impl Service {
    pub fn new(store: Arc<Store>) -> Service {
        Service {
            store,
            journal: Journal::default(),
        }
    }

    pub fn call(&self, tool: &str, args: Value) -> Result<Value, ToolError> {
        let spec = tools::find(tool).ok_or_else(|| ToolError::UnknownTool(tool.to_owned()))?;
        let gate = Gate::open(&self.store, &self.journal)?;
        spec.run(&gate, args)
    }
}
