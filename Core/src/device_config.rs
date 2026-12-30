// Device-private recovery. This format is never accepted by the portable backup API.
use super::*;
use crate::{catalog::Catalog, guide::GuideStore};
use rusqlite::{OpenFlags, OptionalExtension};
use std::ffi::{CStr, CString, c_char};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalSource {
    slot: u32,
    credential: String,
    revision: u64,
}

#[derive(Serialize, Deserialize)]
struct RuleFeed {
    programme: bool,
    id: String,
    credential: String,
    hours: u32,
    revision: u64,
}

#[derive(Serialize, Deserialize)]
struct Guide {
    id: u32,
    name: String,
    namespace: String,
    credential: String,
    revision: u64,
    enabled: bool,
    automatic: bool,
    position: i64,
    #[serde(default)]
    offset_minutes: i32,
}

// Keep evidence only for row-based anchors in use. Never put a stream URL
// in the checkpoint. A reordered download must not inherit a stranger's favorite.
#[derive(Serialize, Deserialize)]
struct Anchor {
    slot: u32,
    id: i64,
    key: [u8; 32],
}

fn anchors(db: &Connection, package: &Package, path: &str) -> Result<Vec<Anchor>> {
    let mut ids = HashSet::new();
    let mut consider = |anchor: &str| {
        if let Some(id) = anchor
            .strip_prefix("entry:")
            .and_then(|v| v.parse::<i64>().ok())
        {
            ids.insert(id);
        }
    };
    for anchor in package
        .favorites
        .iter()
        .chain(package.last.iter())
        .chain(package.members.iter().map(|m| &m.1))
        .chain(package.corrections.iter().map(|c| &c.1))
    {
        consider(anchor);
    }
    let guide_path = crate::guide::database_path(path);
    if std::path::Path::new(&guide_path).exists() {
        let guide = Connection::open_with_flags(guide_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(storage_error)?;
        let _ = guide.busy_timeout(std::time::Duration::from_secs(5));
        for anchor in rows(
            &guide,
            "SELECT anchor FROM bindings WHERE anchor LIKE 'entry:%'",
            |r| r.get::<_, String>(0),
        )? {
            consider(&anchor);
        }
    }
    let mut result = rows(
        db,
        "SELECT slot,entry_id,fingerprint FROM recovery_entries",
        |r| {
            Ok(Anchor {
                slot: r.get(0)?,
                id: r.get(1)?,
                key: r.get(2)?,
            })
        },
    )?;
    let mut entry=db.prepare("SELECT slot,name,channel_id,category,address FROM entries JOIN subscriptions USING(slot) WHERE entry_id=?").map_err(storage_error)?;
    for id in ids {
        if let Some(row) = entry
            .query_row([id], |r| {
                let value = crate::catalog::Entry {
                    adult: false,
                    name: r.get(1)?,
                    id: r.get(2)?,
                    group: r.get(3)?,
                    address: r.get(4)?,
                };
                Ok(Anchor {
                    slot: r.get(0)?,
                    id,
                    key: value.recovery_key(),
                })
            })
            .optional()
            .map_err(storage_error)?
        {
            result.push(row)
        }
    }
    result.sort_by_key(|a| a.id);
    Ok(result)
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "schema", deny_unknown_fields)]
enum State {
    Catalog1 {
        high_water: i64,
        anchors: Vec<Anchor>,
        package: Package,
        sources: Vec<LocalSource>,
        feeds: Vec<RuleFeed>,
    },
    Guide1 {
        feeds: Vec<Guide>,
        bindings: Vec<(String, u32, String)>,
    },
}

