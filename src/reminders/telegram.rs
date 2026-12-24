//! Bot do Telegram para Lembretes: envio assíncrono via WinHTTP (`api.telegram.org`) e
//! token salvo apenas no Gerenciador de Credenciais do Windows (`Prisma/lembretes/telegram`),
//! nunca gravado em `config.ini`, JSON ou logs.

use std::time::Duration;

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Security::Credentials::*;

use crate::backup::http::{Http, Reply};

use super::{fmt_datetime, my_pc_name, Reminder, TriggerKind};

const CRED_TARGET: &str = "Prisma/lembretes/telegram";
const MAX_429_RETRIES: usize = 3;
const MAX_RETRY_AFTER_SECS: u64 = 30;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredChat {
    pub chat_id: String,
    pub label: String,
}

fn read_token() -> Option<String> {
    unsafe {
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        CredReadW(&HSTRING::from(CRED_TARGET), CRED_TYPE_GENERIC, None, &mut p).ok()?;
        let c = &*p;
        let blob = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
        let s = String::from_utf8(blob.to_vec()).ok();
        CredFree(p as *const _);
        s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
    }
}

pub fn has_token() -> bool {
    read_token().is_some()
}

/// Mostra apenas os últimos caracteres do token para confirmação visual na UI, sem expor o segredo.
pub fn token_hint() -> Option<String> {
    let t = read_token()?;
    let n = t.chars().count();
    if n <= 6 {
        return Some("••••••".into());
    }
    let tail: String = t.chars().skip(n - 6).collect();
    Some(format!("••••••{tail}"))
}

pub fn validate_token(raw: &str) -> Result<String, &'static str> {
    let t = raw.trim();
    if t.is_empty() {
        return Err("Token vazio");
    }
    if t.chars().any(|c| c.is_whitespace() || c.is_control()) || !t.contains(':') {
        return Err("Token inválido do BotFather (esperado número:chave sem espaços)");
    }
    Ok(t.to_string())
}

pub fn save_token(raw: &str) -> Result<(), &'static str> {
    let token = validate_token(raw)?;
    let mut target: Vec<u16> = CRED_TARGET.encode_utf16().chain([0]).collect();
    let mut user: Vec<u16> = "Prisma".encode_utf16().chain([0]).collect();
    let mut blob = token.into_bytes();
    let c = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(target.as_mut_ptr()),
        UserName: PWSTR(user.as_mut_ptr()),
        CredentialBlobSize: blob.len() as u32,
        CredentialBlob: blob.as_mut_ptr(),
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    if unsafe { CredWriteW(&c, 0).is_ok() } {
        Ok(())
    } else {
        Err("Não consegui gravar o token no Gerenciador de Credenciais")
    }
}

pub fn delete_token() -> bool {
    unsafe { CredDeleteW(&HSTRING::from(CRED_TARGET), CRED_TYPE_GENERIC, None).is_ok() }
}

fn escape_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
    out
}

pub fn format_message(r: &Reminder, pc: &str) -> String {
    let imp = escape_html(&crate::i18n::tr(r.importance.label()));
    let kind = escape_html(&crate::i18n::tr(if r.kind.trim().is_empty() { "Lembrete" } else { r.kind.trim() }));
    let title = escape_html(&r.title);
    let mut msg = format!("<b>[{imp} · {kind}] {title}</b>");
    if !r.body.trim().is_empty() {
        msg.push('\n');
        msg.push_str(&escape_html(r.body.trim()));
    }
    msg.push('\n');
    msg.push_str(
        &crate::i18n::tr("Horário: {} · PC: {}")
            .replacen("{}", &fmt_datetime(r.effective_due()), 1)
            .replacen("{}", &escape_html(pc), 1),
    );
    if r.trigger.kind != TriggerKind::None && !r.trigger.value.trim().is_empty() {
        msg.push('\n');
        msg.push_str(&crate::i18n::tr("Gatilho: {}").replace("{}", &escape_html(r.trigger.value.trim())));
    }
    msg
}

pub fn format_test_message() -> String {
    format!(
        "<b>{}</b>\n{}",
        crate::i18n::tr("Prisma Lembretes"),
        crate::i18n::tr("Mensagem de teste enviada por {}.").replace("{}", &escape_html(&my_pc_name()))
    )
}

