// Foreground LAN transfer. Only the TV can choose a destination or commit an imported file.
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream, UdpSocket},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    #[default]
    UploadOnly,
    Subscription,
    ChannelNames,
}

#[derive(Clone, Debug)]
pub struct ExportItem {
    pub slot: u32,
    pub name: String,
    pub kind: String,
    pub channel_count: usize,
    pub m3u: String,
}

#[derive(Clone, Debug)]
struct TransferPayload {
    pairing_page: Option<String>,
    mode: Mode,
    exports: Vec<ExportItem>,
    all_m3u: String,
    all_count: usize,
    channel_names: Vec<String>,
    language: String,
}

#[derive(Debug)]
struct ReceivedUpload {
    text: String,
    name: Option<String>,
}

const SIMPLE_PAGE: &str = include_str!("transfer_pages/simple.html");
const SUBSCRIPTION_PAGE: &str = include_str!("transfer_pages/subscription.html");
const CHANNEL_NAMES_PAGE: &str = include_str!("transfer_pages/channel_names.html");

#[derive(serde::Deserialize)]
struct ChannelNamesLocale {
    html_lang: String,
    page_title: String,
    connected: String,
    count_title: String,
    subtitle: String,
    btn_ai_download: String,
    btn_ai_copy: String,
    btn_txt: String,
    btn_json: String,
    preview_label: String,
    copied: String,
    copy_fallback: String,
    footer: String,
    ai_prompt: String,
}

static CHANNEL_NAMES_I18N: std::sync::LazyLock<
    std::collections::HashMap<String, ChannelNamesLocale>,
> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("transfer_pages/channel_names_i18n.json"))
        .expect("embedded channel_names_i18n")
});

fn normalize_export_language(raw: Option<&str>) -> &'static str {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "en";
    };
    let lower = raw.replace('_', "-").to_ascii_lowercase();
    if lower.starts_with("zh") {
        if lower.contains("hant")
            || lower.contains("-tw")
            || lower.contains("-hk")
            || lower.contains("-mo")
        {
            return "zh-Hant";
        }
        return "zh-Hans";
    }
    if lower.starts_with("ja") {
        return "ja";
    }
    if lower.starts_with("ko") {
        return "ko";
    }
    if lower.starts_with("de") {
        return "de";
    }
    if lower.starts_with("es") {
        return "es";
    }
    if lower.starts_with("fr") {
        return "fr";
    }
    if lower.starts_with("it") {
        return "it";
    }
    "en"
}

fn channel_names_locale(language: &str) -> &'static ChannelNamesLocale {
    CHANNEL_NAMES_I18N
        .get(language)
        .or_else(|| CHANNEL_NAMES_I18N.get("en"))
        .expect("en channel_names locale")
}

#[derive(serde::Deserialize)]
struct PageLabels {
    html_lang: String,
    title: String,
    connected: String,
    tab_import: String,
    export_tab_count: String,
    export_tab_empty: String,
    step_file: String,
    pick_title: String,
    pick_sub: String,
    picked_reselect: String,
    step_name: String,
    name_placeholder: String,
    send: String,
    sending: String,
    err_size: String,
    err_send: String,
    ok_title: String,
    ok_sub: String,
    again: String,
    footer: String,
    kind_local: String,
    xtream_note: String,
    channel_count: String,
    action_export: String,
    action_unavailable: String,
    empty_title: String,
    empty_sub: String,
    batch_title: String,
    batch_sub: String,
    batch_btn: String,
    single_section: String,
}

static LABELS: std::sync::LazyLock<std::collections::HashMap<String, PageLabels>> =
    std::sync::LazyLock::new(|| {
        serde_json::from_str(include_str!("transfer_pages/labels.json"))
            .expect("embedded transfer page labels")
    });

fn subscription_labels(language: &str) -> &'static PageLabels {
    LABELS
        .get(language)
        .or_else(|| LABELS.get("en"))
        .expect("en transfer page labels")
}

pub struct Receiver {
    stop: Arc<AtomicBool>,
    data: mpsc::Receiver<ReceivedUpload>,
}
impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release)
    }
}

