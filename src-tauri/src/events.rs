use stoke_core::StokeEvent;
use tauri::{AppHandle, Emitter, Runtime};

/// The one event channel the frontend listens on.
pub const EVENT_CHANNEL: &str = "stoke://event";

pub trait EventSink: Send + Sync {
    fn emit(&self, event: StokeEvent);
}

pub struct TauriEvents<R: Runtime>(pub AppHandle<R>);

impl<R: Runtime> EventSink for TauriEvents<R> {
    fn emit(&self, event: StokeEvent) {
        if let Err(e) = self.0.emit(EVENT_CHANNEL, &event) {
            tracing::warn!(error = %e, "emit event");
        }
    }
}

/// Collects events, for tests.
#[cfg(test)]
#[derive(Default)]
pub struct RecordedEvents(pub std::sync::Mutex<Vec<StokeEvent>>);

#[cfg(test)]
impl RecordedEvents {
    pub fn take(&self) -> Vec<StokeEvent> {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

#[cfg(test)]
impl EventSink for RecordedEvents {
    fn emit(&self, event: StokeEvent) {
        self.0.lock().unwrap().push(event);
    }
}