/// Extrai `parameters.retry_after` (JSON do Telegram) ou cabeçalho HTTP `Retry-After` em segundos limitados.
pub fn parse_retry_after_secs(json_body: &[u8], header_retry_after: Option<&str>) -> Option<u64> {
    if let Ok(v) = serde_json::from_slice::<serde_json::Value>(json_body) {
        if let Some(ra) = v.pointer("/parameters/retry_after") {
            if let Some(secs) = ra.as_u64() {
                return Some(secs.clamp(1, MAX_RETRY_AFTER_SECS));
            }
            if let Some(f) = ra.as_f64() {
                if f.is_finite() && f > 0.0 {
                    return Some((f.ceil() as u64).clamp(1, MAX_RETRY_AFTER_SECS));
                }
            }
        }
    }
    header_retry_after
        .and_then(|s| s.trim().parse::<u64>().ok())
        .map(|s| s.clamp(1, MAX_RETRY_AFTER_SECS))
}

fn call_with_429_backoff(http: &Http, verb: &str, url: &str, headers: &str, data: &[u8]) -> Result<Reply, String> {
    let mut total_slept = 0u64;
    for attempt in 0..=MAX_429_RETRIES {
        let reply = http.call(verb, url, headers, data)?;
        if reply.status != 429 || attempt == MAX_429_RETRIES {
            return Ok(reply);
        }
        let wait = parse_retry_after_secs(&reply.body, reply.header("retry-after")).unwrap_or(2);
        let budget_left = 45u64.saturating_sub(total_slept);
        if budget_left == 0 {
            return Ok(reply);
        }
        let sleep_secs = wait.min(budget_left);
        total_slept += sleep_secs;
        std::thread::sleep(Duration::from_secs(sleep_secs));
    }
    Err(crate::i18n::tr("Telegram 429: limite de envio atingido").into_owned())
}

/// Extrai o `chat_id` e nome/usuário mais recente de uma resposta JSON de `getUpdates`.
pub fn parse_latest_chat_from_updates(json_body: &[u8]) -> Result<DiscoveredChat, String> {
    let v: serde_json::Value = serde_json::from_slice(json_body)
        .map_err(|_| crate::i18n::tr("Resposta inválida do Telegram").into_owned())?;
    if v.get("ok").and_then(|x| x.as_bool()) != Some(true) {
        let desc = v.get("description").and_then(|d| d.as_str()).unwrap_or("falha ao consultar getUpdates");
        return Err(crate::i18n::tr("Telegram: {}").replace("{}", desc));
    }
    let Some(list) = v.get("result").and_then(|x| x.as_array()) else {
        return Err(
            crate::i18n::tr("Nenhuma mensagem recente encontrada. Envie /start para o seu bot no Telegram e tente novamente.")
                .into_owned(),
        );
    };
    let mut best: Option<(i64, DiscoveredChat)> = None;
    for upd in list {
        let update_id = upd.get("update_id").and_then(|x| x.as_i64()).unwrap_or(i64::MIN);
        let chat = upd
            .pointer("/message/chat")
            .or_else(|| upd.pointer("/edited_message/chat"))
            .or_else(|| upd.pointer("/channel_post/chat"))
            .or_else(|| upd.pointer("/edited_channel_post/chat"))
            .or_else(|| upd.pointer("/my_chat_member/chat"))
            .or_else(|| upd.pointer("/callback_query/message/chat"));
        let Some(chat) = chat else { continue };
        let chat_id = if let Some(n) = chat.get("id").and_then(|x| x.as_i64()) {
            n.to_string()
        } else if let Some(s) = chat.get("id").and_then(|x| x.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
            s.to_string()
        } else {
            continue;
        };
        let label = chat
            .get("title")
            .and_then(|x| x.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| {
                chat.get("username")
                    .and_then(|x| x.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|u| format!("@{u}"))
            })
            .or_else(|| {
                let first = chat.get("first_name").and_then(|x| x.as_str()).unwrap_or("").trim();
                let last = chat.get("last_name").and_then(|x| x.as_str()).unwrap_or("").trim();
                let full = format!("{first} {last}").trim().to_string();
                (!full.is_empty()).then_some(full)
            })
            .unwrap_or_else(|| "Chat".into());
        if best.as_ref().is_none_or(|(id, _)| update_id >= *id) {
            best = Some((update_id, DiscoveredChat { chat_id, label }));
        }
    }
    best.map(|(_, c)| c).ok_or_else(|| {
        crate::i18n::tr("Nenhuma mensagem recente encontrada. Envie /start para o seu bot no Telegram e tente novamente.")
            .into_owned()
    })
}

