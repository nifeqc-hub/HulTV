pub(crate) fn language_base(tag: &str) -> &str {
    tag.split(['-', '_']).next().unwrap_or_default()
}

pub(crate) fn language_alias(tag: &str) -> String {
    let code = language_base(tag).to_ascii_lowercase();
    match code.as_str() {
        "eng" => "en".into(),
        "chi" | "zho" => "zh".into(),
        "jpn" => "ja".into(),
        "spa" => "es".into(),
        "ita" => "it".into(),
        "fra" | "fre" => "fr".into(),
        "deu" | "ger" => "de".into(),
        "kor" => "ko".into(),
        _ => code,
    }
}

#[test]
fn tag_aliases_and_explicit_chinese_scripts() {
    assert_eq!(language_alias("ZHO_tw"), "zh");
    assert_eq!(language_alias("jpn"), "ja");
    assert!(traditional_chinese("zh_HK"));
    assert!(!traditional_chinese("zh-Hans-HK"));
    assert!(!traditional_chinese("zh-x-tw"));
}

pub(crate) fn traditional_chinese(tag: &str) -> bool {
    let mut traditional_region = false;
    for subtag in tag.split(['-', '_']).skip(1) {
        if subtag.len() == 1 {
            break;
        }
        if subtag.eq_ignore_ascii_case("hant") {
            return true;
        }
        if subtag.eq_ignore_ascii_case("hans") {
            return false;
        }
        traditional_region |= ["tw", "hk", "mo"]
            .iter()
            .any(|region| subtag.eq_ignore_ascii_case(region));
    }
    traditional_region
}
