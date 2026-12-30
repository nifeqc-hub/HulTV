use super::*;
use crate::translation::{Command, TextSession};

fn run(session: &mut TextSession, mut fields: Value) -> Result<Value> {
    fields["action"] = json!("cloud");
    session.apply(serde_json::from_value::<Command>(fields).unwrap())
}

#[test]
fn local_caption_instructions_keep_the_line_separate() {
    for (profile, source, line, expected) in [
        ("offline-hymt", "ja", "政府によりますと", "日语新闻"),
        ("offline-hymt", "ja", "おはようございます", "日语电视字幕"),
        ("offline-hymt", "en", "Good morning", "英语电视字幕"),
        ("offline", "ja", "政府によりますと", "文本"),
    ] {
        let reply = run(
            &mut TextSession::default(),
            json!({
                "op":"instruction", "choice":profile,"source":source,
                "target":"zh-Hans","text":line
            }),
        )
        .unwrap();
        let prompt = reply["service_text"].as_str().unwrap();
        assert!(prompt.contains(expected));
        assert!(!prompt.contains(line));
        assert!(reply.get("service_body").is_none());
    }
    let reply = run(
        &mut TextSession::default(),
        json!({
            "op":"instruction","choice":"offline-hymt","source":"ja",
            "target":"zh-Hans","text":"約4万3000人"
        }),
    )
    .unwrap();
    assert_eq!(reply["service_body"], "約43000人");
}

#[test]
fn speech_paraphrases_are_local_and_pair_specific() {
    for (profile, target, context, changed) in [
        ("offline-hymt", "zh-Hant", json!([]), true),
        ("offline", "zh-Hans", json!([]), false),
        ("offline-hymt", "ja", json!([]), false),
        ("offline-hymt", "zh-Hans", json!(["Earlier"]), false),
    ] {
        let reply = run(
            &mut TextSession::default(),
            json!({
                "op":"instruction", "choice":profile, "source":"en", "target":target,
                "text":"She called out of the blue.", "context":context
            }),
        )
        .unwrap();
        assert_eq!(
            reply["service_body"].as_str(),
            changed.then_some("She called unexpectedly.")
        );
    }
}

#[test]
fn local_caption_continuation_keeps_previous_line_out_of_prompt() {
    let reply = run(&mut TextSession::default(), json!({
        "op":"instruction", "choice":"offline-hymt", "source":"en",
        "target":"zh-Hans", "text":"Know that I won't see him.", "previous_caption":"So I agreed, I"
    })).unwrap();
    assert_eq!(reply["service_body"], "I know that I won't see him.");
    assert!(
        !reply["service_text"]
            .as_str()
            .unwrap()
            .contains("So I agreed")
    );
}

