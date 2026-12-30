use super::Request;
use crate::*;

impl Core {
    pub(super) fn set_optimize(&mut self, enabled: bool) -> Result<Value, &'static str> {
        self.playback.lock().map_err(|_| "internalError")?.optimize = enabled;
        Ok(json!({}))
    }

    pub(super) fn set_default_playback_engine(
        &mut self,
        engine: Option<playback::Engine>,
    ) -> Result<Value, &'static str> {
        self.playback
            .lock()
            .map_err(|_| "internalError")?
            .default_engine = engine;
        Ok(json!({}))
    }

    pub(super) fn playback_binding(&self, original: bool) -> Result<Value, &'static str> {
        Ok(self.playback.lock().map_err(|_| "internalError")?.binding(
            &self.channels,
            &self.raw_channels,
            original,
        ))
    }

    pub(super) fn handle_live_control(&mut self, live: Request) -> Result<Value, &'static str> {
        let outcome = runtime::control(live, &self.channels, &self.raw_channels, &self.playback)?;
        let mut reply = json!({ "command": outcome.command });
        if let Some((anchors, slot)) = outcome.pin {
            let _ = self.catalog.set_pinned_source(&anchors, slot);
        }
        if let Some((anchors, engine)) = outcome.engine_pin {
            let _ = self.catalog.set_pinned_engine(&anchors, engine);
        }
        if let Some(anchor) = outcome.history {
            self.save_history(&anchor, &mut reply);
        }
        Ok(reply)
    }
}
