use super::{ALI, BAD, Input, LIMIT, LINGDONG_URL, Profile, Result, prompts::build_ai_prompt};
use crate::translation::{
    service::{Backend, Service, code, source_code},
    valid_text,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::SystemTime;

pub(super) fn allowance(name: &str) -> u64 {
    match name {
        "google" | "deepl" => 500_000,
        "azure" | "baidu" => 2_000_000,
        "aliyun" => 1_000_000,
        _ => 0,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum AiProtocol {
    OpenAi,
    Gemini,
    Claude,
}

pub(super) struct AiSpec {
    pub(super) default_url: &'static str,
    pub(super) default_model: &'static str,
    pub(super) protocol: AiProtocol,
}

pub(super) fn ai_provider(name: &str) -> Option<AiSpec> {
    Some(match name {
        "openai" => AiSpec {
            default_url: "https://api.openai.com/v1/chat/completions",
            default_model: "gpt-4o-mini",
            protocol: AiProtocol::OpenAi,
        },
        "gemini" => AiSpec {
            default_url: "https://generativelanguage.googleapis.com/v1beta/models",
            default_model: "gemini-2.5-flash-lite",
            protocol: AiProtocol::Gemini,
        },
        "claude" => AiSpec {
            default_url: "https://api.anthropic.com/v1/messages",
            default_model: "claude-haiku-4-5",
            protocol: AiProtocol::Claude,
        },
        "deepseek" => AiSpec {
            default_url: "https://api.deepseek.com/chat/completions",
            default_model: "deepseek-chat",
            protocol: AiProtocol::OpenAi,
        },
        "grok" => AiSpec {
            default_url: "https://api.x.ai/v1/chat/completions",
            default_model: "grok-3-mini",
            protocol: AiProtocol::OpenAi,
        },
        "mistral" => AiSpec {
            default_url: "https://api.mistral.ai/v1/chat/completions",
            default_model: "mistral-small-latest",
            protocol: AiProtocol::OpenAi,
        },
        "groq" => AiSpec {
            default_url: "https://api.groq.com/openai/v1/chat/completions",
            default_model: "llama-3.3-70b-versatile",
            protocol: AiProtocol::OpenAi,
        },
        "openrouter" => AiSpec {
            default_url: "https://openrouter.ai/api/v1/chat/completions",
            default_model: "openai/gpt-4o-mini",
            protocol: AiProtocol::OpenAi,
        },
        "qwen" => AiSpec {
            default_url: "https://dashscope.aliyuncs.com/compatible-mode/v1/chat/completions",
            default_model: "qwen-turbo",
            protocol: AiProtocol::OpenAi,
        },
        "zhipu" => AiSpec {
            default_url: "https://open.bigmodel.cn/api/paas/v4/chat/completions",
            default_model: "glm-4-flash",
            protocol: AiProtocol::OpenAi,
        },
        _ => return None,
    })
}

fn valid_ai_model(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/' | b':'))
}

pub(super) fn random<const N: usize>() -> Result<[u8; N]> {
    let mut buf = [0; N];
    getrandom::fill(&mut buf).map_err(|_| BAD)?;
    Ok(buf)
}

fn visible(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && s.bytes().all(|x| (33..=126).contains(&x))
}

fn ident(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|x| x.is_ascii_alphanumeric() || x == b'-')
}

pub(super) fn configured_https(value: &str) -> Result<String> {
    if value.len() > 1536
        || !(value.starts_with("https://") || value.starts_with("http://"))
        || value.contains(['@', '\\', '#'])
        || value.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(BAD);
    }
    let url = url::Url::parse(value).map_err(|_| BAD)?;
    let local_http = url.scheme() == "http"
        && url
            .host_str()
            .is_some_and(super::super::service::is_lan_host);
    if !(url.scheme() == "https" || local_http)
        || !url.has_host()
        || url.port() == Some(0)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(BAD);
    }
    Ok(url.into())
}