fn send_with_token(token: &str, chat_id: &str, html_text: &str) -> Result<(), String> {
    let chat = chat_id.trim();
    if chat.is_empty() {
        return Err(crate::i18n::tr("Informe o Chat ID de destino").into_owned());
    }
    let http = Http::new().ok_or_else(|| crate::i18n::tr("WinHTTP indisponível").into_owned())?;
    let url = format!("https://api.telegram.org/bot{token}/sendMessage");
    let body = serde_json::json!({
        "chat_id": chat,
        "text": html_text,
        "parse_mode": "HTML",
        "disable_web_page_preview": true,
    });
    // Nunca inclui `url` ou `token` em textos de erro.
    let reply = call_with_429_backoff(&http, "POST", &url, "Content-Type: application/json; charset=UTF-8\r\n", body.to_string().as_bytes())?;
    let v = reply.json();
    if reply.status == 200 && v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        return Ok(());
    }
    if reply.status == 429 {
        let ra = parse_retry_after_secs(&reply.body, reply.header("retry-after")).unwrap_or(5);
        return Err(crate::i18n::tr("Telegram 429: limite de envio atingido (tente em {}s)").replace("{}", &ra.to_string()));
    }
    let desc = v.get("description").and_then(|d| d.as_str()).unwrap_or("falha ao enviar");
    Err(crate::i18n::tr("Telegram {}: {}").replacen("{}", &reply.status.to_string(), 1).replacen("{}", desc, 1))
}

fn discover_with_token(token: &str) -> Result<DiscoveredChat, String> {
    let http = Http::new().ok_or_else(|| crate::i18n::tr("WinHTTP indisponível").into_owned())?;
    let url = format!("https://api.telegram.org/bot{token}/getUpdates?limit=100&timeout=0");
    // Nunca inclui `url` ou `token` em textos de erro.
    let reply = call_with_429_backoff(&http, "GET", &url, "", &[])?;
    if reply.status == 429 {
        let ra = parse_retry_after_secs(&reply.body, reply.header("retry-after")).unwrap_or(5);
        return Err(crate::i18n::tr("Telegram 429: limite atingido (tente em {}s)").replace("{}", &ra.to_string()));
    }
    if reply.status != 200 {
        let v = reply.json();
        let desc = v.get("description").and_then(|d| d.as_str()).unwrap_or("falha ao consultar getUpdates");
        return Err(crate::i18n::tr("Telegram {}: {}").replacen("{}", &reply.status.to_string(), 1).replacen("{}", desc, 1));
    }
    parse_latest_chat_from_updates(&reply.body)
}

/// Descobre o `chat_id` mais recente em background sem travar a UI.
pub fn discover_chat_id_async(cb: fn(Result<DiscoveredChat, String>)) {
    let spawned = std::thread::Builder::new().name("lembretes-tg-discover".into()).spawn(move || {
        let Some(token) = read_token() else {
            cb(Err(crate::i18n::tr("Token do bot não configurado no Cofre do Windows").into_owned()));
            return;
        };
        let res = discover_with_token(&token);
        if let Err(ref e) = res {
            crate::config::log(&format!("lembretes telegram discover: {e}"));
        }
        cb(res);
    });
    if spawned.is_err() {
        cb(Err(crate::i18n::tr("Não consegui iniciar consulta ao Telegram").into_owned()));
    }
}

