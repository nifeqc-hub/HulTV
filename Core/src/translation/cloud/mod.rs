// Shared selection, metering and request formats. The only listener is the
// foreground, one-shot phone pairing session. Hosts execute cloud requests.
mod pairing;
mod prompts;
mod providers;
#[cfg(test)]
mod tests;

use super::{service::code, valid_text};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant, SystemTime},
};

pub(super) use prompts::needs_readonly_context;

type Result<T> = std::result::Result<T, &'static str>;

const BAD: &str = "invalidTranslation";
const LIMIT: &str = "translationLimit";
const ALI: &str = "mt.cn-hangzhou.aliyuncs.com";
const LINGDONG_URL: &str = "https://ldfy.cc/translation/language/translate";

#[derive(Deserialize, Serialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
struct Profile {
    id: String,
    key: String,
    region: String,
    origin: String,
    model: String,
    auto: bool,
    priority: u8,
    limit: u64,
    #[serde(skip_serializing_if = "String::is_empty")]
    text_field: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    source_field: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    target_field: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    result_path: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    auth_header: String,
}

type Vault = BTreeMap<String, Profile>;

#[derive(Default, Serialize, Deserialize)]
struct Meter {
    month: String,
    used: BTreeMap<String, u64>,
}

#[derive(Default)]
struct Health {
    errors: u8,
    retry: Option<Instant>,
    blocked: bool,
}

#[derive(Default)]
pub(super) struct Pool {
    health: BTreeMap<String, Health>,
    sticky: String,
    month: String,
    pairing: Option<(String, [u8; 32], Instant, crate::transfer::Receiver)>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub(crate) struct Input {
    op: String,
    choice: String,
    vault: String,
    meter: String,
    profile: Profile,
    source: String,
    target: String,
    text: String,
    context: Vec<String>,
    previous_caption: String,
    body: String,
    status: u16,
    retry: String,
    session: String,
}

fn parse<T: serde::de::DeserializeOwned + Default>(s: &str) -> Result<T> {
    if s.is_empty() {
        Ok(T::default())
    } else {
        serde_json::from_str(s).map_err(|_| BAD)
    }
}

impl Pool {
    pub(super) fn run(&mut self, mut i: Input) -> Result<Value> {
        let choice = i.choice.clone();
        let name = choice.as_str();
        match i.op.as_str() {
            "instruction" => return prompts::build_instruction(name, &i),
            "offlineResult" => return providers::checked(&i.text, &i.target),
            "updated" => {
                self.health.remove(name);
                if self.sticky == name {
                    self.sticky.clear();
                }
                return Ok(json!({}));
            }
            "pair" => return self.start_pairing(choice),
            "unpair" => return self.unpair(&i.session),
            "receive" => {
                let Some(profile) = self.receive_pairing(&choice, &i.session)? else {
                    return Ok(json!({}));
                };
                i.profile = profile;
            }
            "result" => return self.record_result(&choice, &i),
            _ => {}
        }

        let mut vault: Vault = parse(&i.vault)?;
        if matches!(name, "generic" | "lingdong")
            && matches!(i.op.as_str(), "genericRequest" | "genericResponse")
        {
            let profile = vault.get(name).ok_or(BAD)?;
            providers::validate(name, profile)?;
            return match (name, i.op.as_str()) {
                ("lingdong", "genericRequest") => providers::lingdong_request(profile, &i),
                ("lingdong", _) => providers::lingdong_response(&i),
                (_, "genericRequest") => providers::generic_request(profile, &i),
                _ => providers::generic_response(profile, &i),
            };
        }

        if matches!(i.op.as_str(), "save" | "receive" | "remove") {
            return Self::mutate_vault(&mut vault, &choice, i);
        }

        let month = DateTime::<Utc>::from(SystemTime::now())
            .format("%Y-%m")
            .to_string();
        let mut meter: Meter = parse(&i.meter)?;
        if meter.month.is_empty() || month > meter.month {
            meter = Meter {
                month: month.clone(),
                ..Default::default()
            };
        }
        if month < meter.month {
            return Err(LIMIT);
        }
        if self.month != month {
            self.month = month;
            self.health.clear();
            self.sticky.clear();
        }

        match i.op.as_str() {
            "activate" => self.activate_provider(name, &vault),
            "info" => Ok(self.usage_info(&vault, &meter)),
            "prepare" => self.prepare_request(name, &vault, &mut meter, &i),
            _ => Err(BAD),
        }
    }

    fn record_result(&mut self, choice: &str, i: &Input) -> Result<Value> {
        if providers::allowance(choice) == 0 && providers::ai_provider(choice).is_none() {
            return Err(BAD);
        }
        let result = providers::decode(i);
        let health = self.health.entry(choice.to_owned()).or_default();
        if result.is_ok() {
            *health = Health::default();
        } else if i.status == 200 && result == Err("translationWrongScript") {
            // Single-sentence script mismatch is a content issue, not a provider outage.
        } else if (matches!(i.status, 400..=499) && !matches!(i.status, 408 | 429))
            || result == Err(LIMIT)
        {
            health.blocked = true;
        } else {
            health.errors = health.errors.saturating_add(1);
            if health.errors >= 3 || matches!(i.status, 429 | 503) {
                let seconds = i.retry.parse::<u64>().unwrap_or(0).clamp(900, 86400);
                health.retry = Some(Instant::now() + Duration::from_secs(seconds));
                health.errors = 0;
            }
        }
        result
    }