#[test]
fn offline_hymt_injects_readonly_previous_context_selectively() {
    let mut session = TextSession::default();
    // 1. Unfinished previous sentence -> inject compact read-only context.
    let unfinished = run(
        &mut session,
        json!({
            "op":"instruction", "choice":"offline-hymt", "source":"en", "target":"zh-Hans",
            "text":"the policy starts tomorrow.", "previous_caption":"The mayor announced that"
        }),
    )
    .unwrap();
    let p1 = unfinished["service_text"].as_str().unwrap();
    assert!(
        p1.contains("上文（仅作参考，勿翻译）：The mayor announced that"),
        "{p1}"
    );
    assert!(p1.contains("只需要输出当前句译文"), "{p1}");

    // 2. Finished previous + anaphoric English pronoun -> inject read-only context.
    let anaphora_en = run(&mut session, json!({
        "op":"instruction", "choice":"offline-hymt", "source":"en", "target":"zh-Hans",
        "text":"It now holds sixty thousand fans.", "previous_caption":"The stadium was rebuilt."
    })).unwrap();
    assert!(
        anaphora_en["service_text"]
            .as_str()
            .unwrap()
            .contains("The stadium was rebuilt.")
    );

    // 3. Finished previous + Japanese demonstrative -> inject read-only context.
    let anaphora_ja = run(&mut session, json!({
        "op":"instruction", "choice":"offline-hymt", "source":"ja", "target":"zh-Hans",
        "text":"その影響は来月から始まります。", "previous_caption":"新しい条例が可決されました。"
    })).unwrap();
    assert!(
        anaphora_ja["service_text"]
            .as_str()
            .unwrap()
            .contains("新しい条例が可決されました。")
    );

    // 4. Finished previous + self-contained next sentence -> zero-overhead prompt.
    let standalone = run(
        &mut session,
        json!({
            "op":"instruction", "choice":"offline-hymt", "source":"en", "target":"zh-Hans",
            "text":"Weather remains clear tonight.", "previous_caption":"The match ended in a draw."
        }),
    )
    .unwrap();
    assert!(
        !standalone["service_text"]
            .as_str()
            .unwrap()
            .contains("The match ended")
    );

    // 5. Long current sentence (>60 chars) -> skip extra context to protect latency.
    let long_cur = run(&mut session, json!({
        "op":"instruction", "choice":"offline-hymt", "source":"en", "target":"zh-Hans",
        "text":"It is a very long current sentence that already contains plenty of clear context on its own.",
        "previous_caption":"The committee met earlier."
    })).unwrap();
    assert!(
        !long_cur["service_text"]
            .as_str()
            .unwrap()
            .contains("The committee")
    );

    // 6. Long previous caption -> trimmed to trailing clause (<=64 chars) without chopping a word.
    let long_prev = "Earlier this morning the regional transport authority released a detailed schedule update for commuters";
    let trimmed = run(
        &mut session,
        json!({
            "op":"instruction", "choice":"offline-hymt", "source":"en", "target":"zh-Hans",
            "text":"and trains will run every ten minutes.",
            "previous_caption": long_prev
        }),
    )
    .unwrap();
    let prompt = trimmed["service_text"].as_str().unwrap();
    let injected = prompt
        .split_once("\n上文（仅作参考，勿翻译）：")
        .unwrap()
        .1
        .lines()
        .next()
        .unwrap();
    assert!(injected.chars().count() <= 64, "{injected}");
    assert!(injected.ends_with("update for commuters"), "{injected}");
    assert!(!injected.starts_with("nsport"), "{injected}");
}

fn vault() -> String {
    json!({
        "google":{"key":"disabled","limit":2000,"priority":1,"auto":false},
        "azure":{"key":"test-azure","priority":2,"auto":true,"limit":100},
        "baidu":{"id":"123","key":"test-baidu","priority":3,"auto":true,"limit":1000}
    })
    .to_string()
}

fn prepare(session: &mut TextSession, choice: &str, meter: &str) -> Result<Value> {
    run(
        session,
        json!({"op":"prepare","choice":choice,"meter":meter,"vault":vault(),
        "source":"eng","target":"zh-Hans","text":"Hello"}),
    )
}

#[test]
fn lingdong_youdao_reuses_the_key_and_uses_its_documented_language_codes() {
    let mut session = TextSession::default();
    let initial = run(
        &mut session,
        json!({
            "op":"save","choice":"lingdong","profile":{"key":"test-key"}
        }),
    )
    .unwrap();
    let switched = run(&mut session, json!({
        "op":"save","choice":"lingdong","vault":initial["service_vault"],"profile":{"model":"youdao"}
    })).unwrap();
    let vault = &switched["service_vault"];
    let request = |session: &mut TextSession, source, target| {
        run(
            session,
            json!({
                "op":"genericRequest","choice":"lingdong","vault":vault,
                "text":"Hello","source":source,"target":target
            }),
        )
    };
    for (source, expected) in [
        (
            "eng-US",
            json!({"text":"Hello","sourceLang":"en","targetLang":"zh-CHS","type":"4"}),
        ),
        (
            "und",
            json!({"text":"Hello","targetLang":"zh-CHS","type":"4"}),
        ),
    ] {
        let result = request(&mut session, source, "zh-Hans").unwrap();
        assert_eq!(result["service_url"], LINGDONG_URL);
        assert_eq!(
            result["service_headers"]["Authorization"],
            "Bearer test-key"
        );
        let body: Value = serde_json::from_str(result["service_body"].as_str().unwrap()).unwrap();
        assert_eq!(body, expected);
    }
    assert!(request(&mut session, "en", "zh-Hant").is_err());
    assert!(
        run(
            &mut session,
            json!({
                "op":"save","choice":"lingdong","vault":vault,"profile":{"model":"unsupported"}
            })
        )
        .is_err()
    );
}