impl Receiver {
    pub fn start(key: String) -> io::Result<(Self, String)> {
        Self::start_payload(
            key,
            TransferPayload {
                pairing_page: None,
                mode: Mode::UploadOnly,
                exports: Vec::new(),
                all_m3u: String::new(),
                all_count: 0,
                channel_names: Vec::new(),
                language: "en".into(),
            },
        )
    }

    pub fn start_subscription(
        key: String,
        exports: Vec<ExportItem>,
        all_m3u: String,
        all_count: usize,
        language: Option<&str>,
    ) -> io::Result<(Self, String)> {
        Self::start_payload(
            key,
            TransferPayload {
                pairing_page: None,
                mode: Mode::Subscription,
                exports,
                all_m3u,
                all_count,
                channel_names: Vec::new(),
                language: normalize_export_language(language).into(),
            },
        )
    }

    pub fn start_channel_names(
        key: String,
        channel_names: Vec<String>,
        language: Option<&str>,
    ) -> io::Result<(Self, String)> {
        Self::start_payload(
            key,
            TransferPayload {
                pairing_page: None,
                mode: Mode::ChannelNames,
                exports: Vec::new(),
                all_m3u: String::new(),
                all_count: 0,
                channel_names,
                language: normalize_export_language(language).into(),
            },
        )
    }

    pub(crate) fn start_pairing(key: String, page: String) -> io::Result<(Self, String)> {
        Self::start_payload(
            key,
            TransferPayload {
                mode: Mode::UploadOnly,
                pairing_page: Some(page),
                exports: Vec::new(),
                all_m3u: String::new(),
                all_count: 0,
                channel_names: Vec::new(),
                language: "en".into(),
            },
        )
    }

    fn start_payload(key: String, payload: TransferPayload) -> io::Result<(Self, String)> {
        Self::listen(local_address()?, key, payload)
    }