/// Envia em uma thread separada para nunca travar a UI.
pub fn send_async(chat_id: String, html_text: String, notify_result: Option<fn(bool, String)>) {
    let _ = std::thread::Builder::new().name("lembretes-telegram".into()).spawn(move || {
        let Some(token) = read_token() else {
            if let Some(cb) = notify_result {
                cb(false, "Token do bot não configurado no Cofre do Windows".into());
            }
            return;
        };
        let res = send_with_token(&token, &chat_id, &html_text);
        match res {
            Ok(()) => {
                if let Some(cb) = notify_result {
                    cb(true, "Mensagem de teste enviada ✓".into());
                }
            }
            Err(e) => {
                crate::config::log(&format!("lembretes telegram: {e}"));
                if let Some(cb) = notify_result {
                    cb(false, e);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reminders::Importance;

    #[test]
    fn token_validation_and_html_escaping() {
        assert!(validate_token("").is_err());
        assert!(validate_token("sem_dois_pontos").is_err());
        assert!(validate_token("123:abc def").is_err());
        assert_eq!(validate_token(" 123456:AAH-teste ").unwrap(), "123456:AAH-teste");

        let r = Reminder {
            id: "1".into(),
            enabled: true,
            title: "A < B & C > D".into(),
            kind: "Trabalho".into(),
            importance: Importance::High,
            body: "Detalhes & nota".into(),
            due_utc: 1_700_000_000,
            snoozed_until_utc: None,
            last_fired_slot: None,
            last_ack_slot: None,
            repeat: super::super::Repeat::Once,
            trigger: super::super::Trigger { kind: TriggerKind::Url, mode: super::super::TriggerMode::Button, value: "https://exemplo.com?a=1&b=2".into() },
            telegram: true,
            fse: false,
            fse_override: None,
            updated_at: 1,
            updated_by: "pc".into(),
        };
        let msg = format_message(&r, "PC<Casa>");
        assert!(msg.contains("A &lt; B &amp; C &gt; D"));
        assert!(msg.contains("PC&lt;Casa&gt;"));
        assert!(msg.contains("https://exemplo.com?a=1&amp;b=2"));
    }

    #[test]
    fn retry_after_429_extracts_json_and_header_clamped() {
        let body = br#"{"ok":false,"error_code":429,"description":"Too Many Requests: retry after 12","parameters":{"retry_after":12}}"#;
        assert_eq!(parse_retry_after_secs(body, None), Some(12));

        let body_cap = br#"{"ok":false,"error_code":429,"parameters":{"retry_after":120}}"#;
        assert_eq!(parse_retry_after_secs(body_cap, None), Some(MAX_RETRY_AFTER_SECS));

        let body_float = br#"{"ok":false,"parameters":{"retry_after":2.4}}"#;
        assert_eq!(parse_retry_after_secs(body_float, None), Some(3));

        assert_eq!(parse_retry_after_secs(b"{}", Some("7")), Some(7));
        assert_eq!(parse_retry_after_secs(b"not-json", Some("0")), Some(1));
        assert_eq!(parse_retry_after_secs(b"not-json", None), None);
    }

    #[test]
    fn get_updates_extracts_latest_chat_id_and_label() {
        let payload = br#"{
            "ok": true,
            "result": [
                {"update_id": 100, "message": {"chat": {"id": 111111, "first_name": "Antigo"}}},
                {"update_id": 105, "message": {"chat": {"id": 1948273610, "username": "jael_dev", "first_name": "Jael"}}},
                {"update_id": 102, "channel_post": {"chat": {"id": -100999, "title": "Canal Antigo"}}}
            ]
        }"#;
        let found = parse_latest_chat_from_updates(payload).unwrap();
        assert_eq!(found, DiscoveredChat { chat_id: "1948273610".into(), label: "@jael_dev".into() });

        let group_payload = br#"{
            "ok": true,
            "result": [
                {"update_id": 200, "callback_query": {"message": {"chat": {"id": -100555, "title": "Casa Alertas"}}}}
            ]
        }"#;
        let grp = parse_latest_chat_from_updates(group_payload).unwrap();
        assert_eq!(grp, DiscoveredChat { chat_id: "-100555".into(), label: "Casa Alertas".into() });

        let empty = br#"{"ok": true, "result": []}"#;
        assert!(parse_latest_chat_from_updates(empty).is_err());

        let api_err = br#"{"ok": false, "description": "Unauthorized"}"#;
        assert!(parse_latest_chat_from_updates(api_err).unwrap_err().contains("Unauthorized"));
    }
}
