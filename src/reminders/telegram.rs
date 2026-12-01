//! Bot do Telegram para Lembretes: envio assíncrono via WinHTTP (`api.telegram.org`) e
//! token salvo apenas no Gerenciador de Credenciais do Windows (`Prisma/lembretes/telegram`),
//! nunca gravado em `config.ini`, JSON ou logs.

use windows::core::{HSTRING, PWSTR};
use windows::Win32::Security::Credentials::*;

use crate::backup::http::Http;

use super::{fmt_datetime, my_pc_name, Reminder, TriggerKind};

const CRED_TARGET: &str = "Prisma/lembretes/telegram";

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

fn send_with_token(token: &str, chat_id: &str, html_text: &str) -> Result<(), String> {
    let chat = chat_id.trim();
    if chat.is_empty() {
        return Err("Informe o Chat ID de destino".into());
    }
    let http = Http::new().ok_or_else(|| "WinHTTP indisponível".to_string())?;
    let url = format!("https://api.telegram.org/bot{token}/sendMessage");
    let body = serde_json::json!({
        "chat_id": chat,
        "text": html_text,
        "parse_mode": "HTML",
        "disable_web_page_preview": true,
    });
    // Nunca inclui `url` ou `token` em textos de erro.
    let reply = http.call("POST", &url, "Content-Type: application/json; charset=UTF-8\r\n", body.to_string().as_bytes())?;
    let v = reply.json();
    if reply.status == 200 && v.get("ok").and_then(|x| x.as_bool()) == Some(true) {
        return Ok(());
    }
    let desc = v.get("description").and_then(|d| d.as_str()).unwrap_or("falha ao enviar");
    Err(crate::i18n::tr("Telegram {}: {}").replacen("{}", &reply.status.to_string(), 1).replacen("{}", desc, 1))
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
}