#[test]
fn manual_never_falls_through_and_free_stays_on_its_replacement() {
    let mut session = TextSession::default();
    let mut meter = String::new();
    for index in 0..3 {
        let plan = prepare(&mut session, "free", &meter).unwrap();
        assert_eq!(plan["service_provider"], "azure");
        meter = plan["service_meter"].as_str().unwrap().into();
        assert!(!meter.contains("test-azure"));
        assert_eq!(
            serde_json::from_str::<Value>(&meter).unwrap()["used"]["azure"],
            (index + 1) * 5
        );
        assert!(
            run(
                &mut session,
                json!({"op":"result","choice":"azure","status":502})
            )
            .is_err()
        );
    }
    assert!(prepare(&mut session, "azure", &meter).is_err());
    let plan = prepare(&mut session, "free", &meter).unwrap();
    assert_eq!(plan["service_provider"], "baidu");
    assert!(!plan.to_string().contains("test-azure"));
    assert!(!plan.to_string().contains("test-baidu"));
    session.pool.health.clear();
    assert_eq!(
        prepare(&mut session, "free", &meter).unwrap()["service_provider"],
        "baidu"
    );
    assert_eq!(
        prepare(&mut session, "google", &meter).unwrap()["service_provider"],
        "google"
    );
}

#[test]
fn reserve_ten_percent_and_respect_explicit_consent() {
    let mut session = TextSession::default();
    let meter = json!({"month":DateTime::<Utc>::from(SystemTime::now()).format("%Y-%m").to_string(),"used":{"azure":85}}).to_string();
    let plan = prepare(&mut session, "free", &meter).unwrap();
    assert_eq!(plan["service_provider"], "azure");
    let next = plan["service_meter"].as_str().unwrap();
    assert_eq!(prepare(&mut session, "azure", next), Err(LIMIT));
    assert_eq!(
        prepare(&mut session, "free", next).unwrap()["service_provider"],
        "baidu"
    );
    assert!(
        run(
            &mut session,
            json!({"op":"result","choice":"baidu","status":429})
        )
        .is_err()
    );
    assert_eq!(prepare(&mut session, "free", next), Err(LIMIT));
    assert!(prepare(&mut session, "free", "broken").is_err());
}

#[test]
fn response_shapes_and_model_output_are_checked() {
    let mut session = TextSession::default();
    for (provider, body) in [
        ("baidu", json!({"trans_result":[{"dst":"你好"}]})),
        ("aliyun", json!({"Code":200,"Data":{"Translated":"你好"}})),
        ("deepl", json!({"translations":[{"text":"你好"}]})),
    ] {
        let result = run(
            &mut session,
            json!({"op":"result","choice":provider,"target":"zh-Hans",
            "status":200,"body":body.to_string()}),
        )
        .unwrap();
        assert_eq!(result["service_text"], "你好");
    }
    assert!(
        run(
            &mut session,
            json!({"op":"offlineResult","target":"zh-Hans","text":"Hello"})
        )
        .is_err()
    );
    let plan = run(
        &mut session,
        json!({"op":"save","choice":"deepl","vault":"{}",
        "profile":{"key":"pro-only","limit":1000,"priority":1}}),
    );
    assert!(plan.is_err());
}