fn read(path: &str, guide: bool) -> Result<State> {
    // Never create a missing database while taking a checkpoint.
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(storage_error)?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(5));
    let _snapshot = db.unchecked_transaction().map_err(storage_error)?;
    if guide {
        let offset = if db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='guide_offsets')", [], |r| r.get::<_,bool>(0)).map_err(storage_error)? {
            "COALESCE((SELECT minutes FROM guide_offsets WHERE feed=id),0)"
        } else { "0" };
        return Ok(State::Guide1 {
            feeds: rows(&db,&format!("SELECT id,name,namespace,credential_ref,revision,enabled,COALESCE(automatic,1),position,{offset}
                FROM feeds JOIN guide_policy p ON p.feed=id LEFT JOIN guide_checks c ON c.feed=id ORDER BY position,id"),
                |r| Ok(Guide {id:r.get(0)?,name:r.get(1)?,namespace:r.get(2)?,credential:r.get(3)?,
                    revision:r.get(4)?,enabled:r.get(5)?,automatic:r.get(6)?,position:r.get(7)?,offset_minutes:r.get(8)?}))?,
            bindings: rows(&db,"SELECT anchor,feed,station FROM bindings ORDER BY anchor",|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?,
        });
    }
    let package = Package::read(&db, 0, false)?;
    Ok(State::Catalog1 {
        high_water: db
            .query_row(
                "SELECT COALESCE((SELECT seq FROM sqlite_sequence WHERE name='entries'),0)",
                [],
                |r| r.get(0),
            )
            .map_err(storage_error)?,
        anchors: anchors(&db, &package, path)?,
        package,
        sources: rows(
            &db,
            "SELECT slot,credential_ref,revision FROM subscriptions ORDER BY slot",
            |r| {
                Ok(LocalSource {
                    slot: r.get(0)?,
                    credential: r.get(1)?,
                    revision: r.get(2)?,
                })
            },
        )?,
        feeds: rows(
            &db,
            "SELECT programme,id,credential,hours,revision FROM rule_feeds ORDER BY programme,id",
            |r| {
                Ok(RuleFeed {
                    programme: r.get(0)?,
                    id: r.get(1)?,
                    credential: r.get(2)?,
                    hours: r.get(3)?,
                    revision: r.get(4)?,
                })
            },
        )?,
    })
}

// Only a newly created staging file can be populated. Publication is the caller's atomic rename.
fn restore(path: &str, state: State, available: impl Fn(&str) -> Result<bool>) -> Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| "recoveryConflict")?;
    let outcome = restore_into(path, state, available);
    if outcome.is_err() {
        let _ = std::fs::remove_file(path);
        let _ = std::fs::remove_file(format!("{path}-wal"));
        let _ = std::fs::remove_file(format!("{path}-shm"));
    }
    outcome
}

