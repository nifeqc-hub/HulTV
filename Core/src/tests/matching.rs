use super::*;
use serde_json::json;

const TITLE: &str = "CCTV新闻联播";

fn fixture(spec: &[(&str, &str, &str, &str)]) -> (Editorial, Subject) {
    let catalog = Catalog::open(":memory:").unwrap();
    let programmes: Vec<_> = spec
        .iter()
        .map(|(id, name, field, mode)| {
            let mut m = serde_json::Map::new();
            m.insert((*mode).to_owned(), json!([name]));
            if *field != "title" {
                m.insert("fields".to_owned(), json!([field]));
            }
            json!({
                "id": id, "name": name, "category": "news", "match": m
            })
        })
        .collect();
    let pack = json!({"version":3,"kind":"programme","id":"test","name":"Test","contentVersion":"r1",
        "categories":[{"id":"news","path":["News"]}], "programmes":programmes});
    catalog
        .install_programme_pack(&programme_rules::parse(&pack.to_string()).unwrap())
        .unwrap();
    (
        Editorial::read(&catalog).unwrap(),
        Subject {
            slot: 1,
            anchor: "a".into(),
            title: programme_rules::title_key(TITLE),
        },
    )
}

#[test]
fn manual_corrections_stay_source_specific_and_user_hits_skip_builtin() {
    let (mut ed, first) = fixture(&[
        ("news", TITLE, "title", "exact"),
        ("other", "Other", "title", "exact"),
    ]);
    let second = Subject {
        slot: 2,
        ..first.clone()
    };
    ed.corrections
        .insert(second.clone(), "programme:test/other".into());
    let mut batch = ed.batch();
    let row = batch.prepare(TITLE, "", "");
    assert_eq!(row.target_id(&second, ""), Some("programme:test/other"));
    assert!(row.title.automatic.get().is_none());
    assert_eq!(row.target_id(&first, ""), Some("programme:test/news"));
    let next = batch.prepare(TITLE, "different", "different");
    assert!(matches!(next.title.automatic.get(), Some(Some(_))));
    assert!(matches!(next.matched(&second, ""), Some((_, true))));
    assert_eq!(next.target_id(&first, ""), Some("programme:test/news"));
    assert!(next.title.builtin.get().is_none());
}

#[test]
fn context_rules_override_cached_builtin_per_airing_and_origin() {
    let (ed, subject) = fixture(&[
        ("sub", "Silver", "subtitle", "prefix"),
        ("desc", "Report", "description", "contains"),
        ("channel", "Alpha", "channelOriginalName", "exact"),
    ]);
    let mut batch = ed.batch();
    let row = batch.prepare(TITLE, "", "");
    let id = row.target_id(&subject, "beta").unwrap();
    assert!(crate::builtin::is_programme(id));
    assert_eq!(
        row.target_id(&subject, "alpha"),
        Some("programme:test/channel")
    );
    assert_eq!(row.target_id(&subject, "beta"), Some(id));
    let next = batch.prepare(TITLE, "Ｓilver cup", "");
    assert!(matches!(next.title.builtin.get(), Some(Some(_))));
    assert_eq!(next.target_id(&subject, "beta"), Some("programme:test/sub"));
    let next = batch.prepare(TITLE, "", "Local REPORT today");
    assert_eq!(
        next.target_id(&subject, "beta"),
        Some("programme:test/desc")
    );
    assert!(next.title.automatic.get().is_none());
}

#[test]
fn negative_hits_are_reused_and_long_titles_bypass_the_cache() {
    let (ed, subject) = fixture(&[("other", "Other", "title", "exact")]);
    let mut batch = ed.batch();
    assert!(
        batch
            .prepare(TITLE, "", "")
            .target_id(&subject, "")
            .is_some()
    );
    let raw = "Unlisted programme";
    let subject = Subject {
        title: programme_rules::title_key(raw),
        ..subject
    };
    assert!(batch.prepare(raw, "", "").target_id(&subject, "").is_none());
    let row = batch.prepare(raw, "", "");
    assert!(matches!(row.title.automatic.get(), Some(None)));
    assert!(matches!(row.title.builtin.get(), Some(None)));
    for i in 0..1000 {
        batch.prepare(&format!("Title {i}"), "", "");
        assert!(batch.titles.len() <= 128);
    }
    let long = "x".repeat(4096);
    assert_eq!(batch.prepare(&long, "", "").key(), long);
    assert!(!batch.titles.contains_key(long.as_str()));
    batch.prepare(raw, "", "");
    assert!(batch.scratch.is_none());
    assert!(
        batch
            .titles
            .iter()
            .map(|(raw, t)| raw.len() + t.folded.capacity() + t.key.capacity())
            .sum::<usize>()
            <= 64 * 1024
    );
}