#[test]
fn lingdong_maps_live_caption_languages_and_uses_only_its_fixed_endpoint() {
    let mut session = TextSession::default();
    let mut vault = String::new();
    for profile in [json!({"key":"test-key"}), json!({})] {
        vault = run(
            &mut session,
            json!({
                "op":"save","choice":"lingdong","vault":vault,"profile":profile
            }),
        )
        .unwrap()["service_vault"]
            .as_str()
            .unwrap()
            .into();
    }
    let request = run(
        &mut session,
        json!({
            "op":"genericRequest","choice":"lingdong","vault":vault,
            "text":"Tonight's headlines","source":"eng-US","target":"zh-Hans"
        }),
    )
    .unwrap();
    assert_eq!(request["service_url"], LINGDONG_URL);
    assert_eq!(
        request["service_headers"]["Authorization"],
        "Bearer test-key"
    );
    let body: Value = serde_json::from_str(request["service_body"].as_str().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"text":"Tonight's headlines","sourceLang":"en","targetLang":"zh-cn","type":"2"})
    );
    let request = run(
        &mut session,
        json!({
            "op":"genericRequest","choice":"lingdong","vault":vault,
            "text":"Hello","source":"und","target":"zh-Hant"
        }),
    )
    .unwrap();
    let body: Value = serde_json::from_str(request["service_body"].as_str().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"text":"Hello","targetLang":"zh-tw","type":"2"})
    );
    assert!(run(&mut session, json!({
        "op":"save","choice":"lingdong","profile":{"key":"test-key","origin":"https://example.com"}
    })).is_err());
}

#[test]
fn lingdong_decodes_translation_and_handles_api_status_without_retrying_immediately() {
    let mut session = TextSession::default();
    let config = run(
        &mut session,
        json!({
            "op":"save","choice":"lingdong","profile":{"key":"test-key"}
        }),
    )
    .unwrap();
    let vault = config["service_vault"].as_str().unwrap();
    let response = |session: &mut TextSession, code, text| {
        run(
            session,
            json!({
                "op":"genericResponse","choice":"lingdong","vault":vault,"target":"zh-Hans","retry":"9",
                "body":json!({"code":code,"data":{"translatedText":text}}).to_string()
            }),
        )
    };
    assert_eq!(
        response(&mut session, 200, "今天的新闻").unwrap()["service_text"],
        "今天的新闻"
    );
    for code in [401, 402] {
        let policy = response(&mut session, code, "ignored").unwrap();
        assert_eq!(policy["service_status"], code);
        assert_eq!(policy["service_blocked"], true);
        assert!(policy.get("service_text").is_none());
    }
    let policy = response(&mut session, 429, "ignored").unwrap();
    assert_eq!(policy["service_status"], 429);
    assert_eq!(policy["service_retry_ms"], 9000);
    assert!(response(&mut session, 500, "ignored").is_err());
}

#[test]
fn generic_json_profile_maps_request_and_nested_response_without_metering() {
    let mut session = TextSession::default();
    let saved = run(
        &mut session,
        json!({
            "op":"save","choice":"generic","profile":{
                "origin":"https://translate.example/convert?version=1",
                "key":"sample-token","auth_header":"X-API-Key",
                "text_field":"q","source_field":"from","target_field":"to",
                "result_path":"data.translations.0.text"
            }
        }),
    )
    .unwrap();
    let vault = saved["service_vault"].as_str().unwrap();
    let request = run(
        &mut session,
        json!({
            "op":"genericRequest","choice":"generic","vault":vault,
            "source":"en","target":"zh-Hant","text":"A \"quoted\" subtitle"
        }),
    )
    .unwrap();
    assert_eq!(
        request["service_url"],
        "https://translate.example/convert?version=1"
    );
    assert_eq!(request["service_headers"]["X-API-Key"], "sample-token");
    assert_eq!(request["service_meter"], Value::Null);
    assert_eq!(
        serde_json::from_str::<Value>(request["service_body"].as_str().unwrap()).unwrap(),
        json!({"q":"A \"quoted\" subtitle","from":"en","to":"zh-Hant"})
    );
    let response = run(
        &mut session,
        json!({
            "op":"genericResponse","choice":"generic","vault":vault,"target":"en",
            "body":r#"{"data":{"translations":[{"text":"A translated subtitle"}]}}"#
        }),
    )
    .unwrap();
    assert_eq!(response["service_text"], "A translated subtitle");
    assert!(run(&mut session, json!({
        "op":"genericResponse","choice":"generic","vault":vault,"target":"en","body":"{\"data\":{}}"
    })).is_err());
    let other = run(
        &mut session,
        json!({"op":"save","choice":"generic","vault":vault,
        "profile":{"origin":"https://other.example/translate"}}),
    )
    .unwrap();
    let request = run(
        &mut session,
        json!({"op":"genericRequest","choice":"generic",
        "vault":other["service_vault"],"source":"en","target":"fr","text":"Hello"}),
    )
    .unwrap();
    assert!(request["service_headers"]["Authorization"].is_null());
    assert!(request["service_headers"]["X-API-Key"].is_null());
    assert!(providers::translation_header("Ocp-Apim-Subscription-Key"));
}

