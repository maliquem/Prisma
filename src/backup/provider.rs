//! O que um serviço de nuvem precisa saber fazer. Um provedor = um arquivo (`gdrive.rs` hoje; OneDrive pelo
//! Graph e Dropbox pela API v2 depois). Fase 1 usa `mkdir`, `list` e `upload`; `trash` já existe para a fase 2.

use std::fs::File;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::Path;

/// Um item na nuvem.
#[derive(Clone, Debug, Default)]
pub struct Remote {
    pub id: String,
    pub name: String,
    pub dir: bool,
    pub size: u64,
    /// SHA-256 em hexa minúsculo, vazio quando o provedor não dá (ou ainda não calculou).
    pub sha256: String,
}

/// Um arquivo a enviar. `id` presente: troca o conteúdo do que já existe (mantém o histórico de versões).
pub struct Up<'a> {
    pub path: &'a Path,
    pub name: &'a str,
    pub parent: &'a str,
    pub id: Option<&'a str>,
    pub size: u64,
    /// FILETIME (100 ns desde 1601, UTC) da última escrita.
    pub mtime: u64,
}

/// Ligação do envio com o motor: `sent` soma bytes (negativo quando um pedaço volta), `hold` segura enquanto
/// está em pausa.
pub struct Ctl<'a> {
    pub sent: &'a (dyn Fn(i64) + Sync),
    pub hold: &'a (dyn Fn() + Sync),
}

pub trait Provider: Send + Sync {
    /// Id da raiz da conta.
    fn root(&self) -> &str;
    /// Acha a pasta `name` dentro de `parent`, ou cria. Devolve o id.
    fn mkdir(&self, parent: &str, name: &str) -> Result<String, String>;
    /// Filhos diretos de `parent`, fora os da lixeira.
    fn list(&self, parent: &str) -> Result<Vec<Remote>, String>;
    /// Envia e devolve o item criado e o SHA-256 lido do disco durante o envio. Confere o hash do servidor
    /// quando ele já vem na resposta.
    fn upload(&self, up: &Up, ctl: &Ctl) -> Result<(Remote, [u8; 32]), String>;
    /// Manda para a lixeira do serviço (nunca apaga de vez).
    #[allow(dead_code)]
    fn trash(&self, id: &str) -> Result<(), String>;
}

/// Erro de arquivo mudando enquanto era lido: o motor põe de volta na fila.
pub const CHANGED: &str = "o arquivo mudou durante o envio";

/// Leitura do arquivo para envio, por posição, com o SHA-256 feito na mesma passada. Um pedaço reenviado
/// (depois de falha) não entra duas vezes no hash.
pub struct Source {
    f: File,
    sha: crate::sys::Sha,
    hashed: u64,
    size: u64,
}

impl Source {
    /// Abre com compartilhamento total: o arquivo pode estar aberto em outro programa.
    pub fn open(path: &Path, size: u64) -> std::io::Result<Source> {
        let f = std::fs::OpenOptions::new().read(true).share_mode(7).open(path)?;
        Ok(Source { f, sha: crate::sys::Sha::new()?, hashed: 0, size })
    }

    pub fn read_at(&mut self, pos: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let want = buf.len().min(self.size.saturating_sub(pos) as usize);
        let mut n = 0;
        while n < want {
            match self.f.seek_read(&mut buf[n..want], pos + n as u64)? {
                0 => break,
                k => n += k,
            }
        }
        if pos <= self.hashed && pos + n as u64 > self.hashed {
            self.sha.add(&buf[(self.hashed - pos) as usize..n])?;
            self.hashed = pos + n as u64;
        }
        Ok(n)
    }

    /// O hash, se o arquivo inteiro passou pela leitura.
    pub fn finish(&self) -> Option<[u8; 32]> {
        (self.hashed == self.size).then(|| self.sha.finish().ok()).flatten()
    }

    /// Lê tudo só para o hash (arquivo com mesmo tamanho e data diferente: talvez nem tenha mudado).
    pub fn hash(path: &Path, size: u64) -> std::io::Result<[u8; 32]> {
        let mut s = Source::open(path, size)?;
        let mut buf = vec![0u8; 1 << 20];
        let mut pos = 0;
        while pos < size {
            match s.read_at(pos, &mut buf)? {
                0 => break,
                n => pos += n as u64,
            }
        }
        s.finish().ok_or_else(|| std::io::Error::other(CHANGED))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_com_pedaco_reenviado() {
        let dir = std::env::temp_dir().join(format!("prisma-backup-src-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("a.bin");
        let data: Vec<u8> = (0..3000u32).map(|i| (i * 7) as u8).collect();
        std::fs::write(&p, &data).unwrap();
        let mut s = Source::open(&p, 3000).unwrap();
        let mut b = [0u8; 1000];
        s.read_at(0, &mut b).unwrap();
        s.read_at(1000, &mut b).unwrap();
        // Volta para 500 (o servidor só recebeu até ali) e segue.
        s.read_at(500, &mut b).unwrap();
        s.read_at(1500, &mut b).unwrap();
        s.read_at(2500, &mut b).unwrap();
        assert_eq!(s.finish(), crate::sys::Sha::digest(&data));
        assert_eq!(Source::hash(&p, 3000).ok(), crate::sys::Sha::digest(&data));
        // Mais curto que o esperado: sem hash.
        assert!(Source::hash(&p, 4000).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