    fn listen(ip: Ipv4Addr, key: String, payload: TransferPayload) -> io::Result<(Self, String)> {
        let socket = TcpListener::bind((ip, 0))?;
        socket.set_nonblocking(true)?;
        let host = socket.local_addr()?.to_string();
        let url = format!("http://{host}/{key}");
        let stop = Arc::new(AtomicBool::new(false));
        let cancel = stop.clone();
        let (send, data) = mpsc::channel();
        let multi_request = payload.mode != Mode::UploadOnly;
        let ttl = Duration::from_secs(if multi_request { 300 } else { 120 });
        let max_attempts = if multi_request { 128 } else { 32 };
        let html = match payload.mode {
            Mode::UploadOnly => payload
                .pairing_page
                .clone()
                .unwrap_or_else(|| SIMPLE_PAGE.to_owned()),
            Mode::Subscription => render_subscription_page(&key, &payload),
            Mode::ChannelNames => {
                render_channel_names_page(&key, &payload.channel_names, &payload.language)
            }
        };
        std::thread::Builder::new()
            .name("iptv-upload".into())
            .spawn(move || {
                let end = Instant::now() + ttl;
                let mut attempts = 0;
                while Instant::now() < end
                    && !cancel.load(Ordering::Acquire)
                    && attempts < max_attempts
                {
                    match socket.accept() {
                        Ok((mut stream, peer)) => {
                            if !matches!(peer.ip(), std::net::IpAddr::V4(v) if v.is_private() || v.is_loopback())
                            {
                                continue;
                            }
                            attempts += 1;
                            if let Ok(Some(upload)) =
                                receive(&mut stream, &host, &key, &html, &payload, &cancel, end)
                            {
                                let _ = send.send(upload);
                                if !multi_request {
                                    break;
                                }
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(50))
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            })?;
        Ok((Self { stop, data }, url))
    }

    pub fn poll(&self) -> Result<Value, &'static str> {
        match self.data.try_recv() {
            Ok(item) => {
                if let Some(name) = item.name {
                    Ok(json!({"upload": item.text, "upload_name": name}))
                } else {
                    Ok(json!({"upload": item.text}))
                }
            }
            Err(mpsc::TryRecvError::Empty) => Ok(json!({})),
            _ => Err("transferClosed"),
        }
    }
}

pub(crate) fn local_address() -> io::Result<Ipv4Addr> {
    // Route lookup only. Probe common RFC1918 and external routes without sending traffic.
    let targets = [
        Ipv4Addr::new(192, 168, 1, 1),
        Ipv4Addr::new(10, 0, 0, 1),
        Ipv4Addr::new(172, 16, 0, 1),
        Ipv4Addr::new(1, 1, 1, 1),
    ];
    targets
        .into_iter()
        .find_map(|target| {
            let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
            sock.connect((target, 9)).ok()?;
            match sock.local_addr().ok()?.ip() {
                std::net::IpAddr::V4(ip) if ip.is_private() => Some(ip),
                _ => None,
            }
        })
        .ok_or_else(|| io::Error::from(io::ErrorKind::AddrNotAvailable))
}

fn receive(
    stream: &mut TcpStream,
    host: &str,
    key: &str,
    html: &str,
    payload: &TransferPayload,
    cancel: &AtomicBool,
    end: Instant,
) -> io::Result<Option<ReceivedUpload>> {
    let bad = io::ErrorKind::InvalidData;
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let deadline = end.min(Instant::now() + Duration::from_secs(30));
    let mut buf = Vec::new();
    let mut chunk = [0; 8192];
    let mut expected = None;
    let mut upload_name: Option<String> = None;
    loop {
        if cancel.load(Ordering::Acquire) || Instant::now() >= deadline {
            return Err(bad.into());
        }
        let n = match stream.read(&mut chunk) {
            Ok(0) => return Err(bad.into()),
            Ok(n) => n,
            Err(e)
                if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::TimedOut =>
            {
                if buf.is_empty() {
                    // Drop idle browser preconnect sockets quickly instead of stalling the loop.
                    return Err(bad.into());
                }
                continue;
            }
            Err(e) => return Err(e),
        };
        buf.extend_from_slice(&chunk[..n]);
        if expected.is_none() {
            let Some(index) = buf.windows(4).position(|s| s == b"\r\n\r\n") else {
                if buf.len() > 8192 {
                    return Err(bad.into());
                }
                continue;
            };
            if index > 8192 {
                return Err(bad.into());
            }
            let mut lines = std::str::from_utf8(&buf[..index])
                .map_err(|_| bad)?
                .split("\r\n");
            let first = lines.next().ok_or(bad)?;
            let mut headers = std::collections::HashMap::new();
            for line in lines {
                let (name, value) = line.split_once(':').ok_or(bad)?;
                if headers
                    .insert(name.to_ascii_lowercase(), value.trim())
                    .is_some()
                {
                    return Err(bad.into());
                }
            }
            if headers.get("host") != Some(&host) || headers.contains_key("transfer-encoding") {
                return Err(bad.into());
            }
            if first == format!("GET /{key} HTTP/1.1") {
                write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{html}",
                    html.len()
                )?;
                return Ok(None);
            }
            if payload.mode == Mode::Subscription
                && let Some(query) = first
                    .strip_prefix(&format!("GET /{key}/export?"))
                    .and_then(|rest| rest.strip_suffix(" HTTP/1.1"))
            {
                handle_export(stream, query, payload)?;
                return Ok(None);
            }
            if payload.mode == Mode::ChannelNames
                && let Some(query) = first
                    .strip_prefix(&format!("GET /{key}/export?"))
                    .and_then(|rest| rest.strip_suffix(" HTTP/1.1"))
            {
                handle_channel_names_export(
                    stream,
                    query,
                    &payload.channel_names,
                    &payload.language,
                )?;
                return Ok(None);
            }
            if first != format!("POST /{key} HTTP/1.1")
                || headers.get("x-iptv") != Some(&"upload")
                || headers
                    .get("origin")
                    .is_some_and(|origin| *origin != format!("http://{host}"))
            {
                return Err(bad.into());
            }
            if let Some(raw_name) = headers.get("x-iptv-name") {
                let decoded = percent_decode(raw_name);
                let trimmed = decoded.trim();
                if !trimmed.is_empty() {
                    upload_name = Some(trimmed.chars().take(128).collect());
                }
            }
            let length = headers
                .get("content-length")
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|n| {
                    (1..=if payload.pairing_page.is_some() {
                        8192
                    } else {
                        8388608
                    })
                        .contains(n)
                })
                .ok_or(bad)?;
            expected = Some(length);
            buf.drain(..index + 4);
        }
        if let Some(size) = expected
            && buf.len() >= size
        {
            if buf.len() != size {
                return Err(bad.into());
            }
            let text = String::from_utf8(buf).map_err(|_| bad)?;
            stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")?;
            return Ok(Some(ReceivedUpload {
                text,
                name: upload_name,
            }));
        }
    }
}

