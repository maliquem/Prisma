//! Esconde o cursor do Windows enquanto o mouse está na tela de outro PC (Mouse e teclado).
//!
//! O Windows não tem um "esconder o cursor" para o sistema todo: cada cursor padrão vira um
//! cursor transparente, e o tema do Windows volta com `SPI_SETCURSORS`. Uma marca com o número
//! do processo fica na pasta deste usuário enquanto o cursor está escondido: se o processo cair
//! sem devolver, o Prisma vê a marca e devolve o cursor.

#[cfg(not(test))]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use windows::Win32::UI::WindowsAndMessaging::*;

#[cfg(not(test))]
static HIDDEN: AtomicBool = AtomicBool::new(false);

/// Os cursores padrão do Windows (OCR_NORMAL, OCR_IBEAM, OCR_WAIT e os outros).
#[cfg(not(test))]
const CURSORS: [u32; 16] = [32512, 32513, 32514, 32515, 32516, 32642, 32643, 32644, 32645, 32646, 32648, 32649, 32650, 32651, 32671, 32672];

const MARK: &str = "cursor-escondido.txt";

/// Na pasta em que este processo escreve: a do serviço só para o ajudante SYSTEM (para a conta ela
/// é só leitura, e o Mouse e teclado daqui, aberto pela conta, não deixaria a marca).
fn mark() -> std::path::PathBuf {
    let dir = if super::SERVICE.load(Ordering::Relaxed) { super::service_dir() } else { super::user_dir() };
    dir.join(MARK)
}

/// Esconde o cursor deste PC. Sem efeito se já está escondido.
/// Os testes não mexem no cursor de verdade.
pub fn hide() {
    #[cfg(not(test))]
    {
        if HIDDEN.swap(true, Ordering::SeqCst) {
            return;
        }
        let mark = mark();
        if let Some(d) = mark.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(&mark, std::process::id().to_string());
        // Máscara AND toda em 1 e XOR toda em 0: o pixel fica como está, ou seja, invisível.
        let and = [0xFFu8; 32 * 4];
        let xor = [0u8; 32 * 4];
        unsafe {
            let inst = windows::Win32::System::LibraryLoader::GetModuleHandleW(None).ok().map(|m| m.into());
            for id in CURSORS {
                // O Windows fica com o cursor passado: um novo para cada um.
                if let Ok(c) = CreateCursor(inst, 0, 0, 32, 32, and.as_ptr() as _, xor.as_ptr() as _) {
                    let _ = SetSystemCursor(c, SYSTEM_CURSOR_ID(id));
                }
            }
        }
    }
}

/// Devolve o cursor do tema do Windows. Sem efeito se não está escondido.
/// Os testes não mexem no cursor de verdade.
pub fn show() {
    #[cfg(not(test))]
    {
        if !HIDDEN.swap(false, Ordering::SeqCst) {
            return;
        }
        restore();
    }
}

#[cfg(not(test))]
fn restore() {
    restore_at(&mark());
}

#[cfg(not(test))]
fn restore_system_cursors() {
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            SPI_SETCURSORS,
            0,
            None,
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
}

#[cfg(not(test))]
fn restore_at(mark: &std::path::Path) {
    restore_system_cursors();
    let _ = std::fs::remove_file(mark);
}

/// Se o processo que escondeu o cursor não roda mais, devolve o cursor. O Prisma olha a marca da
/// conta; a do ajudante (pasta só leitura para a conta) o ajudante devolve quando abre de novo.
/// Os testes não mexem no cursor de verdade.
pub fn restore_orphan() {
    #[cfg(not(test))]
    restore_orphan_with(&mark(), restore_system_cursors);
}

fn restore_orphan_with(mark: &std::path::Path, on_restore: impl FnOnce()) {
    let Ok(text) = std::fs::read_to_string(mark) else { return };
    let alive = text.trim().parse::<u32>().ok().is_some_and(|pid| unsafe {
        use windows::Win32::System::Threading::*;
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                let mut code = 0u32;
                let running = GetExitCodeProcess(h, &mut code).is_ok() && code == 259;
                let _ = windows::Win32::Foundation::CloseHandle(h);
                running
            }
            Err(_) => false,
        }
    });
    if !alive {
        on_restore();
        let _ = std::fs::remove_file(mark);
    }
}

#[cfg(test)]
pub(super) fn mark_exists() -> bool {
    mark().exists()
}

