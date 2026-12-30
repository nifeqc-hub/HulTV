use super::*;

impl Core {
    pub(super) fn refresh_plan(
        &self,
        now: u64,
        busy: bool,
        browsing: bool,
    ) -> Result<Value, &'static str> {
        let deferred = !guide_policy::iptv_can_refresh(true, busy, browsing);
        let sources = if deferred {
            Vec::new()
        } else {
            self.catalog
                .sources()
                .map_err(storage_error)?
                .into_iter()
                .filter(|s| {
                    s.enabled
                        && s.kind.is_some()
                        && s.last_success
                            .is_some_and(|last| now.saturating_sub(last) > 86400)
                })
                .collect()
        };
        Ok(
            json!({"refresh_plan":{"sources":sources,"check_after":if deferred {guide_policy::RESUME_SECONDS} else {900},"check_rules":!deferred}}),
        )
    }

    pub(super) fn start_upload(
        &mut self,
        mode: transfer::Mode,
        language: Option<String>,
    ) -> Result<Value, &'static str> {
        self.receiver = None;
        let key = self
            .catalog
            .0
            .query_row("SELECT lower(hex(randomblob(8)))", [], |r| r.get(0))
            .map_err(storage_error)?;
        let mut exported_count: Option<usize> = None;
        let (rx, url) = match mode {
            transfer::Mode::UploadOnly => {
                transfer::Receiver::start(key).map_err(|_| "transferClosed")?
            }
            transfer::Mode::Subscription => {
                let sources = self.catalog.sources().map_err(storage_error)?;
                let mut exports = Vec::with_capacity(sources.len());
                for source in sources {
                    let kind = source.kind.unwrap_or_else(|| "import".to_owned());
                    let (m3u, count) = if kind == "xtream" {
                        (String::new(), 0)
                    } else {
                        self.catalog
                            .export_m3u(Some(source.slot))
                            .map_err(storage_error)?
                    };
                    exports.push(transfer::ExportItem {
                        slot: source.slot,
                        name: source.name,
                        kind,
                        channel_count: count,
                        m3u,
                    });
                }
                let all_count: usize = exports.iter().map(|e| e.channel_count).sum();
                transfer::Receiver::start_subscription(
                    key,
                    exports,
                    String::new(),
                    all_count,
                    language.as_deref(),
                )
                .map_err(|_| "transferClosed")?
            }
            transfer::Mode::ChannelNames => {
                let names = self
                    .catalog
                    .export_matchable_channel_names()
                    .map_err(storage_error)?;
                exported_count = Some(names.len());
                transfer::Receiver::start_channel_names(key, names, language.as_deref())
                    .map_err(|_| "transferClosed")?
            }
        };
        self.receiver = Some(rx);
        match exported_count {
            Some(count) => Ok(json!({"upload_url": url, "count": count})),
            None => Ok(json!({"upload_url": url})),
        }
    }

    pub(super) fn import(
        &mut self,
        slot: u32,
        name: String,
        namespace: String,
        text: String,
        base: Option<String>,
    ) -> Result<Value, &'static str> {
        let mut reply = self.update_catalog(false, false, |_, tx| {
            Catalog::write_import(tx, slot, &name, &namespace, &text, base.as_deref())
        })?;
        reply["guide_links"] =
            json!({"slot":slot,"addresses":catalog::guide_links(&text,base.as_deref())});
        Ok(reply)
    }

    pub(super) fn validate_xtream(&mut self, text: String) -> Result<Value, &'static str> {
        let value: Value = serde_json::from_str(&text).map_err(|_| "invalidXtream")?;
        let auth = &value["user_info"]["auth"];
        let active = match &value["user_info"]["status"] {
            Value::Null => true,
            Value::String(status) => status.eq_ignore_ascii_case("active"),
            _ => false,
        };
        if active
            && (auth.as_i64() == Some(1)
                || auth
                    .as_str()
                    .is_some_and(|value| value == "1" || value.eq_ignore_ascii_case("true"))
                || auth.as_bool() == Some(true))
        {
            return Ok(json!({}));
        }
        Err("invalidXtream")
    }

    pub(super) fn subscription(&mut self, slot: u32) -> Result<Value, &'static str> {
        Ok(json!({ "subscription": self.catalog.subscription(slot).map_err(storage_error)? }))
    }

    pub(super) fn commit_source(
        &mut self,
        update: sources::SourceUpdate,
        summary: bool,
    ) -> Result<Value, &'static str> {
        let slot = update.slot;
        let digest = update.digest();
        let links = catalog::guide_links(&update.body, update.base.as_deref());
        if self
            .catalog
            .validate_content(&update, &digest)
            .map_err(storage_error)?
        {
            return Ok(
                json!({"unchanged":true, "sources":self.catalog.sources().map_err(storage_error)?,
                    "guide_links":{"slot":slot,"addresses":links}}),
            );
        }
        let mut reply = self.update_catalog(false, summary, |catalog, tx| {
            catalog.write_subscription(tx, update)?;
            tx.execute(
                "INSERT OR REPLACE INTO source_content VALUES(?1,?2)",
                rusqlite::params![slot, digest],
            )
            .map_err(storage_error)?;
            Ok(())
        })?;
        reply["guide_links"] = json!({"slot":slot,"addresses":links});
        Ok(reply)
    }

    pub(super) fn unchanged_source(
        &mut self,
        slot: u32,
        revision: u64,
        checked_at: u64,
    ) -> Result<Value, &'static str> {
        self.catalog
            .unchanged_subscription(slot, revision, checked_at)?;
        Ok(json!({ "sources": self.catalog.sources().map_err(storage_error)? }))
    }

    pub(super) fn set_source_enabled(
        &mut self,
        slot: u32,
        enabled: bool,
    ) -> Result<Value, &'static str> {
        self.update_catalog(false, false, |_, tx| {
            let exists: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sources WHERE slot=?1)",
                    [slot],
                    |row| row.get(0),
                )
                .map_err(storage_error)?;
            if !exists {
                return Err("invalidSource");
            }
            let statement = if enabled {
                "DELETE FROM disabled_sources WHERE slot=?1"
            } else {
                "INSERT OR IGNORE INTO disabled_sources(slot) VALUES(?1)"
            };
            tx.execute(statement, [slot]).map_err(storage_error)?;
            Ok(())
        })
    }

    pub(super) fn remove_source(&mut self, slot: u32) -> Result<Value, &'static str> {
        if slot == 0 {
            return Err("invalidSource");
        }
        let retired = self
            .catalog
            .subscription(slot)
            .map_err(storage_error)?
            .map(|sub| vec![sub.credential_ref])
            .unwrap_or_default();
        let mut reply = self.update_catalog(false, false, |_, tx| {
            for sql in [
                "DELETE FROM channel_source_prefs WHERE slot=?1",
                "DELETE FROM subscriptions WHERE slot=?1",
                "DELETE FROM xtream_stations WHERE slot=?1",
                "DELETE FROM entries WHERE slot=?1",
                "DELETE FROM sources WHERE slot=?1",
            ] {
                tx.execute(sql, [slot]).map_err(storage_error)?;
            }
            Ok(())
        })?;
        if let Ok(mut player) = self.playback.lock() {
            player.prune_pinned_slot(slot);
        }
        reply["retired_sources"] = json!(retired);
        reply["cleared_slots"] = json!([slot]);
        Ok(reply)
    }
}
