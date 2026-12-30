// Addresses stay in the platform vault. A fresh opaque reference identifies each installation.
use super::*;
use rusqlite::params;
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
pub(super) enum Operation {
    List,
    Subscribe {
        token: u64,
        hours: u32,
    },
    Change {
        hours: Option<u32>,
    },
    Update {
        revision: u64,
        text: Option<String>,
        etag: Option<String>,
        modified: Option<String>,
    },
}

pub(super) fn setup(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    db.execute_batch("CREATE TABLE IF NOT EXISTS rule_feeds(
        programme INTEGER NOT NULL, id TEXT NOT NULL, credential TEXT UNIQUE NOT NULL,
        hours INTEGER NOT NULL, checked INTEGER NOT NULL, revision INTEGER NOT NULL, etag TEXT, modified TEXT,
        PRIMARY KEY(programme,id));
        CREATE TABLE IF NOT EXISTS rule_content(
            credential TEXT PRIMARY KEY REFERENCES rule_feeds(credential) ON DELETE CASCADE,
            digest BLOB NOT NULL);
        CREATE TRIGGER IF NOT EXISTS drop_channel_feed AFTER DELETE ON rule_packs BEGIN
        DELETE FROM rule_feeds WHERE programme=0 AND id=OLD.id; END;
        CREATE TRIGGER IF NOT EXISTS drop_programme_feed AFTER DELETE ON programme_rule_packs BEGIN
        DELETE FROM rule_feeds WHERE programme=1 AND id=OLD.id; END;
        CREATE TRIGGER IF NOT EXISTS replace_channel_feed AFTER UPDATE OF document ON rule_packs BEGIN
        DELETE FROM rule_feeds WHERE programme=0 AND id=OLD.id; END;
        CREATE TRIGGER IF NOT EXISTS replace_programme_feed AFTER UPDATE OF document ON programme_rule_packs BEGIN
        DELETE FROM rule_feeds WHERE programme=1 AND id=OLD.id; END;")
}

const INTERVALS: [u32; 4] = [0, 6, 24, 168];

fn interval(hours: u32) -> Result<u32> {
    INTERVALS
        .contains(&hours)
        .then_some(hours)
        .ok_or("invalidInterval")
}