fn json_field(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn response_path(s: &str) -> bool {
    s.len() <= 256 && s.split('.').count() <= 8 && s.split('.').all(json_field)
}

pub(super) fn translation_header(s: &str) -> bool {
    let name = s.to_ascii_lowercase();
    // A credential header must not control routing, body framing, cookies or redirects.
    json_field(s)
        && !matches!(
            name.as_str(),
            "host"
                | "authorization"
                | "content-type"
                | "content-length"
                | "transfer-encoding"
                | "content-encoding"
                | "connection"
                | "keep-alive"
                | "upgrade"
                | "expect"
                | "te"
                | "trailer"
                | "cookie"
                | "set-cookie"
                | "location"
                | "origin"
                | "referer"
                | "forwarded"
        )
        && !["proxy-", "sec-", "x-forwarded-", "x-http-method"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

fn generic_fields(p: &Profile) -> [&str; 3] {
    [
        (&p.text_field, "text"),
        (&p.source_field, "source"),
        (&p.target_field, "target"),
    ]
    .map(|(field, default)| {
        if field.is_empty() {
            default
        } else {
            field.as_str()
        }
    })
}

pub(super) fn validate(name: &str, p: &Profile) -> Result<()> {
    if name == "lingdong" {
        LingdongEngine::from_model(&p.model)?;
        if !visible(&p.key)
            || p.auto
            || p.limit != 0
            || p.priority != 0
            || [
                &p.id,
                &p.region,
                &p.origin,
                &p.text_field,
                &p.source_field,
                &p.target_field,
                &p.result_path,
                &p.auth_header,
            ]
            .iter()
            .any(|field| !field.is_empty())
        {
            return Err(BAD);
        }
        return Ok(());
    }
    if matches!(name, "generic" | "speech_mirror") {
        configured_https(&p.origin)?;
        if p.auto || p.limit != 0 || p.priority != 0 || !p.id.is_empty() || !p.region.is_empty() {
            return Err(BAD);
        }
        if name == "speech_mirror" {
            if !matches!(p.model.as_str(), "tiny" | "base" | "small" | "turbo")
                || !p.key.is_empty()
                || !p.auth_header.is_empty()
                || [
                    &p.text_field,
                    &p.source_field,
                    &p.target_field,
                    &p.result_path,
                ]
                .iter()
                .any(|s| !s.is_empty())
            {
                return Err(BAD);
            }
        } else {
            let [text, source, target] = generic_fields(p);
            if ![text, source, target].into_iter().all(json_field)
                || text == source
                || text == target
                || source == target
                || !p.model.is_empty()
                || (!p.key.is_empty() && !visible(&p.key))
                || (!p.auth_header.is_empty()
                    && (p.key.is_empty() || !translation_header(&p.auth_header)))
                || (!p.result_path.is_empty() && !response_path(&p.result_path))
            {
                return Err(BAD);
            }
        }
        return Ok(());
    }
    if ai_provider(name).is_some() {
        if !visible(&p.key)
            || p.auto
            || p.limit != 0
            || p.priority != 0
            || !p.id.is_empty()
            || !p.region.is_empty()
            || (!p.model.is_empty() && !valid_ai_model(&p.model))
            || [
                &p.text_field,
                &p.source_field,
                &p.target_field,
                &p.result_path,
                &p.auth_header,
            ]
            .iter()
            .any(|s| !s.is_empty())
        {
            return Err(BAD);
        }
        if !p.origin.is_empty() {
            configured_https(&p.origin)?;
        }
        return Ok(());
    }
    if matches!(name, "libre" | "deeplx" | "chat" | "hunyuan") {
        if p.model.is_empty() != matches!(name, "libre" | "deeplx")
            || !p.key.is_empty()
            || p.auto
            || !p.id.is_empty()
            || !p.region.is_empty()
        {
            return Err(BAD);
        }
        Service::Connect {
            backend: match name {
                "hunyuan" => Backend::Hunyuan,
                "deeplx" => Backend::Deeplx,
                _ => Backend::Custom,
            },
            origin: p.origin.clone(),
            model: p.model.clone(),
        }
        .run()?;
        return Ok(());
    }
    let max = allowance(name);
    if max == 0
        || !visible(&p.key)
        || !p.model.is_empty()
        || !p.origin.is_empty()
        || !(1..=99).contains(&p.priority)
        || p.limit == 0
        || p.limit > max
        || (name == "deepl" && !p.key.ends_with(":fx"))
        || (if matches!(name, "aliyun" | "baidu") {
            !ident(&p.id)
        } else {
            !p.id.is_empty()
        })
        || (!p.region.is_empty() && (name != "azure" || !ident(&p.region)))
    {
        return Err(BAD);
    }
    Ok(())
}

enum LingdongEngine {
    Google,
    Youdao,
}

impl LingdongEngine {
    fn from_model(model: &str) -> Result<Self> {
        match model {
            "" | "google" => Ok(Self::Google),
            "youdao" => Ok(Self::Youdao),
            _ => Err(BAD),
        }
    }

    fn type_id(&self) -> &'static str {
        match self {
            Self::Google => "2",
            Self::Youdao => "4",
        }
    }

    fn language(&self, tag: &str) -> Result<Option<String>> {
        if !crate::translation::valid_language(tag) {
            return Err(BAD);
        }
        let language = crate::language_tags::language_alias(tag);
        let traditional = crate::language_tags::traditional_chinese(tag);
        match (self, language.as_str()) {
            (_, "auto" | "und") => Ok(None),
            (Self::Google, "zh") => Ok(Some(if traditional { "zh-tw" } else { "zh-cn" }.into())),
            (Self::Google, _) => Ok(Some(language)),
            (Self::Youdao, "zh") if !traditional => Ok(Some("zh-CHS".into())),
            (
                Self::Youdao,
                "en" | "fr" | "de" | "es" | "id" | "it" | "ja" | "ko" | "nl" | "pt" | "ru" | "vi"
                | "th" | "ar",
            ) => Ok(Some(language)),
            (Self::Youdao, _) => Err(BAD),
        }
    }
}

pub(super) fn lingdong_request(p: &Profile, i: &Input) -> Result<Value> {
    if !valid_text(&i.text) {
        return Err(BAD);
    }
    let engine = LingdongEngine::from_model(&p.model)?;
    let target = engine.language(&i.target)?.ok_or(BAD)?;
    let mut body = json!({"text": i.text, "targetLang": target, "type": engine.type_id()});
    if let Some(source) = engine.language(&i.source)? {
        body["sourceLang"] = json!(source);
    }
    Ok(json!({
        "service_url": LINGDONG_URL,
        "service_headers": {
            "Content-Type": "application/json",
            "Authorization": format!("Bearer {}", p.key)
        },
        "service_body": body.to_string()
    }))
}

pub(super) fn lingdong_response(i: &Input) -> Result<Value> {
    if i.body.len() > 16384 {
        return Err(BAD);
    }
    let data: Value = serde_json::from_str(&i.body).map_err(|_| BAD)?;
    match data["code"].as_u64() {
        Some(200) => checked(
            data["data"]["translatedText"].as_str().ok_or(BAD)?,
            &i.target,
        ),
        Some(status @ (401 | 402 | 403 | 429 | 503)) => {
            let mut policy = crate::translation::service::response_policy(
                status as u16,
                (!i.retry.is_empty()).then_some(i.retry.as_str()),
            );
            policy["service_status"] = json!(status);
            Ok(policy)
        }
        _ => Err(BAD),
    }
}

pub(super) fn generic_request(p: &Profile, i: &Input) -> Result<Value> {
    if !valid_text(&i.text)
        || !crate::translation::valid_language(&i.source)
        || !crate::translation::valid_language(&i.target)
    {
        return Err(BAD);
    }
    let [text, source, target] = generic_fields(p);
    let mut body = serde_json::Map::new();
    body.insert(text.to_owned(), json!(i.text));
    body.insert(source.to_owned(), json!(i.source));
    body.insert(target.to_owned(), json!(i.target));
    let mut headers = json!({"Content-Type": "application/json"});
    if !p.auth_header.is_empty() {
        headers[p.auth_header.as_str()] = json!(p.key);
    } else if !p.key.is_empty() {
        headers["Authorization"] = json!(format!("Bearer {}", p.key));
    }
    Ok(json!({
        "service_url": configured_https(&p.origin)?,
        "service_headers": headers,
        "service_body": Value::Object(body).to_string()
    }))
}

pub(super) fn generic_response(p: &Profile, i: &Input) -> Result<Value> {
    if i.body.len() > 16384 {
        return Err(BAD);
    }
    let data: Value = serde_json::from_str(&i.body).map_err(|_| BAD)?;
    let path = if p.result_path.is_empty() {
        "translation"
    } else {
        p.result_path.as_str()
    };
    let value = path.split('.').try_fold(&data, |value, segment| {
        if value.is_array() {
            value
                .get(segment.parse::<usize>().map_err(|_| BAD)?)
                .ok_or(BAD)
        } else {
            value.get(segment).ok_or(BAD)
        }
    })?;
    checked(value.as_str().ok_or(BAD)?, &i.target)
}

fn form(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields.iter().copied())
        .finish()
}

fn baidu(lang: &str, tag: &str) -> &'static str {
    match lang {
        "zh" if crate::language_tags::traditional_chinese(tag) => "cht",
        "zh" => "zh",
        "ja" => "jp",
        "ko" => "kor",
        "fr" => "fra",
        "es" => "spa",
        "de" => "de",
        "it" => "it",
        _ => "en",
    }
}

