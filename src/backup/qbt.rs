//! Cliente mínimo da WebUI API v2 do qBittorrent (local, via WinHTTP sem proxy).
//! Suporta qBittorrent 4.x (`/resume`, `/pause`) e 5.x (`/start`, `/stop`), além de login
//! automático com cookie `SID` quando a autenticação em localhost não está dispensada.

use std::sync::Mutex;

use super::http::{enc, Http, Reply};

/// Quantos índices de arquivo mandar por pedido `filePrio` (evita estourar limite de formulário em torrents gigantes).
const PRIO_BATCH: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub struct TorrentInfo {
    pub hash: String,
    pub name: String,
    pub save_path: String,
    pub size: u64,
    pub state: String,
    pub progress: f64,
    pub dlspeed: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TorrentFile {
    pub index: u32,
    /// Caminho relativo dentro do torrent normalizado com `\`.
    pub name: String,
    pub size: u64,
    pub progress: f64,
    pub priority: u8,
}

pub struct Client {
    http: Http,
    base: String,
    user: String,
    pass: String,
    sid: Mutex<Option<String>>,
}

impl Client {
    pub fn new(base: &str, user: &str, pass: &str) -> Result<Self, String> {
        let base = base.trim().trim_end_matches('/').to_string();
        if !base.starts_with("http://") && !base.starts_with("https://") {
            return Err("Endereço do qBittorrent deve começar com http:// ou https://.".into());
        }
        let http = Http::local().ok_or("Não consegui abrir a sessão WinHTTP local.")?;
        Ok(Self { http, base, user: user.trim().to_string(), pass: pass.to_string(), sid: Mutex::new(None) })
    }

    fn login(&self) -> Result<(), String> {
        if self.user.is_empty() && self.pass.is_empty() {
            return Err("qBittorrent pediu login — informe usuário/senha ou ative 'Ignorar autenticação em localhost' na Web UI.".into());
        }
        let form = format!("username={}&password={}", enc(&self.user), enc(&self.pass));
        let headers = format!("Content-Type: application/x-www-form-urlencoded\r\nReferer: {}\r\n", self.base);
        let r = self.http.call("POST", &format!("{}/api/v2/auth/login", self.base), &headers, form.as_bytes())?;
        let text = String::from_utf8_lossy(&r.body);
        if r.status != 200 || !text.trim().eq_ignore_ascii_case("ok.") {
            return Err("Login recusado pelo qBittorrent (usuário ou senha incorretos).".into());
        }
        if let Some(sid) = r.cookie("SID") {
            *self.sid.lock().unwrap_or_else(|e| e.into_inner()) = Some(sid);
        }
        Ok(())
    }

    fn call_once(&self, verb: &str, path: &str, form: Option<&str>) -> Result<Reply, String> {
        let mut headers = format!("Referer: {}\r\n", self.base);
        if let Some(sid) = self.sid.lock().unwrap_or_else(|e| e.into_inner()).as_deref() {
            headers.push_str(&format!("Cookie: SID={sid}\r\n"));
        }
        let data = if let Some(body) = form {
            headers.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
            body.as_bytes()
        } else {
            &[]
        };
        self.http.call(verb, &format!("{}{path}", self.base), &headers, data)
    }

    fn request(&self, verb: &str, path: &str, form: Option<&str>) -> Result<Reply, String> {
        let r = self.call_once(verb, path, form)?;
        if r.status == 403 {
            self.login()?;
            let r2 = self.call_once(verb, path, form)?;
            if r2.status == 403 {
                return Err("qBittorrent recusou acesso (403).".into());
            }
            return Ok(r2);
        }
        Ok(r)
    }

    pub fn version(&self) -> Result<String, String> {
        let r = self.request("GET", "/api/v2/app/version", None)?;
        if r.status != 200 {
            return Err(format!("qBittorrent respondeu HTTP {}.", r.status));
        }
        Ok(String::from_utf8_lossy(&r.body).trim().to_string())
    }

    pub fn torrents(&self) -> Result<Vec<TorrentInfo>, String> {
        let r = self.request("GET", "/api/v2/torrents/info", None)?;
        if r.status != 200 {
            return Err(format!("qBittorrent: falha ao listar torrents (HTTP {}).", r.status));
        }
        parse_torrents(&r.body)
    }

    pub fn files(&self, hash: &str) -> Result<Vec<TorrentFile>, String> {
        let r = self.request("GET", &format!("/api/v2/torrents/files?hash={}", enc(hash)), None)?;
        if r.status != 200 {
            return Err(format!("qBittorrent: falha ao listar arquivos do torrent (HTTP {}).", r.status));
        }
        parse_files(&r.body)
    }

    /// Define a prioridade (`0` = não baixar, `1` = normal) de um conjunto de arquivos, em lotes seguros.
    pub fn set_file_prio(&self, hash: &str, indices: &[u32], prio: u8) -> Result<(), String> {
        if indices.is_empty() {
            return Ok(());
        }
        for chunk in indices.chunks(PRIO_BATCH) {
            let body = build_prio_form(hash, chunk, prio);
            let r = self.request("POST", "/api/v2/torrents/filePrio", Some(&body))?;
            if r.status != 200 {
                return Err(format!("qBittorrent: falha ao ajustar prioridade (HTTP {}).", r.status));
            }
        }
        Ok(())
    }

    /// Inicia/retoma o torrent (tenta `/start` do qBittorrent 5.x, com fallback para `/resume` do 4.x).
    pub fn start(&self, hash: &str) -> Result<(), String> {
        let body = format!("hashes={}", enc(hash));
        let r = self.request("POST", "/api/v2/torrents/start", Some(&body))?;
        if r.status == 404 {
            let r2 = self.request("POST", "/api/v2/torrents/resume", Some(&body))?;
            if r2.status != 200 {
                return Err(format!("qBittorrent: falha ao iniciar torrent (HTTP {}).", r2.status));
            }
            return Ok(());
        }
        if r.status != 200 {
            return Err(format!("qBittorrent: falha ao iniciar torrent (HTTP {}).", r.status));
        }
        Ok(())
    }

    /// Para/pausa o torrent (tenta `/stop` do qBittorrent 5.x, com fallback para `/pause` do 4.x).
    pub fn stop(&self, hash: &str) -> Result<(), String> {
        let body = format!("hashes={}", enc(hash));
        let r = self.request("POST", "/api/v2/torrents/stop", Some(&body))?;
        if r.status == 404 {
            let r2 = self.request("POST", "/api/v2/torrents/pause", Some(&body))?;
            if r2.status != 200 {
                return Err(format!("qBittorrent: falha ao pausar torrent (HTTP {}).", r2.status));
            }
            return Ok(());
        }
        if r.status != 200 {
            return Err(format!("qBittorrent: falha ao pausar torrent (HTTP {}).", r.status));
        }
        Ok(())
    }
}

pub fn norm_rel(raw: &str) -> String {
    raw.replace('/', "\\").trim_start_matches('\\').to_string()
}

fn build_prio_form(hash: &str, indices: &[u32], prio: u8) -> String {
    let mut ids = String::with_capacity(indices.len() * 5);
    for (i, id) in indices.iter().enumerate() {
        if i > 0 {
            ids.push('|');
        }
        ids.push_str(&id.to_string());
    }
    format!("hash={}&id={}&priority={prio}", enc(hash), enc(&ids))
}

fn parse_torrents(body: &[u8]) -> Result<Vec<TorrentInfo>, String> {
    let arr: Vec<serde_json::Value> = serde_json::from_slice(body).map_err(|_| "Resposta inválida de torrents do qBittorrent.")?;
    let mut out = Vec::with_capacity(arr.len());
    for v in arr {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or_default().to_string();
        let hash = s("hash");
        if hash.is_empty() {
            continue;
        }
        out.push(TorrentInfo {
            hash,
            name: s("name"),
            save_path: s("save_path"),
            size: v.get("total_size").or_else(|| v.get("size")).and_then(|x| x.as_u64()).unwrap_or(0),
            state: s("state"),
            progress: v.get("progress").and_then(|x| x.as_f64()).unwrap_or(0.0),
            dlspeed: v.get("dlspeed").and_then(|x| x.as_u64()).unwrap_or(0),
        });
    }
    Ok(out)
}

fn parse_files(body: &[u8]) -> Result<Vec<TorrentFile>, String> {
    let arr: Vec<serde_json::Value> = serde_json::from_slice(body).map_err(|_| "Resposta inválida de arquivos do qBittorrent.")?;
    let mut out = Vec::with_capacity(arr.len());
    for (pos, v) in arr.into_iter().enumerate() {
        let index = v.get("index").and_then(|x| x.as_u64()).map_or(pos as u32, |n| n as u32);
        let name = norm_rel(v.get("name").and_then(|x| x.as_str()).unwrap_or_default());
        if name.is_empty() {
            continue;
        }
        out.push(TorrentFile {
            index,
            name,
            size: v.get("size").and_then(|x| x.as_u64()).unwrap_or(0),
            progress: v.get("progress").and_then(|x| x.as_f64()).unwrap_or(0.0),
            priority: v.get("priority").and_then(|x| x.as_u64()).unwrap_or(0) as u8,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_torrents_e_files() {
        let t_json = br#"[{"hash":"abc123","name":"Jogos Retro","save_path":"D:\\Downloads","total_size":10995116277760,"state":"stoppedDL","progress":0.0,"dlspeed":0}]"#;
        let ts = parse_torrents(t_json).unwrap();
        assert_eq!(ts.len(), 1);
        assert_eq!(ts[0].hash, "abc123");
        assert_eq!(ts[0].size, 10_995_116_277_760);

        // Com `index` explícito e sem `index` (fallback para posição).
        let f_json = br#"[
            {"index":5,"name":"PS1/Castlevania.chd","size":500000000,"progress":1.0,"priority":1},
            {"name":"/PS2/Shadow.iso","size":2500000000,"progress":0.25,"priority":0}
        ]"#;
        let fs = parse_files(f_json).unwrap();
        assert_eq!(fs.len(), 2);
        assert_eq!(fs[0].index, 5);
        assert_eq!(fs[0].name, "PS1\\Castlevania.chd");
        assert_eq!(fs[1].index, 1);
        assert_eq!(fs[1].name, "PS2\\Shadow.iso");
    }

    #[test]
    fn monta_form_file_prio() {
        let f = build_prio_form("h1", &[3, 10, 42], 1);
        assert_eq!(f, "hash=h1&id=3%7C10%7C42&priority=1");
    }
}