impl Core {
    fn feeds(&self, now: u64) -> Result<Value> {
        let programme_enabled = self.catalog.programme_rules_enabled()?;
        let mut stmt=self.catalog.0.prepare("SELECT programme,id,credential,hours,checked,revision,etag,modified FROM rule_feeds").map_err(storage_error)?;
        let feeds = stmt
            .query_map([], |r| {
                let hours = r.get::<_, u64>(3)?;
                let checked = r.get::<_, u64>(4)?;
                Ok(
                    json!({"programme":r.get::<_,bool>(0)?,"id":r.get::<_,String>(1)?,
            "credential":r.get::<_,String>(2)?,"hours":hours,"checked":checked,
            "due":hours!=0 && (programme_enabled || !r.get::<_,bool>(0)?) && now.saturating_sub(checked)>=hours*3600,
            "revision":r.get::<_,u64>(5)?,"etag":r.get::<_,Option<String>>(6)?,
            "modified":r.get::<_,Option<String>>(7)?}),
                )
            })
            .map_err(storage_error)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage_error)?;
        Ok(json!({"rule_feeds":feeds,"rule_intervals":INTERVALS}))
    }

    #[cfg(test)]
    pub(super) fn rule_feed(
        &mut self,
        now: u64,
        credential: String,
        op: Operation,
    ) -> Result<Value> {
        self.apply_feed(now, credential, op, false)
    }

    pub(super) fn apply_feed(
        &mut self,
        now: u64,
        credential: String,
        op: Operation,
        summary: bool,
    ) -> Result<Value> {
        use Operation::*;
        if matches!(op, List) {
            return self.feeds(now);
        }
        if credential.is_empty()
            || credential.len() > 100
            || !credential
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        {
            return Err("invalidCredential");
        }
        let tx = self
            .catalog
            .0
            .unchecked_transaction()
            .map_err(storage_error)?;
        let programme = match op {
            List => unreachable!(),
            Change { hours } => {
                let n = if let Some(hours) = hours {
                    tx.execute(
                        "UPDATE rule_feeds SET hours=?1,revision=revision+1 WHERE credential=?2",
                        params![interval(hours)?, credential],
                    )
                } else {
                    tx.execute("DELETE FROM rule_feeds WHERE credential=?1", [credential])
                }
                .map_err(storage_error)?;
                if n != 1 {
                    return Err("stalePreview");
                }
                tx.commit().map_err(storage_error)?;
                return self.feeds(now);
            }
            Subscribe { token, hours } => {
                let hours = interval(hours)?;
                let (programme, id) = if let Some((_, _, pack)) = self
                    .preview
                    .as_ref()
                    .filter(|(t, v, _)| *t == token && *v == self.catalog_version)
                {
                    self.catalog.install_rules(pack).map_err(storage_error)?;
                    (false, &pack.id)
                } else if let Some((_, _, pack)) = self
                    .programme_rule_preview
                    .as_ref()
                    .filter(|(t, v, _)| *t == token && *v == self.programme_version)
                {
                    if !self.catalog.programme_rules_enabled()? {
                        return Err("programmeRulesDisabled");
                    }
                    self.catalog.install_programme_pack(pack)?;
                    (true, &pack.id)
                } else {
                    return Err("stalePreview");
                };
                tx.execute(
                    "INSERT INTO rule_feeds VALUES(?1,?2,?3,?4,?5,1,NULL,NULL)",
                    params![programme, id, credential, hours, now],
                )
                .map_err(storage_error)?;
                programme
            }
            Update {
                revision,
                text,
                etag,
                modified,
            } => {
                // Pack deletion or document replacement removes the feed via the triggers above.
                // Do not materialize a possibly large pack for 304 or identical 200 responses.
                let (programme, id, hours, validated): (bool, String, u32, bool) = tx
                    .query_row(
                        "SELECT programme,id,hours,etag IS NOT NULL OR modified IS NOT NULL
                    FROM rule_feeds WHERE credential=?1 AND revision=?2",
                        params![credential, revision],
                        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                    )
                    .map_err(|_| "stalePreview")?;
                if programme && !self.catalog.programme_rules_enabled()? {
                    return Err("programmeRulesDisabled");
                }
                let Some(text) = text else {
                    if !validated {
                        return Err("invalidRules");
                    }
                    tx.execute(
                        "UPDATE rule_feeds SET checked=?1,revision=revision+1 WHERE credential=?2",
                        params![now, credential],
                    )
                    .map_err(storage_error)?;
                    tx.commit().map_err(storage_error)?;
                    return Ok(json!({"unchanged":true}));
                };
                if [&etag, &modified]
                    .into_iter()
                    .flatten()
                    .any(|s| s.len() > 1024 || s.chars().any(char::is_control))
                {
                    return Err("invalidRules");
                }
                let digest = crate::fingerprint::content(b"rule-feed-v1", &[Some(&text)]);
                let repeated: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM rule_content WHERE credential=?1 AND digest=?2)",
                    params![credential,digest], |row| row.get(0)).map_err(storage_error)?;
                let installed = |document: String| -> Result<bool> {
                    let sql = if programme {
                        "SELECT document=?1 FROM programme_rule_packs WHERE id=?2"
                    } else {
                        "SELECT document=?1 FROM rule_packs WHERE id=?2"
                    };
                    tx.query_row(sql, params![document, id], |row| row.get(0))
                        .map_err(storage_error)
                };
                let same = if repeated {
                    true
                } else if programme {
                    let pack = programme_rules::parse(&text).and_then(|pack| {
                        if pack.id != id {
                            return Err("invalidProgrammeRules");
                        }
                        self.catalog.verify_programme_pack(&pack)?;
                        Ok(pack)
                    });
                    let pack = match pack {
                        Ok(pack) => pack,
                        Err(error) => {
                            self.catalog
                                .set_feature_preference("programme_rules_import_error", true)?;
                            tx.commit().map_err(storage_error)?;
                            self.mark_programmes_changed();
                            return Err(error);
                        }
                    };
                    let same = installed(serde_json::to_string(&pack).unwrap())?;
                    if !same {
                        self.catalog.install_programme_pack(&pack)?
                    }
                    same
                } else {
                    let pack = rules::parse_bundle(&text)?;
                    if pack.id != id {
                        return Err("invalidRules");
                    }
                    let same = installed(serde_json::to_string(&pack).unwrap())?;
                    if !same {
                        self.catalog.install_rules(&pack).map_err(storage_error)?
                    }
                    same
                };
                tx.execute(
                    "INSERT OR REPLACE INTO rule_feeds VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
                    params![
                        programme,
                        id,
                        credential,
                        hours,
                        now,
                        revision + 1,
                        etag,
                        modified
                    ],
                )
                .map_err(storage_error)?;
                tx.execute(
                    "INSERT OR REPLACE INTO rule_content VALUES(?1,?2)",
                    params![credential, digest],
                )
                .map_err(storage_error)?;
                if same {
                    let clear_error = programme
                        && self
                            .catalog
                            .feature_preference("programme_rules_import_error", false)?;
                    if clear_error {
                        self.catalog
                            .set_feature_preference("programme_rules_import_error", false)?;
                    }
                    tx.commit().map_err(storage_error)?;
                    if clear_error {
                        self.mark_programmes_changed();
                    }
                    return Ok(json!({"unchanged":true}));
                }
                programme
            }
        };
        if programme {
            self.catalog
                .set_feature_preference("programme_rules_import_error", false)?;
            let packs = self.catalog.programme_rule_summaries()?;
            tx.commit().map_err(storage_error)?;
            self.programme_rule_preview = None;
            self.mark_programmes_changed();
            Ok(json!({"programme_packs":packs}))
        } else {
            let index =
                rules::RuleIndex::compile(self.catalog.rule_packs().map_err(storage_error)?);
            let (channels, raw) = self
                .catalog
                .project(&index, &self.display)
                .map_err(storage_error)?;
            let reply = self.catalog_reply(&channels, &raw, &index, summary)?;
            tx.commit().map_err(storage_error)?;
            self.preview = None;
            self.channel_rules = index;
            self.publish_catalog((channels, raw));
            Ok(reply)
        }
    }
}

