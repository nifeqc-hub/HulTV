use super::{
    Bundle, Category, Domain, MatchSpec, Matcher, Presentation, Rule, Summary,
    USER_PROGRAMME_PACK_ID, favorites, programme_favorite_candidates, title_key,
};
use crate::catalog::Catalog;
use crate::programme_resources::Descriptions;
use rusqlite::params;
use std::collections::HashMap;

fn db_error(_: rusqlite::Error) -> &'static str {
    "programmeStorage"
}

impl Catalog {
    pub fn feature_preference(&self, key: &str, default: bool) -> Result<bool, &'static str> {
        self.0
            .query_row(
                "SELECT COALESCE((SELECT value='1' FROM preferences WHERE key=?1),?2)",
                rusqlite::params![key, default],
                |row| row.get(0),
            )
            .map_err(db_error)
    }

    pub fn set_feature_preference(&self, key: &str, enabled: bool) -> Result<(), &'static str> {
        self.0
            .execute(
                "INSERT INTO preferences(key,value) VALUES(?1,?2)
                 ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                rusqlite::params![key, if enabled { "1" } else { "0" }],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn programme_rules_enabled(&self) -> Result<bool, &'static str> {
        self.feature_preference("programme_rules_enabled", true)
    }

    pub fn ordinary_programme_rules_enabled(&self) -> Result<bool, &'static str> {
        self.feature_preference("ordinary_programme_rules_enabled", true)
    }

    pub fn programme_rules_state(&self) -> Result<&'static str, &'static str> {
        if !self.programme_rules_enabled()? {
            return Ok("disabled");
        }
        if self.feature_preference("programme_rules_import_error", false)? {
            return Ok("error");
        }
        let installed: bool = self
            .0
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM programme_rule_packs WHERE enabled=1)",
                [],
                |row| row.get(0),
            )
            .map_err(db_error)?;
        Ok(if self.ordinary_programme_rules_enabled()? || installed {
            "ready"
        } else {
            "missing"
        })
    }

    pub fn programme_rules_settings(&self) -> Result<serde_json::Value, &'static str> {
        Ok(serde_json::json!({
            "enabled": self.programme_rules_enabled()?,
            "ordinary_enabled": self.ordinary_programme_rules_enabled()?,
            "state": self.programme_rules_state()?
        }))
    }

    fn programme_documents(&self) -> Result<Vec<(Bundle, bool, i64)>, &'static str> {
        let mut query = self
            .0
            .prepare(
                "SELECT document, enabled, priority FROM programme_rule_packs ORDER BY priority,id",
            )
            .map_err(db_error)?;
        let rows = query
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(db_error)?;
        rows.map(|row| {
            let (text, enabled, priority) = row.map_err(db_error)?;
            let document = serde_json::from_str(&text).map_err(|_| "programmeStorage")?;
            Ok((document, enabled, priority))
        })
        .collect()
    }

    pub fn programme_rule_summaries(&self) -> Result<Vec<Summary>, &'static str> {
        Ok(self
            .programme_documents()?
            .into_iter()
            .map(|(pack, enabled, _)| Summary {
                id: pack.id,
                name: pack.name,
                content_version: pack.content_version,
                enabled,
                count: pack.programmes.len(),
            })
            .collect())
    }

    pub fn programme_matchers(&self) -> Result<Vec<Matcher>, &'static str> {
        let enabled = self.programme_rules_enabled()?;
        let mut matchers = Vec::new();
        for (pack, active, _) in self.programme_documents()? {
            if !active {
                continue;
            }
            matchers.push(Matcher::from_bundle(&pack, enabled)?);
        }
        Ok(matchers)
    }

    pub fn verify_programme_pack(&self, bundle: &Bundle) -> Result<bool, &'static str> {
        let packs = self.programme_documents()?;
        let replacing = packs.iter().any(|(pack, _, _)| pack.id == bundle.id);
        if packs.len() >= 32 && !replacing {
            return Err("programmeRuleLimit");
        }
        Matcher::compile(bundle)?;
        Ok(replacing)
    }

    pub fn install_programme_pack(&self, bundle: &Bundle) -> Result<(), &'static str> {
        let document = serde_json::to_string(bundle).map_err(|_| "programmeStorage")?;
        self.0
            .execute(
                "INSERT INTO programme_rule_packs VALUES (?1,?2,1,(SELECT COALESCE(MAX(priority)+1,0) FROM programme_rule_packs))
                 ON CONFLICT(id) DO UPDATE SET document=excluded.document",
                params![bundle.id, document],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn enable_programme_pack(&self, id: &str, enabled: bool) -> Result<(), &'static str> {
        self.0
            .execute(
                "UPDATE programme_rule_packs SET enabled=?2 WHERE id=?1",
                params![id, enabled],
            )
            .map_err(db_error)?;
        Ok(())
    }

    pub fn remove_programme_pack(&self, id: &str) -> Result<(), &'static str> {
        self.0
            .execute("DELETE FROM programme_rule_packs WHERE id=?1", [id])
            .map_err(db_error)?;
        Ok(())
    }

    pub fn move_programme_pack(&mut self, id: &str, up: bool) -> Result<(), &'static str> {
        let packs = self.programme_documents()?;
        let Some(index) = packs.iter().position(|(pack, _, _)| pack.id == id) else {
            return Ok(());
        };
        let other = if up {
            index.checked_sub(1)
        } else {
            Some(index + 1)
        };
        let Some((other, _, priority)) = other.and_then(|index| packs.get(index)) else {
            return Ok(());
        };
        let tx = self.0.transaction().map_err(db_error)?;
        tx.execute(
            "UPDATE programme_rule_packs SET priority=?2 WHERE id=?1",
            params![id, priority],
        )
        .map_err(db_error)?;
        tx.execute(
            "UPDATE programme_rule_packs SET priority=?2 WHERE id=?1",
            params![other.id, packs[index].2],
        )
        .map_err(db_error)?;
        tx.commit().map_err(db_error)
    }

    pub fn user_programme_keyword_favorited(&self, keyword: &str) -> Result<bool, &'static str> {
        let key = title_key(keyword);
        if key.is_empty() {
            return Ok(false);
        }
        let Some(bundle) = self.load_user_programme_pack()? else {
            return Ok(false);
        };
        Ok(bundle
            .programmes
            .iter()
            .any(|rule| rule.matches_favorite_key(&key)))
    }

    pub fn user_programme_favorited(&self, title: &str) -> Result<bool, &'static str> {
        let Some(bundle) = self.load_user_programme_pack()? else {
            return Ok(false);
        };
        for candidate in programme_favorite_candidates(title) {
            let key = title_key(&candidate);
            if key.is_empty() {
                continue;
            }
            if bundle
                .programmes
                .iter()
                .any(|rule| rule.matches_favorite_key(&key))
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn set_user_programme_favorite(
        &self,
        title: &str,
        enabled: bool,
    ) -> Result<bool, &'static str> {
        let trimmed = title.trim();
        let key = title_key(trimmed);
        if key.is_empty() {
            return Err("invalidProgramme");
        }
        let labels = favorites::data();
        let mut bundle = self.load_user_programme_pack()?.unwrap_or_else(|| Bundle {
            schema: None,
            version: 3,
            kind: Domain::Programme,
            id: USER_PROGRAMME_PACK_ID.to_owned(),
            name: labels.user_pack_name.clone(),
            content_version: "1".to_owned(),
            categories: vec![Category {
                id: "favorites".to_owned(),
                path: vec![labels.user_favorites_category.clone()],
                sports: false,
                background: None,
            }],
            programmes: Vec::new(),
        });
        bundle.name = labels.user_pack_name.clone();
        let before = bundle.programmes.len();
        bundle
            .programmes
            .retain(|rule| !rule.matches_favorite_key(&key));
        if enabled {
            let mut hash: u64 = 0xcbf29ce484222325;
            for b in key.as_bytes() {
                hash ^= u64::from(*b);
                hash = hash.wrapping_mul(0x100000001b3);
            }
            bundle.programmes.push(Rule {
                id: format!("fav.{hash:016x}"),
                name: trimmed.to_owned(),
                category: "favorites".to_owned(),
                language: None,
                presentation: Presentation::Programme,
                matcher: MatchSpec {
                    contains: vec![trimmed.to_owned()],
                    ..Default::default()
                },
                descriptions: Descriptions::default(),
                cover: None,
                background: None,
                discovery: None,
            });
            let document = serde_json::to_string(&bundle).map_err(|_| "programmeStorage")?;
            self.0
                .execute(
                    "INSERT INTO programme_rule_packs VALUES (?1,?2,1,-1)
                     ON CONFLICT(id) DO UPDATE SET document=excluded.document, enabled=1",
                    params![USER_PROGRAMME_PACK_ID, document],
                )
                .map_err(db_error)?;
            Ok(true)
        } else {
            if bundle.programmes.is_empty() {
                self.0
                    .execute(
                        "DELETE FROM programme_rule_packs WHERE id=?1",
                        [USER_PROGRAMME_PACK_ID],
                    )
                    .map_err(db_error)?;
            } else if bundle.programmes.len() != before {
                let document = serde_json::to_string(&bundle).map_err(|_| "programmeStorage")?;
                self.0
                    .execute(
                        "UPDATE programme_rule_packs SET document=?2 WHERE id=?1",
                        params![USER_PROGRAMME_PACK_ID, document],
                    )
                    .map_err(db_error)?;
            }
            Ok(false)
        }
    }

    pub(crate) fn enabled_programme_pack_catalog(
        &self,
    ) -> Result<Vec<(String, String, Vec<(String, String, String)>)>, &'static str> {
        let mut out = Vec::new();
        for (bundle, enabled, _) in self.programme_documents()? {
            if !enabled {
                continue;
            }
            let cat_names: HashMap<&str, String> = bundle
                .categories
                .iter()
                .map(|c| (c.id.as_str(), c.path.join(" / ")))
                .collect();
            let rules = bundle
                .programmes
                .iter()
                .map(|r| {
                    let cat = cat_names
                        .get(r.category.as_str())
                        .cloned()
                        .unwrap_or_else(|| r.category.clone());
                    (r.id.clone(), r.name.clone(), cat)
                })
                .collect();
            out.push((bundle.id, bundle.name, rules));
        }
        Ok(out)
    }

    fn load_user_programme_pack(&self) -> Result<Option<Bundle>, &'static str> {
        let mut query = self
            .0
            .prepare("SELECT document FROM programme_rule_packs WHERE id=?1")
            .map_err(db_error)?;
        let mut rows = query.query([USER_PROGRAMME_PACK_ID]).map_err(db_error)?;
        let Some(row) = rows.next().map_err(db_error)? else {
            return Ok(None);
        };
        let text: String = row.get(0).map_err(db_error)?;
        let bundle = serde_json::from_str(&text).map_err(|_| "programmeStorage")?;
        Ok(Some(bundle))
    }
}