pub(super) fn encode_ai(name: &str, spec: AiSpec, p: &Profile, i: &Input) -> Result<Value> {
    let src = source_code(&i.source)?;
    let dst = code(&i.target)?;
    let model = if p.model.is_empty() {
        spec.default_model
    } else {
        p.model.as_str()
    };
    let system_prompt = build_ai_prompt(src, dst, i);
    let mut headers = json!({"Content-Type": "application/json"});
    let (url, body) = match spec.protocol {
        AiProtocol::OpenAi => {
            headers["Authorization"] = json!(format!("Bearer {}", p.key));
            if name == "openrouter" {
                headers["X-Title"] = json!("HulTV");
            }
            let url = if p.origin.is_empty() {
                spec.default_url.to_string()
            } else {
                configured_https(&p.origin)?
            };
            let body = json!({
                "model": model,
                "temperature": 0,
                "max_tokens": 256,
                "messages": [
                    {"role": "system", "content": system_prompt},
                    {"role": "user", "content": i.text},
                ]
            })
            .to_string();
            (url, body)
        }
        AiProtocol::Gemini => {
            headers["x-goog-api-key"] = json!(p.key);
            let url = if p.origin.is_empty() {
                format!("{}/{model}:generateContent", spec.default_url)
            } else {
                let base = configured_https(&p.origin)?;
                if base.contains(":generateContent") {
                    base
                } else {
                    format!("{}/{model}:generateContent", base.trim_end_matches('/'))
                }
            };
            let body = json!({
                "system_instruction": {"parts": [{"text": system_prompt}]},
                "contents": [{"role": "user", "parts": [{"text": i.text}]}],
                "generationConfig": {"temperature": 0, "maxOutputTokens": 256}
            })
            .to_string();
            (url, body)
        }
        AiProtocol::Claude => {
            headers["x-api-key"] = json!(p.key);
            headers["anthropic-version"] = json!("2023-06-01");
            let url = if p.origin.is_empty() {
                spec.default_url.to_string()
            } else {
                configured_https(&p.origin)?
            };
            let body = json!({
                "model": model,
                "max_tokens": 256,
                "temperature": 0,
                "system": system_prompt,
                "messages": [{"role": "user", "content": i.text}]
            })
            .to_string();
            (url, body)
        }
    };
    Ok(json!({
        "service_url": url,
        "service_body": body,
        "service_headers": headers,
        "service_provider": name,
    }))
}