fn handle_export(stream: &mut TcpStream, query: &str, payload: &TransferPayload) -> io::Result<()> {
    let slot_param = query.split('&').find_map(|pair| pair.strip_prefix("slot="));
    let (filename, body): (String, std::borrow::Cow<'_, str>) = match slot_param {
        Some("all") if payload.all_count > 0 => {
            if !payload.all_m3u.is_empty() {
                (
                    "hultv-subscriptions-all.m3u".into(),
                    std::borrow::Cow::Borrowed(&payload.all_m3u),
                )
            } else {
                let mut combined = String::from("#EXTM3U\n");
                for item in &payload.exports {
                    if item.channel_count == 0 || item.m3u.is_empty() {
                        continue;
                    }
                    let rest = item
                        .m3u
                        .strip_prefix("#EXTM3U\r\n")
                        .or_else(|| item.m3u.strip_prefix("#EXTM3U\n"))
                        .unwrap_or(&item.m3u);
                    combined.push_str(rest);
                    if !combined.ends_with('\n') {
                        combined.push('\n');
                    }
                }
                (
                    "hultv-subscriptions-all.m3u".into(),
                    std::borrow::Cow::Owned(combined),
                )
            }
        }
        Some(raw) => match raw
            .parse::<u32>()
            .ok()
            .and_then(|slot| payload.exports.iter().find(|e| e.slot == slot))
        {
            Some(item) if item.channel_count > 0 => (
                format!("{}.m3u", sanitize_filename(&item.name)),
                std::borrow::Cow::Borrowed(item.m3u.as_str()),
            ),
            _ => {
                stream.write_all(
                    b"HTTP/1.1 404 Not Found\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
                )?;
                return Ok(());
            }
        },
        None => {
            stream.write_all(
                b"HTTP/1.1 400 Bad Request\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )?;
            return Ok(());
        }
    };
    let ascii_name = ascii_fallback(&filename);
    let encoded_name = percent_encode(&filename);
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: audio/x-mpegurl; charset=utf-8\r\nContent-Disposition: attachment; filename=\"{ascii_name}\"; filename*=UTF-8''{encoded_name}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body.as_bytes())?;
    Ok(())
}

fn handle_channel_names_export(
    stream: &mut TcpStream,
    query: &str,
    names: &[String],
    language: &str,
) -> io::Result<()> {
    let locale = channel_names_locale(language);
    let format = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("format="));
    let (filename, content_type, body) = match format {
        Some("ai") => (
            "channel-rules-ai-prompt.txt",
            "text/plain; charset=utf-8",
            locale
                .ai_prompt
                .replace("{{COUNT}}", &names.len().to_string())
                .replace("{{NAMES}}", &names.join("\n")),
        ),
        Some("json") => (
            "channel-names.json",
            "application/json; charset=utf-8",
            serde_json::to_string_pretty(&json!({ "names": names }))
                .unwrap_or_else(|_| "{\"names\":[]}".into()),
        ),
        Some("txt") | None => {
            let mut text = names.join("\n");
            if !text.is_empty() {
                text.push('\n');
            }
            ("channel-names.txt", "text/plain; charset=utf-8", text)
        }
        _ => {
            stream.write_all(
                b"HTTP/1.1 400 Bad Request\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
            )?;
            return Ok(());
        }
    };
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Disposition: attachment; filename=\"{filename}\"\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body.as_bytes())?;
    Ok(())
}

