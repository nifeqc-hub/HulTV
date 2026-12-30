use super::{BAD, Pool, Profile, Result, providers};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use crypto_secretbox::{KeyInit, Nonce, XSalsa20Poly1305, aead::Aead};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

impl Pool {
    pub(super) fn start_pairing(&mut self, choice: String) -> Result<Value> {
        let name = choice.as_str();
        if providers::allowance(name) == 0
            && providers::ai_provider(name).is_none()
            && !matches!(
                name,
                "hunyuan" | "libre" | "deeplx" | "chat" | "generic" | "lingdong" | "speech_mirror"
            )
        {
            return Err(BAD);
        }
        let key = providers::random::<32>()?;
        let id = B64.encode(Sha256::digest(key));
        let page = include_str!("../phone/index.html")
            .replace("PROVIDER_ID", name)
            .replace("/*NACL*/", include_str!("../phone/nacl-fast.min.js"));
        let (listener, url) =
            crate::transfer::Receiver::start_pairing(B64.encode(providers::random::<16>()?), page)
                .map_err(|_| BAD)?;
        self.pairing = Some((
            choice,
            key,
            Instant::now() + Duration::from_secs(120),
            listener,
        ));
        Ok(json!({
            "service_url": format!("{url}#{}", B64.encode(key)),
            "service_session": id
        }))
    }

    pub(super) fn unpair(&mut self, session: &str) -> Result<Value> {
        if self
            .pairing
            .as_ref()
            .is_some_and(|(_, k, _, _)| B64.encode(Sha256::digest(k)) == session)
        {
            self.pairing = None;
        }
        Ok(json!({}))
    }

    pub(super) fn receive_pairing(
        &mut self,
        choice: &str,
        session: &str,
    ) -> Result<Option<Profile>> {
        let (provider, key, expiry, listener) = self.pairing.as_ref().ok_or(BAD)?;
        if choice != provider
            || Instant::now() >= *expiry
            || B64.encode(Sha256::digest(key)) != session
        {
            return Err(BAD);
        }
        let pending = listener.poll()?;
        let Some(sealed) = pending["upload"].as_str() else {
            return Ok(None);
        };
        let data = B64.decode(sealed).map_err(|_| BAD)?;
        if !(40..=6144).contains(&data.len()) {
            return Err(BAD);
        }
        let cipher = XSalsa20Poly1305::new_from_slice(key).map_err(|_| BAD)?;
        let plain = cipher
            .decrypt(Nonce::from_slice(&data[..24]), &data[24..])
            .map_err(|_| BAD)?;
        self.pairing = None;
        let (kind, profile): (String, Profile) = serde_json::from_slice(&plain).map_err(|_| BAD)?;
        if kind != choice {
            return Err(BAD);
        }
        Ok(Some(profile))
    }
}