pub(super) fn encode(name: &str, p: &Profile, i: &Input) -> Result<Value> {
    let src = source_code(&i.source)?;
    let dst = code(&i.target)?;
    let mut headers = json!({"Content-Type": "application/json"});
    let (url, body) = match name {
        "google" | "azure" => {
            let backend = if name == "azure" {
                Backend::Azure
            } else {
                Backend::Google
            };
            let encoded = Service::Encode {
                backend,
                model: String::new(),
                source: i.source.clone(),
                target: i.target.clone(),
                text: i.text.clone(),
                context: Vec::new(),
                corrective: false,
            }
            .run()?;
            let url = if name == "azure" {
                headers["Ocp-Apim-Subscription-Key"] = json!(p.key);
                if !p.region.is_empty() {
                    headers["Ocp-Apim-Subscription-Region"] = json!(p.region);
                }
                encoded["service_url"].as_str().ok_or(BAD)?.to_string()
            } else {
                headers["X-Goog-Api-Key"] = json!(p.key);
                "https://translation.googleapis.com/language/translate/v2".into()
            };
            (
                url,
                encoded["service_body"].as_str().ok_or(BAD)?.to_string(),
            )
        }
        "baidu" => {
            let salt = u64::from_le_bytes(random()?).to_string();
            // Baidu's documented VIP request signature. Never put a key or caption in a URL.
            let sign = format!(
                "{:x}",
                md5::Md5::digest(format!("{}{}{}{}", p.id, i.text, salt, p.key))
            );
            headers["Content-Type"] = json!("application/x-www-form-urlencoded");
            (
                "https://fanyi-api.baidu.com/api/trans/vip/translate".into(),
                form(&[
                    ("appid", &p.id),
                    ("salt", &salt),
                    ("sign", &sign),
                    ("from", src.map(|s| baidu(s, &i.source)).unwrap_or("auto")),
                    ("to", baidu(dst, &i.target)),
                    ("q", &i.text),
                ]),
            )
        }
        "aliyun" => {
            let body = form(&[
                ("FormatType", "text"),
                ("SourceLanguage", src.unwrap_or("auto")),
                ("TargetLanguage", dst),
                ("SourceText", &i.text),
                ("Scene", "general"),
            ]);
            let hash = format!("{:x}", Sha256::digest(body.as_bytes()));
            let date = DateTime::<Utc>::from(SystemTime::now())
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string();
            let nonce = B64.encode(random::<18>()?);
            let mime = "application/x-www-form-urlencoded";
            let signed = "content-type;host;x-acs-action;x-acs-content-sha256;x-acs-date;x-acs-signature-nonce;x-acs-version";
            let canonical = format!(
                "POST\n/\n\ncontent-type:{mime}\nhost:{ALI}\nx-acs-action:TranslateGeneral\nx-acs-content-sha256:{hash}\nx-acs-date:{date}\nx-acs-signature-nonce:{nonce}\nx-acs-version:2018-10-12\n\n{signed}\n{hash}"
            );
            let to_sign = format!(
                "ACS3-HMAC-SHA256\n{:x}",
                Sha256::digest(canonical.as_bytes())
            );
            let mut mac =
                <Hmac<Sha256> as Mac>::new_from_slice(p.key.as_bytes()).map_err(|_| BAD)?;
            mac.update(to_sign.as_bytes());
            let signature = format!("{:x}", mac.finalize().into_bytes());
            headers = json!({
                "Content-Type": mime,
                "x-acs-action": "TranslateGeneral",
                "x-acs-date": date,
                "x-acs-signature-nonce": nonce,
                "x-acs-version": "2018-10-12",
                "x-acs-content-sha256": hash,
                "Authorization": format!(
                    "ACS3-HMAC-SHA256 Credential={},SignedHeaders={signed},Signature={signature}",
                    p.id
                )
            });
            (format!("https://{ALI}/"), body)
        }
        "deepl" => {
            let target = if crate::language_tags::traditional_chinese(&i.target) {
                "ZH-HANT".into()
            } else if i.target == "zh-Hans" {
                "ZH-HANS".into()
            } else {
                dst.to_ascii_uppercase()
            };
            headers["Authorization"] = json!(format!("DeepL-Auth-Key {}", p.key));
            let mut payload = json!({
                "text": [i.text],
                "target_lang": target
            });
            if let Some(s) = src {
                payload["source_lang"] = json!(s.to_ascii_uppercase());
            }
            (
                "https://api-free.deepl.com/v2/translate".into(),
                payload.to_string(),
            )
        }
        _ => return Err(BAD),
    };
    Ok(json!({
        "service_url": url,
        "service_body": body,
        "service_headers": headers,
        "service_provider": name
    }))
}