fn render_channel_names_page(key: &str, names: &[String], language: &str) -> String {
    let locale = channel_names_locale(language);
    let preview = names
        .iter()
        .take(200)
        .map(|n| escape_html(n))
        .collect::<Vec<_>>()
        .join("\n");
    let count_str = format_number(names.len());
    let count_title = locale.count_title.replace("{{COUNT}}", &count_str);
    CHANNEL_NAMES_PAGE
        .replace("{{HTML_LANG}}", &locale.html_lang)
        .replace("{{PAGE_TITLE}}", &escape_html(&locale.page_title))
        .replace("{{CONNECTED}}", &escape_html(&locale.connected))
        .replace("{{COUNT_TITLE}}", &escape_html(&count_title))
        .replace("{{SUBTITLE}}", &escape_html(&locale.subtitle))
        .replace("{{BTN_AI_DOWNLOAD}}", &escape_html(&locale.btn_ai_download))
        .replace("{{BTN_AI_COPY}}", &escape_html(&locale.btn_ai_copy))
        .replace("{{BTN_TXT}}", &escape_html(&locale.btn_txt))
        .replace("{{BTN_JSON}}", &escape_html(&locale.btn_json))
        .replace("{{PREVIEW_LABEL}}", &escape_html(&locale.preview_label))
        .replace("{{COPIED}}", &escape_html(&locale.copied))
        .replace("{{COPY_FALLBACK}}", &escape_html(&locale.copy_fallback))
        .replace("{{FOOTER}}", &escape_html(&locale.footer))
        .replace("{{KEY}}", key)
        .replace("{{PREVIEW}}", &preview)
}

fn escape_js_string(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "")
}