#[test]
fn subscriptions_validate_identity_and_revision() {
    let mut core = Core::open(":memory:").unwrap();
    let mut call = |v: Value| core.request(serde_json::from_value(v).unwrap());
    let doc = |id: &str, name: &str| {
        json!({"version":3,"kind":"channel","id":id,"name":name,"channels":[{"id":"a","name":"A","group":"G","match":{"channelIds":["A"]}}]}).to_string()
    };
    let token =
        call(json!({"kind":"previewRules","text":doc("a","first")})).unwrap()["preview"]["token"]
            .clone();
    let feed = |op: &str| json!({"kind":"ruleFeed","operation":op,"credential":"local","now":100});
    let mut add = feed("subscribe");
    add["token"] = token;
    add["hours"] = json!(6);
    call(add.clone()).unwrap();
    assert!(call(add).is_err());
    let mut list = feed("list");
    list["now"] = json!(21699);
    assert_eq!(call(list.clone()).unwrap()["rule_feeds"][0]["due"], false);
    list["now"] = json!(21700);
    assert_eq!(call(list.clone()).unwrap()["rule_feeds"][0]["due"], true);
    let mut update = feed("update");
    update["revision"] = json!(1);
    assert!(call(update.clone()).is_err());
    update["text"] = json!(doc("wrong", "second"));
    assert!(call(update.clone()).is_err());
    update["text"] = json!(doc("a", "second"));
    update["etag"] = json!("abc");
    assert_eq!(call(update.clone()).unwrap()["packs"][0]["name"], "second");
    assert!(call(update.clone()).is_err());
    update["revision"] = json!(2);
    assert_eq!(call(update.clone()).unwrap()["unchanged"], true);
    update["revision"] = json!(3);
    update["text"] = Value::Null;
    assert_eq!(call(update.clone()).unwrap()["unchanged"], true);
    let mut change = feed("change");
    change["hours"] = json!(0);
    call(change).unwrap();
    update["revision"] = json!(4);
    assert!(call(update).is_err());
    assert_eq!(call(list.clone()).unwrap()["rule_feeds"][0]["due"], false);
    call(json!({"kind":"removeRules","id":"a"})).unwrap();
    assert_eq!(call(list).unwrap()["rule_feeds"], json!([]));
}

#[test]
fn shared_samples_survive_reopen_without_exporting_subscriptions() {
    let file = std::env::temp_dir().join(format!("iptv-shared-{}.db", std::process::id()));
    let mut core = Core::open(file.to_str().unwrap()).unwrap();
    for (programme, document) in [
        (false, include_str!("../../../Rules/channels.json")),
        (true, include_str!("../../../Rules/programmes.json")),
    ] {
        let preview = core
            .request(if programme {
                Request::PreviewProgrammePack {
                    text: document.into(),
                }
            } else {
                Request::PreviewRules {
                    text: document.into(),
                }
            })
            .unwrap();
        let token = preview[if programme {
            "programme_preview"
        } else {
            "preview"
        }]["token"]
            .as_u64()
            .unwrap();
        let key = format!("local-key-{programme}");
        core.rule_feed(1, key.clone(), Operation::Subscribe { token, hours: 24 })
            .unwrap();
        let update = |text: &str| Operation::Update {
            revision: 1,
            text: Some(text.into()),
            etag: None,
            modified: None,
        };
        assert!(core.rule_feed(2, key.clone(), update("bad")).is_err());
        let changed = document.replace("Sample ", "Updated ");
        let reply = core.rule_feed(3, key, update(&changed)).unwrap();
        assert!(
            reply[if programme {
                "programme_packs"
            } else {
                "packs"
            }][0]["name"]
                .as_str()
                .unwrap()
                .starts_with("Updated")
        );
    }
    drop(core);
    let mut core = Core::open(file.to_str().unwrap()).unwrap();
    assert_eq!(
        core.feeds(5).unwrap()["rule_feeds"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let backup = core.create_backup(10, true).unwrap();
    assert!(!backup.to_string().contains("local-key-"));
    drop(core);
    std::fs::remove_file(file).unwrap();
}