    fn mutate_vault(vault: &mut Vault, choice: &str, mut i: Input) -> Result<Value> {
        if i.op == "remove" {
            vault.remove(choice);
        } else {
            if i.op == "save"
                && i.profile.key.is_empty()
                && (providers::allowance(choice) > 0
                    || providers::ai_provider(choice).is_some()
                    || choice == "lingdong")
            {
                let previous = vault.get(choice).ok_or(BAD)?;
                if previous.id != i.profile.id {
                    return Err(BAD);
                }
                i.profile.key = previous.key.clone();
            }
            if i.op == "save" && choice == "generic" && i.profile.key.is_empty() {
                let endpoint = providers::configured_https(&i.profile.origin)?;
                if let Some(previous) = vault.get(choice).filter(|p| {
                    p.origin == endpoint
                        && p.auth_header.eq_ignore_ascii_case(&i.profile.auth_header)
                }) {
                    i.profile.key = previous.key.clone();
                }
            }
            providers::validate(choice, &i.profile)?;
            if matches!(choice, "generic" | "speech_mirror")
                || (providers::ai_provider(choice).is_some() && !i.profile.origin.is_empty())
            {
                i.profile.origin = providers::configured_https(&i.profile.origin)?;
            }
            vault.insert(choice.to_owned(), i.profile);
        }
        // Receiving a phone proposal does not change the active vault.
        Ok(json!({ "service_vault": serde_json::to_string(vault).map_err(|_| BAD)? }))
    }

    fn activate_provider(&mut self, name: &str, vault: &Vault) -> Result<Value> {
        if name == "free" {
            if !vault.values().any(|p| p.auto) {
                return Err(BAD);
            }
            self.sticky.clear();
        } else {
            providers::validate(name, vault.get(name).ok_or(BAD)?)?;
            self.health.remove(name);
        }
        Ok(json!({}))
    }

    fn usage_info(&self, vault: &Vault, meter: &Meter) -> Value {
        let mut rows = vec![];
        for (id, p) in vault {
            if providers::allowance(id) == 0 {
                continue;
            }
            let used = meter.used.get(id).copied().unwrap_or(0);
            rows.push(json!({
                "provider": id,
                "auto": p.auto,
                "priority": p.priority,
                "used": used,
                "remaining": p.limit.saturating_mul(9).saturating_div(10).saturating_sub(used),
            }));
        }
        json!({
            "service_text": Value::Array(rows).to_string(),
            "service_provider": self.sticky,
        })
    }

    fn prepare_request(
        &mut self,
        name: &str,
        vault: &Vault,
        meter: &mut Meter,
        i: &Input,
    ) -> Result<Value> {
        if !valid_text(&i.text) || super::service::source_code(&i.source)? == Some(code(&i.target)?) {
            return Err(BAD);
        }
        if let Some(spec) = providers::ai_provider(name) {
            let p = vault.get(name).ok_or(BAD)?;
            if self
                .health
                .get(name)
                .is_some_and(|h| h.blocked || h.retry.is_some_and(|r| r > Instant::now()))
            {
                return Err(LIMIT);
            }
            providers::validate(name, p)?;
            let mut output = providers::encode_ai(name, spec, p, i)?;
            output["service_meter"] = json!(serde_json::to_string(meter).map_err(|_| BAD)?);
            return Ok(output);
        }
        let mut choices: Vec<_> = vault
            .iter()
            .filter(|(id, p)| {
                providers::allowance(id) > 0
                    && (if name == "free" {
                        p.auto
                    } else {
                        name == id.as_str()
                    })
            })
            .collect();
        choices.sort_by_key(|(id, p)| (*id != &self.sticky, p.priority));
        let cost = i.text.chars().count() as u64;
        for (provider, p) in choices {
            let id = provider.as_str();
            if id == "aliyun" && crate::language_tags::traditional_chinese(&i.target) {
                continue;
            }
            if self
                .health
                .get(id)
                .is_some_and(|h| h.blocked || h.retry.is_some_and(|r| r > Instant::now()))
            {
                continue;
            }
            if providers::validate(id, p).is_err() {
                continue;
            }
            let used = meter.used.entry(provider.clone()).or_default();
            if used.saturating_add(cost) > p.limit.saturating_mul(9) / 10 {
                continue;
            }
            let mut output = providers::encode(id, p, i)?;
            // Commit before dispatch. Even a timed-out call may be billed.
            *used += cost;
            output["service_meter"] = json!(serde_json::to_string(meter).map_err(|_| BAD)?);
            if name == "free" {
                self.sticky = provider.clone();
            }
            return Ok(output);
        }
        Err(LIMIT)
    }
}