fn render_subscription_page(key: &str, payload: &TransferPayload) -> String {
    let labels = subscription_labels(&payload.language);
    let export_count = payload
        .exports
        .iter()
        .filter(|e| e.channel_count > 0)
        .count();
    let export_tab_label = if export_count > 0 {
        labels
            .export_tab_count
            .replace("{count}", &export_count.to_string())
    } else {
        labels.export_tab_empty.clone()
    };

    let mut rows_html = String::new();
    for item in &payload.exports {
        let escaped_name = escape_html(&item.name);
        let kind_label = match item.kind.as_str() {
            "m3u" => "M3U",
            "xtream" => "Xtream",
            _ => labels.kind_local.as_str(),
        };
        let count_text = if item.kind == "xtream" {
            escape_html(&labels.xtream_note)
        } else {
            escape_html(
                &labels
                    .channel_count
                    .replace("{count}", &format_number(item.channel_count)),
            )
        };
        let action_html = if item.channel_count > 0 && item.kind != "xtream" {
            format!(
                r#"<a class="row-btn" href="/{key}/export?slot={}" download>{}</a>"#,
                item.slot,
                escape_html(&labels.action_export)
            )
        } else {
            format!(
                r#"<span class="row-btn disabled">{}</span>"#,
                escape_html(&labels.action_unavailable)
            )
        };
        rows_html.push_str(&format!(
            r#"<div class="row"><div class="row-info"><div class="row-title">{escaped_name}</div><div class="row-sub"><span class="badge">{}</span>{count_text}</div></div>{action_html}</div>"#,
            escape_html(kind_label)
        ));
    }

    let export_panel = if export_count == 0 {
        format!(
            r#"<div class="card empty"><div class="empty-title">{}</div><div class="empty-sub">{}</div></div>"#,
            escape_html(&labels.empty_title),
            escape_html(&labels.empty_sub)
        )
    } else {
        let batch_sub = labels
            .batch_sub
            .replace("{export_count}", &export_count.to_string())
            .replace("{all_count}", &format_number(payload.all_count));
        let batch_card = format!(
            r#"<div class="card batch"><div class="batch-head"><div><div class="batch-title">{}</div><div class="batch-sub">{}</div></div></div><a class="btn primary" href="/{key}/export?slot=all" download>{}</a></div>"#,
            escape_html(&labels.batch_title),
            escape_html(&batch_sub),
            escape_html(&labels.batch_btn)
        );
        let section = format!(
            r#"<div class="section-label">{}</div><div class="card list">{rows_html}</div>"#,
            escape_html(&labels.single_section)
        );
        format!("{batch_card}{section}")
    };

    SUBSCRIPTION_PAGE
        .replace("{{HTML_LANG}}", &labels.html_lang)
        .replace("{{TITLE}}", &escape_html(&labels.title))
        .replace("{{CONNECTED}}", &escape_html(&labels.connected))
        .replace("{{TAB_IMPORT}}", &escape_html(&labels.tab_import))
        .replace("{{EXPORT_TAB_LABEL}}", &escape_html(&export_tab_label))
        .replace("{{STEP_FILE}}", &escape_html(&labels.step_file))
        .replace("{{PICK_TITLE}}", &escape_html(&labels.pick_title))
        .replace("{{PICK_SUB}}", &escape_html(&labels.pick_sub))
        .replace("{{STEP_NAME}}", &escape_html(&labels.step_name))
        .replace(
            "{{NAME_PLACEHOLDER}}",
            &escape_html(&labels.name_placeholder),
        )
        .replace("{{SEND}}", &escape_html(&labels.send))
        .replace("{{OK_TITLE}}", &escape_html(&labels.ok_title))
        .replace("{{OK_SUB}}", &escape_html(&labels.ok_sub))
        .replace("{{AGAIN}}", &escape_html(&labels.again))
        .replace("{{FOOTER}}", &escape_html(&labels.footer))
        .replace("{{EXPORT_PANEL}}", &export_panel)
        .replace("{{JS_PICK_TITLE}}", &escape_js_string(&labels.pick_title))
        .replace("{{JS_PICK_SUB}}", &escape_js_string(&labels.pick_sub))
        .replace(
            "{{JS_RESELECT}}",
            &escape_js_string(&labels.picked_reselect),
        )
        .replace("{{JS_ERR_SIZE}}", &escape_js_string(&labels.err_size))
        .replace("{{JS_SENDING}}", &escape_js_string(&labels.sending))
        .replace("{{JS_ERR_SEND}}", &escape_js_string(&labels.err_send))
        .replace("{{JS_SEND}}", &escape_js_string(&labels.send))
}