#[test]
fn generic_credentials_and_mirrors_stay_in_their_own_profiles() {
    let mut session = TextSession::default();
    for profile in [
        json!({"origin":"http://translate.example/translate"}),
        json!({"origin":"https://user:password@translate.example/translate"}),
        json!({"origin":"https://translate.example/translate","key":"sample-token","auth_header":"Host"}),
        json!({"origin":"https://translate.example/translate","text_field":"source"}),
    ] {
        assert!(
            run(
                &mut session,
                json!({"op":"save","choice":"generic","profile":profile})
            )
            .is_err()
        );
    }
    let saved = run(
        &mut session,
        json!({"op":"save","choice":"speech_mirror",
        "profile":{"origin":"https://mirror.example/base.bin","model":"base"}}),
    )
    .unwrap();
    let vault = saved["service_vault"].as_str().unwrap();
    assert!(
        run(
            &mut session,
            json!({"op":"genericRequest","choice":"speech_mirror","vault":vault,
        "source":"en","target":"fr","text":"Not a translation destination"})
        )
        .is_err()
    );
    assert!(
        run(
            &mut session,
            json!({"op":"save","choice":"speech_mirror","vault":vault,
        "profile":{"origin":"https://mirror.example/custom.bin","model":"unknown"}})
        )
        .is_err()
    );
}

#[test]
fn international_ai_providers_encode_and_decode_all_three_protocols() {
    let mut session = TextSession::default();
    let all = [
        "openai",
        "gemini",
        "claude",
        "deepseek",
        "grok",
        "mistral",
        "groq",
        "openrouter",
        "qwen",
        "zhipu",
    ];
    for provider in all {
        let saved = run(
            &mut session,
            json!({
                "op": "save",
                "choice": provider,
                "profile": {"key": "sk-test-key-123"}
            }),
        )
        .unwrap();
        let vault = saved["service_vault"].as_str().unwrap();
        run(
            &mut session,
            json!({"op": "activate", "choice": provider, "vault": vault}),
        )
        .unwrap();
        let req = run(
            &mut session,
            json!({
                "op": "prepare",
                "choice": provider,
                "vault": vault,
                "source": "en",
                "target": "zh-Hans",
                "text": "Good evening everyone.",
                "context": ["Welcome back to the news."]
            }),
        )
        .unwrap();
        let url = req["service_url"].as_str().unwrap();
        assert!(url.starts_with("https://"), "{provider} url={url}");
        assert_eq!(req["service_provider"], provider);
        let reply_body = match provider {
            "gemini" => {
                assert_eq!(req["service_headers"]["x-goog-api-key"], "sk-test-key-123");
                assert!(url.contains(":generateContent"));
                r#"{"candidates":[{"content":{"parts":[{"text":"大家晚上好。"}]}}]}"#
            }
            "claude" => {
                assert_eq!(req["service_headers"]["x-api-key"], "sk-test-key-123");
                assert_eq!(req["service_headers"]["anthropic-version"], "2023-06-01");
                r#"{"content":[{"type":"text","text":"大家晚上好。"}]}"#
            }
            _ => {
                assert_eq!(
                    req["service_headers"]["Authorization"],
                    "Bearer sk-test-key-123"
                );
                r#"{"choices":[{"message":{"content":"大家晚上好。"}}]}"#
            }
        };
        let decoded = run(
            &mut session,
            json!({
                "op": "result",
                "choice": provider,
                "status": 200,
                "target": "zh-Hans",
                "body": reply_body
            }),
        )
        .unwrap();
        assert_eq!(decoded["service_text"], "大家晚上好。");
    }
}