fn restore_into(path: &str, state: State, available: impl Fn(&str) -> Result<bool>) -> Result<()> {
    match state {
        State::Catalog1 {
            package,
            sources,
            feeds,
            high_water,
            anchors,
        } => {
            package.validate()?;
            let mut catalog = Catalog::open(path).map_err(storage_error)?;
            let tx = catalog.0.transaction().map_err(storage_error)?;
            package.replace_preferences(&tx).map_err(storage_error)?;
            let mut refs: HashMap<_, _> = sources.into_iter().map(|s| (s.slot, s)).collect();
            for source in &package.subscriptions {
                let slot = source.slot;
                tx.execute(
                    "INSERT INTO sources VALUES(?,?,?)",
                    params![slot, source.name, source.namespace],
                )
                .map_err(storage_error)?;
                if let Some(link) = refs.remove(&slot)
                    && available(&link.credential)?
                {
                    // No entries survived. Force unconditional retrieval, including for a former 304.
                    tx.execute(
                        "INSERT INTO subscriptions VALUES(?,?,?,?,NULL,NULL,0)",
                        params![slot, source.kind, link.credential, link.revision],
                    )
                    .map_err(storage_error)?;
                }
                // The insert trigger generates an identity. Replace it with the verified original.
                tx.execute(
                    "INSERT OR REPLACE INTO subscription_identity VALUES(?,?,?)",
                    params![slot, source.kind, source.identity],
                )
                .map_err(storage_error)?;
            }
            tx.execute(
                "INSERT INTO sqlite_sequence(name,seq) VALUES('entries',?)",
                [high_water],
            )
            .map_err(storage_error)?;
            for anchor in anchors {
                if anchor.id <= 0 || anchor.id > high_water {
                    return Err("invalidRecovery");
                }
                tx.execute(
                    "INSERT INTO recovery_entries VALUES(?,?,?)",
                    params![anchor.slot, anchor.id, anchor.key],
                )
                .map_err(storage_error)?;
            }
            if !refs.is_empty() {
                return Err("invalidRecovery");
            }
            for feed in feeds {
                let packs = if feed.programme {
                    &package.programmes
                } else {
                    &package.channels
                };
                if !packs.iter().any(|p| p.0 == feed.id) {
                    return Err("invalidRecovery");
                }
                tx.execute(
                    "INSERT INTO rule_feeds VALUES(?,?,?,?,0,?,NULL,NULL)",
                    params![
                        feed.programme,
                        feed.id,
                        feed.credential,
                        feed.hours,
                        feed.revision
                    ],
                )
                .map_err(storage_error)?;
            }
            tx.commit().map_err(storage_error)?;
            catalog
                .0
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(storage_error)?;
            Editorial::read(&catalog)?;
        }
        State::Guide1 { feeds, bindings } => {
            let mut store = GuideStore::open(path)?;
            let tx = store.0.transaction().map_err(storage_error)?;
            for f in feeds {
                tx.execute(
                    "INSERT INTO feeds VALUES(?,?,?,?,?,0,0)",
                    params![f.id, f.name, f.namespace, f.credential, f.revision],
                )
                .map_err(storage_error)?;
                tx.execute(
                    "INSERT INTO guide_policy VALUES(?,?,?)",
                    params![f.id, f.enabled, f.position],
                )
                .map_err(storage_error)?;
                if f.offset_minutes != 0 {
                    tx.execute(
                        "INSERT INTO guide_offsets VALUES(?,?)",
                        params![f.id, f.offset_minutes],
                    )
                    .map_err(storage_error)?;
                }
                tx.execute(
                    "INSERT INTO guide_checks(feed,automatic) VALUES(?,?)",
                    params![f.id, f.automatic],
                )
                .map_err(storage_error)?;
            }
            for (anchor, feed, station) in bindings {
                tx.execute(
                    "INSERT INTO bindings VALUES(?,?,?)",
                    params![anchor, feed, station],
                )
                .map_err(storage_error)?;
            }
            tx.commit().map_err(storage_error)?;
            store
                .0
                .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(storage_error)?;
        }
    }
    Ok(())
}