/// Confere que o `IDC_ARROW` ao vivo tem aparência visível (não foi trocado pelo cursor
/// transparente criado por `hide()`: `hbmColor` nulo, AND todo `0xFF`, XOR todo `0x00`).
#[cfg(test)]
pub(super) fn arrow_cursor_is_visible() -> bool {
    use windows::Win32::Graphics::Gdi::{DeleteObject, GetBitmapBits, GetObjectW, BITMAP, HBITMAP};

    struct IconInfoGuard(ICONINFO);
    impl Drop for IconInfoGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.0.hbmColor.is_invalid() {
                    let _ = DeleteObject(self.0.hbmColor.into());
                }
                if !self.0.hbmMask.is_invalid() {
                    let _ = DeleteObject(self.0.hbmMask.into());
                }
            }
        }
    }

    unsafe fn bitmap_bytes(bm: HBITMAP) -> (BITMAP, Vec<u8>) {
        assert!(!bm.is_invalid(), "HBITMAP invalido");
        let mut info = BITMAP::default();
        let got = GetObjectW(
            bm.into(),
            i32::try_from(std::mem::size_of::<BITMAP>()).expect("BITMAP size fits i32"),
            Some(&mut info as *mut _ as *mut _),
        );
        assert!(got > 0, "GetObjectW");
        let total = (info.bmWidthBytes.max(0) as usize) * (info.bmHeight.max(0) as usize);
        assert!(total > 0, "bitmap vazio");
        let total_i32 = i32::try_from(total).expect("bitmap size fits i32");
        let mut buf = vec![0u8; total];
        let copied = GetBitmapBits(bm, total_i32, buf.as_mut_ptr() as *mut _);
        assert_eq!(copied as usize, total, "GetBitmapBits");
        (info, buf)
    }

    unsafe {
        let cursor = LoadCursorW(None, IDC_ARROW).expect("LoadCursorW(IDC_ARROW)");
        let mut ii = ICONINFO::default();
        assert!(GetIconInfo(HICON(cursor.0), &mut ii).is_ok(), "GetIconInfo");
        let guard = IconInfoGuard(ii);
        let (_, mask) = bitmap_bytes(guard.0.hbmMask);
        if guard.0.hbmColor.is_invalid() {
            let half = mask.len() / 2;
            // Monocromático: (AND != 0xFF) desenha pixel ou (XOR != 0x00) inverte pixel.
            mask[..half].iter().any(|&b| b != 0xFF) || mask[half..].iter().any(|&b| b != 0x00)
        } else {
            if mask.iter().any(|&b| b != 0xFF) {
                return true;
            }
            let (bm_color, color) = bitmap_bytes(guard.0.hbmColor);
            if bm_color.bmBitsPixel == 32 {
                color.chunks_exact(4).any(|px| px[3] != 0)
            } else {
                color.iter().any(|&b| b != 0)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_fica_onde_a_conta_escreve() {
        // Fora do ajudante, mesmo com o serviço instalado: a pasta da conta, que ela pode gravar.
        assert!(!super::super::SERVICE.load(Ordering::Relaxed));
        assert_eq!(mark(), super::super::user_dir().join(MARK));
    }

    #[test]
    fn hide_e_show_em_teste_nao_tocam_cursor_nem_marca() {
        assert!(!mark_exists(), "estado inicial deve estar sem marca orfa");
        super::hide();
        assert!(!mark_exists(), "cursor::hide() em teste nao pode gravar cursor-escondido.txt");
        assert!(
            arrow_cursor_is_visible(),
            "cursor::hide() em teste nao pode tornar IDC_ARROW transparente"
        );
        super::show();
        assert!(!mark_exists(), "cursor::show() em teste nao pode gravar marca");
        assert!(
            arrow_cursor_is_visible(),
            "IDC_ARROW deve seguir visivel apos cursor::show() em teste"
        );
    }

    #[test]
    fn marca_de_processo_vivo_fica_e_de_morto_devolve() {
        let dir = std::env::temp_dir().join(format!("prisma-cursor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mark = dir.join(MARK);
        std::fs::write(&mark, std::process::id().to_string()).unwrap();
        let mut restored = 0usize;
        restore_orphan_with(&mark, || restored += 1);
        assert!(mark.exists(), "o processo que escondeu ainda roda");
        assert_eq!(restored, 0);
        // Um número que não é de processo nenhum (os números do Windows são múltiplos de 4).
        // Usa callback isolado para não disparar `SPI_SETCURSORS` global enquanto testes de cursor rodam em paralelo.
        std::fs::write(&mark, "4294967293").unwrap();
        restore_orphan_with(&mark, || restored += 1);
        assert!(!mark.exists(), "processo morto: o cursor volta e a marca sai");
        assert_eq!(restored, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
