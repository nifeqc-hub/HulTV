use crate::*;

impl Core {
    pub(super) fn programme_window_request(
        &mut self,
        reference: i64,
        index: i64,
        filter: discovery::Filter,
        current: Option<String>,
    ) -> Result<Value, &'static str> {
        if filter.curated {
            return self.quick_programmes(reference, index, filter, current);
        }
        // A user can clear a search while looking past the normal horizon.
        // Let them step back through the same open interval without extending it.
        let stepping_back = self.guide_page.as_ref().is_some_and(|p| {
            index >= guide_policy::WINDOWS
                && p.bounds
                    .0
                    .checked_sub(reference)
                    .is_some_and(|d| d / guide_policy::SPAN == index.saturating_add(1))
        });
        let (from, until) =
            if index >= guide_policy::WINDOWS && (filter.explicit() || stepping_back) {
                self.open_guide()?;
                let count =
                    guide_policy::available(reference, self.guide.as_ref().unwrap().last_start()?);
                guide_policy::requested_bounds(reference, index, count)?
            } else {
                guide_policy::bounds(reference, index)?
            };
        self.guide_window(Some(reference), from, until, filter, current)
    }

    pub(super) fn set_pack_programme_visibility(
        &mut self,
        pack_id: String,
        rule_ids: Vec<String>,
        visible: bool,
    ) -> Result<Value, &'static str> {
        let mut hidden_map = self
            .catalog
            .load_hidden_by_pack("hidden_programmes_by_pack");
        let set = hidden_map.entry(pack_id).or_default();
        for rid in rule_ids {
            if visible {
                set.remove(&rid);
            } else {
                set.insert(rid);
            }
        }
        self.catalog
            .save_hidden_by_pack("hidden_programmes_by_pack", &hidden_map)
            .map_err(storage_error)?;
        self.editorial = None;
        self.curated_schedule = None;
        self.mark_programmes_changed();
        Ok(json!({ "saved": true }))
    }

    pub(super) fn programme_choices(
        &self,
        token: u64,
        programme: String,
        offset: usize,
    ) -> Result<Value, &'static str> {
        let page = self.valid_page(token)?;
        let item = page.airing(&programme)?;
        let failed = page.failed_sources_for(std::iter::once(item));
        let choices = page.display_choices(item, &failed);
        if offset >= choices.len() || !offset.is_multiple_of(programmes::CHOICE_PAGE) {
            return Err("staleProgramme");
        }
        Ok(json!({
            "choices": programme_resources::choice_cards(&choices, offset, programmes::CHOICE_PAGE)
        }))
    }
}