#[cfg(test)]
mod user_favorite_tests {
    use super::*;

    #[test]
    fn user_programme_favorite_add_query_and_remove() {
        let f = &favorites::data().test_store;
        let db =
            std::env::temp_dir().join(format!("iptv-user-prog-fav-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&db);
        let mut core = crate::Core::open(db.to_str().unwrap()).unwrap();

        let status0 = core
            .request(crate::Request::ProgrammeFavoriteStatus {
                title: f.news_title.clone(),
            })
            .unwrap();
        assert_eq!(status0["saved"], false);

        let added = core
            .request(crate::Request::FavoriteProgramme {
                title: f.news_title.clone(),
                enabled: true,
            })
            .unwrap();
        assert_eq!(added["saved"], true);
        let packs = added["programme_packs"].as_array().unwrap();
        assert!(packs.iter().any(|p| {
            p["id"] == USER_PROGRAMME_PACK_ID && p["count"] == 1 && p["enabled"] == true
        }));

        let status1 = core
            .request(crate::Request::ProgrammeFavoriteStatus {
                title: format!(" {} ", f.news_title),
            })
            .unwrap();
        assert_eq!(status1["saved"], true);

        let removed = core
            .request(crate::Request::FavoriteProgramme {
                title: f.news_title.clone(),
                enabled: false,
            })
            .unwrap();
        assert_eq!(removed["saved"], false);
        let packs_after = removed["programme_packs"].as_array().unwrap();
        assert!(
            !packs_after
                .iter()
                .any(|p| p["id"] == USER_PROGRAMME_PACK_ID)
        );
        let _ = std::fs::remove_file(&db);
    }

    #[test]
    fn persistence_across_reopen_for_favorites_and_nav_moves() {
        let f = &favorites::data().test_store;
        let db =
            std::env::temp_dir().join(format!("iptv-persist-reopen-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&db);
        {
            let mut core = crate::Core::open(db.to_str().unwrap()).unwrap();
            core.request(crate::Request::FavoriteProgramme {
                title: f.focus_title.clone(),
                enabled: true,
            })
            .unwrap();
            core.request(crate::Request::MoveNavChannel {
                mode: "TV".into(),
                channel_id: "ch1".into(),
                target_region: f.region_hk.clone(),
                target_provider: f.provider_general.clone(),
                target_order: vec!["ch1".into(), "ch2".into()],
            })
            .unwrap();
            // Move a provider twice: A -> B -> C
            core.request(crate::Request::MoveNavProvider {
                mode: "TV".into(),
                source_region: f.region_mainland.clone(),
                provider: f.provider_sports.clone(),
                target_region: f.region_hk.clone(),
                target_order: vec![f.provider_sports.clone()],
            })
            .unwrap();
            core.request(crate::Request::MoveNavProvider {
                mode: "TV".into(),
                source_region: f.region_hk.clone(),
                provider: f.provider_sports.clone(),
                target_region: f.region_intl.clone(),
                target_order: vec![f.provider_sports.clone()],
            })
            .unwrap();
        }
        // Reopen fresh Core from disk (simulating cold app restart)
        {
            let mut core = crate::Core::open(db.to_str().unwrap()).unwrap();
            let status = core
                .request(crate::Request::ProgrammeFavoriteStatus {
                    title: f.focus_title.clone(),
                })
                .unwrap();
            assert_eq!(status["saved"], true);
            let overrides = core.catalog.load_nav_layout_overrides();
            assert_eq!(
                overrides
                    .channel_moves
                    .get("ch1")
                    .map(|m| m.region.as_str()),
                Some(f.region_hk.as_str())
            );
            let move_key = format!("TV|{}|{}", f.region_mainland, f.provider_sports);
            assert_eq!(
                overrides.provider_moves.get(&move_key).map(String::as_str),
                Some(f.region_intl.as_str())
            );
            // Verify per-pack channel & programme visibility isolation + persistence
            core.request(crate::Request::SetPackChannelVisibility {
                pack_id: "pack.a".into(),
                keys: vec!["cctv5".into()],
                visible: false,
            })
            .unwrap();
            core.request(crate::Request::SetPackProgrammeVisibility {
                pack_id: USER_PROGRAMME_PACK_ID.into(),
                rule_ids: vec!["fav.1".into()],
                visible: false,
            })
            .unwrap();
            let hidden_ch = core.catalog.load_hidden_by_pack("hidden_channels_by_pack");
            assert!(hidden_ch.get("pack.a").is_some_and(|s| s.contains("cctv5")));
            assert!(hidden_ch.get("pack.b").is_none());
            let hidden_prog = core
                .catalog
                .load_hidden_by_pack("hidden_programmes_by_pack");
            assert!(
                hidden_prog
                    .get(USER_PROGRAMME_PACK_ID)
                    .is_some_and(|s| s.contains("fav.1"))
            );
        }
        let _ = std::fs::remove_file(&db);
    }
}
