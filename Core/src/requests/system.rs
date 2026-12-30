use crate::*;

impl Core {
    pub(super) fn compact_snapshot(&self) -> Result<Value, &'static str> {
        serde_json::to_value(self.snapshot_fields(
            &self.channels,
            &self.raw_channels,
            &self.channel_rules,
            self.catalog_version,
            true,
        )?)
        .map_err(|_| "internalError")
    }

    pub(super) fn release_context(
        &mut self,
        channel: Option<u64>,
        programme: Option<u64>,
        correction: Option<u64>,
    ) -> Result<Value, &'static str> {
        if self.preview.as_ref().is_some_and(|p| Some(p.0) == channel) {
            self.preview = None;
        }
        if self
            .programme_rule_preview
            .as_ref()
            .is_some_and(|p| Some(p.0) == programme)
        {
            self.programme_rule_preview = None;
        }
        if self
            .correction
            .as_ref()
            .is_some_and(|p| Some(p.token) == correction)
        {
            self.correction = None;
        }
        Ok(json!({}))
    }

    pub(super) fn trim_memory(&mut self) -> Result<Value, &'static str> {
        self.channel_search = None;
        self.curated_schedule = None;
        let guide_idle = self.guide_page.is_none() && self.correction.is_none();
        if let Some(guide) = &self.guide {
            guide.clear_station_cache();
            if guide_idle {
                guide.release_unused_pages();
            }
        }
        if let Some(ed) = self.editorial.as_mut() {
            ed.clear_nearby();
        }
        if let Some(page) = &mut self.guide_page {
            page.discovery.drop_search_cache();
        }
        if guide_idle {
            self.editorial = None;
        }
        Ok(json!({}))
    }
}