/// # Safety
/// Path is a valid UTF-8 C string. Release the returned private document with iptv_free_reply.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iptv_device_config(path: *const c_char, guide: bool) -> *mut c_char {
    if path.is_null() {
        return std::ptr::null_mut();
    }
    std::panic::catch_unwind(|| {
        let path = unsafe { CStr::from_ptr(path) }.to_str().ok()?;
        let state = read(path, guide).ok()?;
        Some(
            CString::new(serde_json::to_vec(&state).ok()?)
                .ok()?
                .into_raw(),
        )
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// The path and document are valid C strings. The callback returns 1 for present,
/// 0 for permanently missing and -1 for temporary Keychain failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn iptv_device_restore(
    path: *const c_char,
    guide: bool,
    document: *const c_char,
    legacy: bool,
    check: extern "C" fn(*const c_char) -> i32,
) -> bool {
    if path.is_null() || document.is_null() {
        return false;
    }
    std::panic::catch_unwind(|| -> Result<()> {
        let path = unsafe { CStr::from_ptr(path) }
            .to_str()
            .map_err(|_| "invalidRecovery")?;
        let data = unsafe { CStr::from_ptr(document) }.to_bytes();
        let state = if legacy && !guide {
            State::Catalog1 {
                high_water: 1_i64 << 40,
                anchors: vec![],
                package: serde_json::from_slice(data).map_err(|_| "invalidRecovery")?,
                sources: vec![],
                feeds: vec![],
            }
        } else {
            serde_json::from_slice(data).map_err(|_| "invalidRecovery")?
        };
        if matches!(state, State::Guide1 { .. }) != guide {
            return Err("invalidRecovery");
        }
        restore(path, state, |key| {
            let name = CString::new(key).map_err(|_| "invalidRecovery")?;
            match check(name.as_ptr()) {
                1 => Ok(true),
                0 => Ok(false),
                _ => Err("credentialUnavailable"),
            }
        })
    })
    .is_ok_and(|r| r.is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Request, sources::SourceUpdate};
    struct Temp(std::path::PathBuf);
    impl Temp {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "iptv-{name}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }
        fn file(&self, name: &str) -> String {
            self.0.join(name).to_str().unwrap().to_owned()
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn update(revision: u64, order: &[&str]) -> SourceUpdate {
        let mut body = "#EXTM3U\n".to_owned();
        for name in order {
            body.push_str(&format!(
                "#EXTINF:-1,{name}\nhttps://example.invalid/secret/{name}\n"
            ))
        }
        serde_json::from_value(json!({"slot":1,"name":"Live","namespace":"test","kind":"m3u","credential_ref":"device-key","expected_revision":revision,"checked_at":123,"etag":"old-tag","body":body})).unwrap()
    }

    #[test]
    fn lost_catalog_relinks_only_matching_entries_and_preserves_private_configuration() {
        let temp = Temp::new("recover-main");
        let path = temp.file("main");
        let mut core = Core::open(&path).unwrap();
        core.commit_source(update(0, &["Alpha", "Beta"]), false)
            .unwrap();
        let pack=json!({"version":3,"kind":"channel","id":"mine","name":"Mine","channels":[{"id":"n","name":"News","group":"Local","match":{"channelIds":["news"]}}]}).to_string();
        let db = &core.catalog.0;
        db.execute("INSERT INTO rule_packs VALUES('mine',?,1,0)", [pack])
            .unwrap();
        db.execute_batch(
            "INSERT INTO rule_feeds VALUES(0,'mine','rule-key',24,45,7,'etag',NULL);
            INSERT INTO favorites VALUES('entry:2');
            INSERT INTO personal_groups VALUES('group');
            INSERT INTO group_members VALUES('group','entry:2');
            INSERT INTO preferences VALUES('last_channel','entry:2');
            INSERT INTO programme_corrections VALUES(1,'entry:2','title','target');
            INSERT INTO featured_programmes VALUES(1,'Match','Sports');
            INSERT INTO programme_categories VALUES('target','Sports');",
        )
        .unwrap();
        let portable = core.create_backup(1, true).unwrap()["backup_document"]
            .as_str()
            .unwrap()
            .to_owned();
        assert!(!portable.contains("device-key") && !portable.contains("rule-key"));
        let state = read(&path, false).unwrap();
        let bytes = serde_json::to_string(&state).unwrap();
        assert!(!bytes.contains("example.invalid") && !bytes.contains("old-tag"));
        assert!(core.preview_backup(&bytes, vec![]).is_err());
        let dest = temp.file("restored");
        restore(&dest, state, |ref_id| Ok(ref_id == "device-key")).unwrap();
        let mut restored = Core::open(&dest).unwrap();
        assert!(restored.channels.is_empty());
        let sub = restored.catalog.subscription(1).unwrap().unwrap();
        assert_eq!((sub.last_success, sub.revision, sub.etag), (0, 1, None));
        assert_eq!(
            restored.create_backup(1, true).unwrap()["backup_document"],
            portable
        );
        assert_eq!(
            restored
                .catalog
                .0
                .query_row(
                    "SELECT revision FROM rule_feeds WHERE credential='rule-key' AND hours=24",
                    [],
                    |r| r.get::<_, u64>(0)
                )
                .unwrap(),
            7
        );
        assert_eq!(
            restored
                .request(Request::RefreshPlan {
                    now: 200000,
                    browsing: false,
                    busy: false
                })
                .unwrap()["refresh_plan"]["sources"][0]["slot"],
            1
        );
        let dest2 = temp.file("second");
        restore(&dest2, read(&dest, false).unwrap(), |_| Ok(true)).unwrap();
        let mut again = Core::open(&dest2).unwrap();
        let reply = again
            .commit_source(update(1, &["Gamma", "Alpha", "Beta"]), false)
            .unwrap();
        assert_eq!(reply["personal"]["favorites"], json!(["entry:2"]));
        assert_eq!(
            again
                .channels
                .iter()
                .find(|c| c.id == "entry:2")
                .unwrap()
                .name,
            "Beta"
        );
        assert_eq!(
            again.create_backup(1, true).unwrap()["backup_document"],
            portable
        );
        assert!(restore(&dest2, read(&path, false).unwrap(), |_| Ok(true)).is_err());
    }

    #[test]
    fn unavailable_credentials_abort_but_missing_credentials_remain_pending() {
        let dir = Temp::new("recover-key");
        let path = dir.file("main");
        Core::open(&path)
            .unwrap()
            .commit_source(update(0, &["Alpha"]), false)
            .unwrap();
        assert_eq!(
            restore(&dir.file("locked"), read(&path, false).unwrap(), |_| Err(
                "locked"
            )),
            Err("locked")
        );
        let dest = dir.file("missing");
        restore(&dest, read(&path, false).unwrap(), |_| Ok(false)).unwrap();
        let core = Core::open(&dest).unwrap();
        assert!(core.catalog.subscription(1).unwrap().is_none());
        assert_eq!(core.snapshot().unwrap()["sources"][0]["kind"], "m3u");
        assert!(core.snapshot().unwrap()["sources"][0]["last_success"].is_null());
    }

    #[test]
    fn lost_guide_reloads_enabled_empty_feeds_and_retains_bindings() {
        let temp = Temp::new("recover-guide");
        let path = temp.file("guide");
        let old = GuideStore::open(&path).unwrap();
        old.0.execute_batch("INSERT INTO feeds VALUES (1,'One','test','guide-key',3,10,0),(2,'Two','test','other',4,5,0),(3,'Three','test','manual',1,5,0);
          INSERT INTO guide_policy VALUES (1,1,1),(2,0,0),(3,1,2);
          INSERT INTO guide_offsets VALUES(1,-480);
          INSERT INTO guide_checks(feed,automatic,checked,etag) VALUES(1,1,100,'old'),(2,1,101,NULL),(3,0,102,NULL);
          INSERT INTO bindings VALUES('entry:2',1,'b'); INSERT INTO stations VALUES(1,'b','Station');").unwrap();
        let dest = temp.file("new");
        restore(&dest, read(&path, true).unwrap(), |_| unreachable!()).unwrap();
        let db = GuideStore::open(&dest).unwrap();
        let access = db.access(1).unwrap().unwrap();
        assert_eq!(access.credential_ref, "guide-key");
        assert_eq!(access.feed.offset_minutes, -480);
        assert_eq!(
            (access.feed.airings, access.feed.revision, access.etag),
            (0, 3, None)
        );
        assert_eq!(db.feeds().unwrap()[0].id, 2);
        assert_eq!(db.due(&[], 200, None).unwrap(), vec![1]);
        assert_eq!(
            db.0.query_row(
                "SELECT station FROM bindings WHERE anchor='entry:2'",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            "b"
        );
    }
}
