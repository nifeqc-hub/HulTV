use super::*;

impl Core {
    pub(super) fn prepare_guide_window(
        &mut self,
        now: i64,
        current: Option<String>,
    ) -> Result<Value, &'static str> {
        if self.catalog.programme_rules_state()? != "ready" {
            return Ok(json!({"matched":0}));
        }
        let Some(channel) = current
            .as_ref()
            .and_then(|id| self.channels.iter().position(|c| &c.id == id))
        else {
            if let Some(ed) = self.editorial.as_mut() {
                ed.clear_nearby();
            }
            return Ok(json!({"matched":0}));
        };
        self.open_guide()?;
        self.open_editorial()?;
        let editorial = self.editorial.as_mut().unwrap();
        if !editorial.title_only() {
            return Ok(json!({"matched":0}));
        }
        let titles = self
            .guide
            .as_ref()
            .unwrap()
            .nearby_titles(&self.channels[channel], now)?;
        Ok(json!({"matched":editorial.prepare_nearby(titles)}))
    }

    pub(super) fn due_guides(&mut self, now: i64) -> Result<Value, &'static str> {
        if !self.catalog.programme_rules_enabled()? {
            return Ok(json!({"due_guides": []}));
        }
        self.open_guide()?;
        let use_rules = self.catalog.programme_rules_state()? == "ready";
        let due = self
            .guide
            .as_ref()
            .unwrap()
            .due_with(&self.channels, now, || {
                if !use_rules {
                    return None;
                }
                if self.editorial.is_none() {
                    self.editorial = programme_preferences::Editorial::read(&self.catalog).ok();
                }
                self.editorial.as_ref()
            })?;
        Ok(json!({"due_guides": due}))
    }

    pub(super) fn playback_guide_due(
        &mut self,
        candidates: &[u32],
        now: i64,
    ) -> Result<Value, &'static str> {
        if candidates.is_empty() {
            return Ok(json!({"due_guides":[]}));
        }
        self.open_guide()?;
        let due = self.guide.as_ref().unwrap().playback_due(candidates, now)?;
        Ok(json!({"due_guides": due}))
    }

    pub(super) fn automatic_guide(
        &mut self,
        id: u32,
        enabled: bool,
    ) -> Result<Value, &'static str> {
        self.open_guide()?;
        self.guide.as_ref().unwrap().automatic(id, enabled)?;
        Ok(json!({}))
    }

    pub(super) fn unchanged_guide(
        &mut self,
        id: u32,
        revision: u64,
        validation: guide::Validation,
    ) -> Result<Value, &'static str> {
        self.open_guide()?;
        self.guide
            .as_ref()
            .unwrap()
            .unchanged(id, revision, validation)?;
        Ok(json!({}))
    }

    pub(super) fn failed_guide(&mut self, id: u32, revision: u64) -> Result<Value, &'static str> {
        self.open_guide()?;
        self.guide.as_ref().unwrap().failed(id, revision)?;
        Ok(json!({}))
    }

    pub(super) fn guide_source_list(&mut self) -> Result<Value, &'static str> {
        self.open_guide()?;
        let mut report = self.guide.as_ref().unwrap().source_list()?;
        report["catalog"] = json!(self.catalog_version);
        report["counts"] = json!({});
        report["affected"] = json!({});
        report["total"] = json!(0);
        report["live"] = json!(0);
        Ok(json!({"guide_report":report}))
    }

    pub(super) fn guide_report(&mut self, now: i64) -> Result<Value, &'static str> {
        self.open_guide()?;
        let mut report = self.guide.as_ref().unwrap().report(&self.channels, now)?;
        report["catalog"] = json!(self.catalog_version);
        Ok(json!({"guide_report":report}))
    }

    pub(super) fn manage_guide(
        &mut self,
        id: u32,
        version: u64,
        catalog: u64,
        edit: guide::Change,
    ) -> Result<Value, &'static str> {
        if catalog != self.catalog_version {
            return Err("staleGuideSource");
        }
        self.open_guide()?;
        self.guide.as_mut().unwrap().change(id, version, edit)?;
        Ok(json!({}))
    }

    pub(super) fn channel_guide(
        &mut self,
        id: String,
        feed: Option<u32>,
        station: Option<String>,
        from: i64,
        until: i64,
        now: i64,
    ) -> Result<Value, &'static str> {
        self.open_guide()?;
        let channel = self
            .channels
            .iter()
            .find(|channel| channel.id == id)
            .ok_or("channelUnavailable")?;
        let preview = match (feed, station) {
            (Some(feed), Some(station)) => Some(guide::StationKey { feed, station }),
            (None, None) => None,
            _ => return Err("guideStationUnavailable"),
        };
        let schedule = self
            .guide
            .as_ref()
            .unwrap()
            .schedule(channel, preview, from, until, now)?;
        Ok(json!({"channel_guide":schedule}))
    }

    pub(super) fn guide_binding(&mut self, id: String) -> Result<Value, &'static str> {
        self.open_guide()?;
        let channel = self
            .channels
            .iter()
            .find(|channel| channel.id == id)
            .ok_or("channelUnavailable")?;
        Ok(json!({ "guide_binding": self.guide.as_ref().unwrap().binding(channel)? }))
    }

    pub(super) fn guide_stations(
        &mut self,
        offset: usize,
        text: String,
        feed: Option<u32>,
    ) -> Result<Value, &'static str> {
        self.open_guide()?;
        Ok(json!({ "guide_stations": self.guide.as_ref().unwrap().stations(&text, feed,offset)? }))
    }

    pub(super) fn bind_guide(
        &mut self,
        expected: Option<u64>,
        id: String,
        feed: Option<u32>,
        station: Option<String>,
    ) -> Result<Value, &'static str> {
        self.open_guide()?;
        let channel = self
            .channels
            .iter()
            .find(|channel| channel.id == id)
            .ok_or("channelUnavailable")?;
        let station = match (feed, station) {
            (Some(feed), Some(station)) => Some(guide::StationKey { feed, station }),
            (None, None) => None,
            _ => return Err("guideStationUnavailable"),
        };
        let guide = self.guide.as_mut().unwrap();
        guide.bind(channel, station, expected)?;
        Ok(json!({ "guide_binding": guide.binding(channel)? }))
    }
}
