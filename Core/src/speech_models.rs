//! Shared speech recognition model catalog and platform/RAM/language planner.
//! Covers both on-device runtimes (CoreML ANE, GGUF, ONNX, Whisper) and
//! remote ASR APIs (LAN llama-server, OpenAI audio, DashScope Qwen3-ASR).
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::LazyLock;

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct ModelSpec {
    pub id: String,
    pub name: String,
    pub execution: String,
    pub backend: String,
    pub platforms: Vec<String>,
    pub min_ram_gb: u32,
    pub min_ram_with_local_nmt_gb: u32,
    pub size_mb: u32,
    pub languages: Vec<String>,
    pub supports_auto_language: bool,
    pub streaming: bool,
    pub window_min_ms: u32,
    pub window_max_ms: u32,
    pub priority: u32,
}

#[derive(Deserialize)]
struct CatalogFile {
    schema_version: u32,
    models: Vec<ModelSpec>,
}

static CATALOG: LazyLock<CatalogFile> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../Speech/SpeechModels.json"))
        .expect("embedded speech model catalog")
});

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
pub(crate) enum Command {
    Catalog {
        platform: String,
        ram_gb: u32,
        #[serde(default)]
        local_nmt: bool,
    },
    Plan {
        platform: String,
        ram_gb: u32,
        #[serde(default)]
        local_nmt: bool,
        #[serde(default = "default_auto")]
        language: String,
        #[serde(default)]
        remote_api_configured: bool,
        #[serde(default)]
        remote_api_id: Option<String>,
        #[serde(default)]
        preferred_id: Option<String>,
        // Playback supplies only configured, installed and linked candidates.
        #[serde(default)]
        available_ids: Option<Vec<String>>,
    },
}

fn default_auto() -> String {
    "auto".to_owned()
}

fn normalized_lang(lang: &str) -> String {
    let base = crate::language_tags::language_base(lang).to_ascii_lowercase();
    if base.is_empty() || base == "und" {
        "auto".to_owned()
    } else {
        base
    }
}

fn availability(spec: &ModelSpec, platform: &str, ram_gb: u32, local_nmt: bool) -> &'static str {
    if !spec
        .platforms
        .iter()
        .any(|p| p.eq_ignore_ascii_case(platform))
    {
        return "unsupported_platform";
    }
    if spec.execution == "remote_api" {
        return "ready";
    }
    if ram_gb < spec.min_ram_gb {
        return "low_ram";
    }
    if local_nmt && ram_gb < spec.min_ram_with_local_nmt_gb {
        return "requires_cloud_nmt";
    }
    "ready"
}

fn supports_language(spec: &ModelSpec, lang: &str) -> bool {
    if lang == "auto" {
        return spec.supports_auto_language
            && spec.languages.iter().any(|l| l == "zh")
            && spec.languages.iter().any(|l| l == "en");
    }
    spec.languages.iter().any(|l| l == lang)
}

pub(crate) fn apply(cmd: Command) -> Result<Value, &'static str> {
    match cmd {
        Command::Catalog {
            platform,
            ram_gb,
            local_nmt,
        } => {
            let platform = platform.to_ascii_lowercase();
            let items: Vec<Value> = CATALOG
                .models
                .iter()
                .filter(|m| m.platforms.iter().any(|p| p == &platform))
                .map(|m| {
                    let status = availability(m, &platform, ram_gb, local_nmt);
                    json!({
                        "id": m.id,
                        "name": m.name,
                        "execution": m.execution,
                        "backend": m.backend,
                        "min_ram_gb": m.min_ram_gb,
                        "min_ram_with_local_nmt_gb": m.min_ram_with_local_nmt_gb,
                        "size_mb": m.size_mb,
                        "languages": m.languages,
                        "supports_auto_language": m.supports_auto_language,
                        "streaming": m.streaming,
                        "window_min_ms": m.window_min_ms,
                        "window_max_ms": m.window_max_ms,
                        "status": status,
                    })
                })
                .collect();
            Ok(json!({
                "schema_version": CATALOG.schema_version,
                "models": items,
            }))
        }
        Command::Plan {
            platform,
            ram_gb,
            local_nmt,
            language,
            remote_api_configured,
            remote_api_id,
            preferred_id,
            available_ids,
        } => {
            let platform = platform.to_ascii_lowercase();
            let lang = normalized_lang(&language);
            let runnable = |m: &ModelSpec, enforce_ram: bool| -> bool {
                if available_ids
                    .as_ref()
                    .is_some_and(|ids| !ids.contains(&m.id))
                {
                    return false;
                }
                if !m
                    .platforms
                    .iter()
                    .any(|p| p.eq_ignore_ascii_case(&platform))
                {
                    return false;
                }
                if enforce_ram && availability(m, &platform, ram_gb, local_nmt) != "ready" {
                    return false;
                }
                if m.execution == "remote_api" {
                    if !remote_api_configured {
                        return false;
                    }
                    if let Some(ref api_id) = remote_api_id
                        && !api_id.is_empty()
                        && &m.id != api_id
                    {
                        return false;
                    }
                }
                supports_language(m, &lang)
            };

            // Honor an explicit user choice as long as the model is installed
            // and supports the platform/language; RAM metadata is advisory only.
            if let Some(ref pref) = preferred_id
                && !pref.is_empty()
                && pref != "auto"
                && let Some(spec) = CATALOG
                    .models
                    .iter()
                    .find(|m| &m.id == pref && runnable(m, false))
            {
                return Ok(plan_json(spec, "preferred"));
            }

            let selected = CATALOG
                .models
                .iter()
                .filter(|m| runnable(m, true))
                .max_by_key(|m| {
                    let mut score = m.priority;
                    // On 4-core / 4GB Android TV, prefer remote API when configured,
                    // or language-specialized lightweight ONNX over heavy auto models.
                    if platform == "android" && ram_gb <= 4 && m.execution == "remote_api" {
                        score += 20;
                    }
                    if lang != "auto"
                        && m.id == "parakeet_tdt_v3_onnx"
                        && platform == "android"
                        && ram_gb <= 4
                    {
                        score += 10;
                    }
                    score
                })
                .ok_or("noCompatibleSpeechModel")?;
            Ok(plan_json(selected, "auto"))
        }
    }
}

