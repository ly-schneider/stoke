use std::sync::Arc;

use serde_json::Value;
use stoke_core::Store;

use crate::error::ToolError;
use crate::gate::Gate;
use crate::tools;

/// The tools over one store, independent of the MCP transport. Every call takes a fresh
/// permission snapshot, so switches the owner flips in the app apply to the next call.
///
/// `call` is synchronous and must run start to end on one thread: core attributes activity
/// entries to the thread that wrote them.
pub struct Service {
    store: Arc<Store>,
}

impl Service {
    pub fn new(store: Arc<Store>) -> Service {
        Service { store }
    }

    pub fn call(&self, tool: &str, args: Value) -> Result<Value, ToolError> {
        let spec = tools::find(tool).ok_or_else(|| ToolError::UnknownTool(tool.to_owned()))?;
        let gate = Gate::open(&self.store)?;
        spec.run(&gate, args)
    }
}