pub(super) fn checked(text: &str, target: &str) -> Result<Value> {
    Service::Decode {
        backend: Backend::Custom,
        model: String::new(),
        target: target.into(),
        body: json!({"translatedText": text}).to_string(),
    }
    .run()
}

pub(super) fn decode(i: &Input) -> Result<Value> {
    if i.status != 200 || i.body.len() > 16384 {
        return Err(BAD);
    }
    if matches!(i.choice.as_str(), "google" | "azure") {
        return Service::Decode {
            backend: if i.choice == "google" {
                Backend::Google
            } else {
                Backend::Azure
            },
            model: String::new(),
            target: i.target.clone(),
            body: i.body.clone(),
        }
        .run();
    }
    let data: Value = serde_json::from_str(&i.body).map_err(|_| BAD)?;
    let text = match i.choice.as_str() {
        "baidu" => {
            if let Some(err) = data.get("error_code") {
                return Err(
                    if matches!(
                        err.to_string().trim_matches('"'),
                        "52003" | "54001" | "54004" | "58000" | "58002" | "90107" | "54003"
                    ) {
                        LIMIT
                    } else {
                        BAD
                    },
                );
            }
            let lines = data["trans_result"].as_array().ok_or(BAD)?;
            lines
                .iter()
                .map(|v| v["dst"].as_str().ok_or(BAD))
                .collect::<Result<Vec<_>>>()?
                .join("\n")
        }
        "aliyun" => {
            if data["Code"] != 200 && data["Code"] != "200" {
                return Err(BAD);
            }
            data["Data"]["Translated"].as_str().ok_or(BAD)?.to_string()
        }
        "deepl" => data["translations"][0]["text"]
            .as_str()
            .ok_or(BAD)?
            .to_string(),
        other => {
            let spec = ai_provider(other).ok_or(BAD)?;
            let raw = match spec.protocol {
                AiProtocol::OpenAi => data["choices"][0]["message"]["content"].as_str(),
                AiProtocol::Gemini => data["candidates"][0]["content"]["parts"][0]["text"].as_str(),
                AiProtocol::Claude => data["content"][0]["text"].as_str(),
            };
            raw.ok_or(BAD)?.trim().to_string()
        }
    };
    checked(&text, &i.target)
}