fn plan_json(spec: &ModelSpec, reason: &str) -> Value {
    json!({
        "id": spec.id,
        "speech_route": spec.id,
        "name": spec.name,
        "execution": spec.execution,
        "backend": spec.backend,
        "streaming": spec.streaming,
        "window_min_ms": spec.window_min_ms,
        "window_max_ms": spec.window_max_ms,
        "reason": reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apple_tv_4gb_vs_8gb_ram_gating() {
        let cat4 = apply(Command::Catalog {
            platform: "tvos".into(),
            ram_gb: 4,
            local_nmt: true,
        })
        .unwrap();
        let models4 = cat4["models"].as_array().unwrap();
        let nano4 = models4
            .iter()
            .find(|m| m["id"] == "cohere_nano_coreml")
            .unwrap();
        let qwen4 = models4
            .iter()
            .find(|m| m["id"] == "qwen3_asr_06b_q8_gguf")
            .unwrap();
        let cohere2b_4 = models4
            .iter()
            .find(|m| m["id"] == "cohere_2b_coreml")
            .unwrap();
        assert_eq!(nano4["status"], "ready");
        assert_eq!(qwen4["status"], "ready");
        assert_eq!(cohere2b_4["status"], "low_ram");

        let cat8 = apply(Command::Catalog {
            platform: "tvos".into(),
            ram_gb: 8,
            local_nmt: true,
        })
        .unwrap();
        let models8 = cat8["models"].as_array().unwrap();
        let qwen8 = models8
            .iter()
            .find(|m| m["id"] == "qwen3_asr_17b_q8_gguf")
            .unwrap();
        let cohere2b_8 = models8
            .iter()
            .find(|m| m["id"] == "cohere_2b_coreml")
            .unwrap();
        assert_eq!(qwen8["status"], "ready");
        assert_eq!(cohere2b_8["status"], "ready");

        let plan8 = apply(Command::Plan {
            platform: "tvos".into(),
            ram_gb: 8,
            local_nmt: true,
            language: "auto".into(),
            remote_api_configured: false,
            remote_api_id: None,
            preferred_id: None,
            available_ids: None,
        })
        .unwrap();
        assert_eq!(plan8["id"], "cohere_2b_coreml");

        let plan4 = apply(Command::Plan {
            platform: "tvos".into(),
            ram_gb: 4,
            local_nmt: true,
            language: "auto".into(),
            remote_api_configured: false,
            remote_api_id: None,
            preferred_id: None,
            available_ids: None,
        })
        .unwrap();
        assert_eq!(plan4["id"], "cohere_nano_coreml");
        assert_eq!(plan4["window_min_ms"], 1600);
        assert_eq!(plan4["window_max_ms"], 3200);
    }

    #[test]
    fn android_tv_4gb_prefers_remote_api_or_parakeet_and_6gb_unlocks_rumble() {
        let with_api = apply(Command::Plan {
            platform: "android".into(),
            ram_gb: 4,
            local_nmt: false,
            language: "auto".into(),
            remote_api_configured: true,
            remote_api_id: Some("remote_openai_audio".into()),
            preferred_id: None,
            available_ids: None,
        })
        .unwrap();
        assert_eq!(with_api["id"], "remote_openai_audio");

        let en_local = apply(Command::Plan {
            platform: "android".into(),
            ram_gb: 4,
            local_nmt: true,
            language: "en".into(),
            remote_api_configured: false,
            remote_api_id: None,
            preferred_id: None,
            available_ids: None,
        })
        .unwrap();
        assert_eq!(en_local["id"], "parakeet_tdt_v3_onnx");

        let high_ram = apply(Command::Plan {
            platform: "android".into(),
            ram_gb: 8,
            local_nmt: true,
            language: "auto".into(),
            remote_api_configured: false,
            remote_api_id: None,
            preferred_id: None,
            available_ids: None,
        })
        .unwrap();
        assert_eq!(high_ram["id"], "qwen3_asr_17b_q8_gguf");
    }

    #[test]
    fn explicit_preferred_model_is_honored_even_below_advisory_ram() {
        let route =
            |language: &str, local: bool| {
                apply(serde_json::from_value(json!({
                "action":"plan", "platform":"android", "ram_gb":4,
                "language": language, "local_nmt":local,
                "preferred_id":"qwen3_asr_17b_q8_gguf",
                "available_ids":["qwen3_asr_17b_q8_gguf","parakeet_tdt_v3_onnx","whisper_base"]
            })).unwrap()).unwrap()["speech_route"].clone()
            };
        assert_eq!(route("auto", true), "qwen3_asr_17b_q8_gguf");
        assert_eq!(route("es", true), "qwen3_asr_17b_q8_gguf");
        assert_eq!(route("ja", false), "qwen3_asr_17b_q8_gguf");
    }
}