fn escape_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn format_number(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn sanitize_filename(name: &str) -> String {
    let clean: String = name
        .trim()
        .chars()
        .filter(|c| {
            !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') && !c.is_control()
        })
        .take(64)
        .collect();
    if clean.is_empty() {
        "subscription".to_owned()
    } else {
        clean
    }
}

fn ascii_fallback(filename: &str) -> String {
    let stem: String = filename
        .strip_suffix(".m3u")
        .unwrap_or(filename)
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .take(48)
        .collect();
    if stem.is_empty() {
        "subscription.m3u".to_owned()
    } else {
        format!("{stem}.m3u")
    }
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[test]
fn loopback_only_one_accepted_upload() {
    let (receiver, url) = Receiver::listen(
        Ipv4Addr::LOCALHOST,
        "secret".into(),
        TransferPayload {
            pairing_page: None,
            mode: Mode::UploadOnly,
            exports: Vec::new(),
            all_m3u: String::new(),
            all_count: 0,
            channel_names: Vec::new(),
            language: "en".into(),
        },
    )
    .unwrap();
    let host = url.trim_start_matches("http://").split('/').next().unwrap();
    let call = |method: &str, path: &str, extra: &str| {
        let mut s = TcpStream::connect(host).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(s, "{method} /{path} HTTP/1.1\r\nHost: {host}\r\n{extra}").unwrap();
        let mut data = String::new();
        let _ = s.read_to_string(&mut data);
        data
    };
    assert!(call("GET", "secret", "\r\n").contains("HulTV"));
    assert!(
        call(
            "POST",
            "bad",
            "X-IPTV: upload\r\nContent-Length: 2\r\n\r\n{}"
        )
        .is_empty()
    );
    assert!(
        call(
            "POST",
            "secret",
            "X-IPTV: upload\r\nContent-Length: 9000000\r\n"
        )
        .is_empty()
    );
    assert!(
        call(
            "POST",
            "secret",
            "Origin: http://other\r\nX-IPTV: upload\r\nContent-Length: 2\r\n\r\n{}"
        )
        .is_empty()
    );
    assert!(
        call(
            "POST",
            "secret",
            "X-IPTV: upload\r\nContent-Length: 2\r\n\r\n{}"
        )
        .contains("204")
    );
    assert_eq!(
        receiver
            .data
            .recv_timeout(Duration::from_secs(1))
            .unwrap()
            .text,
        "{}"
    );
    assert!(receiver.data.recv().is_err());
}

#[test]
fn subscription_mode_supports_single_and_batch_export_and_named_upload() {
    let m3u_a = "#EXTM3U\n#EXTINF:-1,CCTV-1\nhttp://example.com/1.m3u8\n".to_owned();
    let m3u_all =
        "#EXTM3U\n#EXTINF:-1,CCTV-1\nhttp://example.com/1.m3u8\n#EXTINF:-1,CCTV-2\nhttp://example.com/2.m3u8\n"
            .to_owned();
    let (receiver, url) = Receiver::listen(
        Ipv4Addr::LOCALHOST,
        "subkey".into(),
        TransferPayload {
            pairing_page: None,
            mode: Mode::Subscription,
            exports: vec![ExportItem {
                slot: 1,
                name: "央视频道".into(),
                kind: "m3u".into(),
                channel_count: 1,
                m3u: m3u_a.clone(),
            }],
            all_m3u: m3u_all.clone(),
            all_count: 2,
            channel_names: Vec::new(),
            language: "zh-Hans".into(),
        },
    )
    .unwrap();
    let host = url.trim_start_matches("http://").split('/').next().unwrap();
    let call = |method: &str, path: &str, extra: &str| {
        let mut s = TcpStream::connect(host).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(s, "{method} /{path} HTTP/1.1\r\nHost: {host}\r\n{extra}").unwrap();
        let mut data = String::new();
        let _ = s.read_to_string(&mut data);
        data
    };

    let page = call("GET", "subkey", "\r\n");
    assert!(page.contains("订阅导入导出"));
    assert!(page.contains("央视频道"));

    let single = call("GET", "subkey/export?slot=1", "\r\n");
    assert!(single.contains("200 OK"));
    assert!(single.contains("audio/x-mpegurl"));
    assert!(single.ends_with(&m3u_a));

    let batch = call("GET", "subkey/export?slot=all", "\r\n");
    assert!(batch.contains("200 OK"));
    assert!(batch.contains("hultv-subscriptions-all.m3u"));
    assert!(batch.ends_with(&m3u_all));

    let missing = call("GET", "subkey/export?slot=99", "\r\n");
    assert!(missing.contains("404 Not Found"));

    let uploaded = call(
        "POST",
        "subkey",
        "X-IPTV: upload\r\nX-IPTV-Name: %E6%88%91%E7%9A%84%E8%AE%A2%E9%98%85\r\nContent-Length: 10\r\n\r\n#EXTM3U\nok",
    );
    assert!(uploaded.contains("204 No Content"));
    let polled = receiver.poll().unwrap();
    assert_eq!(polled["upload"], "#EXTM3U\nok");
    assert_eq!(polled["upload_name"], "我的订阅");
}

#[test]
fn channel_names_mode_exports_txt_and_json_without_urls() {
    let names = vec!["CCTV-1".into(), "BBC World News".into()];
    let (_receiver, url) = Receiver::listen(
        Ipv4Addr::LOCALHOST,
        "nameskey".into(),
        TransferPayload {
            pairing_page: None,
            mode: Mode::ChannelNames,
            exports: Vec::new(),
            all_m3u: String::new(),
            all_count: 0,
            channel_names: names,
            language: "ja".into(),
        },
    )
    .unwrap();
    let host = url.trim_start_matches("http://").split('/').next().unwrap();
    let call = |path: &str| {
        let mut s = TcpStream::connect(host).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        write!(s, "GET /{path} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut data = String::new();
        let _ = s.read_to_string(&mut data);
        data
    };

    let page = call("nameskey");
    assert!(page.contains("200 OK"));
    assert!(page.contains("CCTV-1"));

    let txt = call("nameskey/export?format=txt");
    assert!(txt.contains("200 OK"));
    assert!(txt.contains("channel-names.txt"));
    assert!(txt.ends_with("CCTV-1\nBBC World News\n"));

    let json_resp = call("nameskey/export?format=json");
    assert!(json_resp.contains("200 OK"));
    assert!(json_resp.contains("channel-names.json"));
    assert!(json_resp.contains("\"BBC World News\""));
    assert!(!json_resp.contains("http://"));

    let ai_resp = call("nameskey/export?format=ai");
    assert!(ai_resp.contains("200 OK"));
    assert!(ai_resp.contains("channel-rules-ai-prompt.txt"));
    assert!(ai_resp.contains("\"version\": 3"));
    assert!(ai_resp.contains("CCTV-1"));
    assert!(ai_resp.contains("BBC World News"));
    assert!(!ai_resp.contains("http://"));

    assert_eq!(normalize_export_language(Some("zh_CN")), "zh-Hans");
    assert_eq!(normalize_export_language(Some("zh-Hant-TW")), "zh-Hant");
    assert_eq!(normalize_export_language(Some("ja-JP")), "ja");
    assert_eq!(normalize_export_language(Some("ko_KR")), "ko");
    assert_eq!(normalize_export_language(Some("de-DE")), "de");
    assert_eq!(normalize_export_language(Some("es-MX")), "es");
    assert_eq!(normalize_export_language(Some("fr-CA")), "fr");
    assert_eq!(normalize_export_language(Some("it-IT")), "it");
    assert_eq!(normalize_export_language(Some("pt-BR")), "en");

    let expected_langs = [
        "en", "zh-Hans", "zh-Hant", "ja", "ko", "de", "es", "fr", "it",
    ];
    for lang in expected_langs {
        let locale = channel_names_locale(lang);
        let rendered = render_channel_names_page("k", &["CCTV-1".into()], lang);
        assert!(!rendered.contains("{{"), "unreplaced placeholder in {lang}");
        let mut validated_examples = 0usize;
        for chunk in locale.ai_prompt.split("```json\n").skip(1) {
            let json_block = chunk.split("\n```").next().unwrap();
            crate::rules::validate_bundle(json_block)
                .unwrap_or_else(|e| panic!("invalid JSON example in {lang}: {e}"));
            validated_examples += 1;
        }
        assert_eq!(validated_examples, 2, "expected 2 examples in {lang}");
    }
}

#[test]
fn catalog_export_matchable_channel_names_deduplicates_and_excludes_urls() {
    let mut catalog = crate::catalog::Catalog::open(":memory:").unwrap();
    let m3u_a = "#EXTM3U\n#EXTINF:-1 tvg-id=\"c1\",CCTV-1\nhttp://secret.example.com/live/1.m3u8\n#EXTINF:-1,http://leak.example.com/bad\nhttp://secret.example.com/live/2.m3u8\n";
    let m3u_b = "#EXTM3U\n#EXTINF:-1,CCTV-1\nhttp://other.example.com/1.m3u8\n#EXTINF:-1,NHK World\nhttp://other.example.com/nhk.m3u8\n";
    catalog.import(1, "Source A", "", m3u_a, None).unwrap();
    catalog.import(2, "Source B", "", m3u_b, None).unwrap();
    let names = catalog.export_matchable_channel_names().unwrap();
    assert_eq!(names, vec!["CCTV-1".to_owned(), "NHK World".to_owned()]);
    assert!(names.iter().all(|n| !n.contains("://")));
}
