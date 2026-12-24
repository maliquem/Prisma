//! Despacho de diálogos do Windows e eventos de retorno para a janela hub.

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DELETE, VK_SHIFT};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use crate::app::{
    with, WM_ANALYZE_DONE, WM_CFG_EXPORT, WM_CFG_IMPORT, WM_DEL_KEY, WM_EQ_DEVICE, WM_EQ_DONE,
    WM_EQ_IN, WM_EQ_OUT, WM_FILES_WAKE, WM_PAD_IN, WM_PAD_OUT, WM_PALETTE_SHOT, WM_PASTE_KEY,
    WM_PICK, WM_PICK_BACKUP, WM_PICK_COPY, WM_PICK_DOWNLOADS, WM_PICK_FILES, WM_PICK_FS,
    WM_PICK_GAME, WM_PICK_GAMES, WM_PICK_METER, WM_PICK_MODS, WM_PICK_NV, WM_PICK_PAD,
    WM_PICK_RADIAL, WM_PICK_REMINDER, WM_PICK_RUN, WM_PICK_SHADER, WM_PICK_SND, WM_PICK_WIN,
    WM_POW_IN, WM_POW_OUT, WM_DOWNLOADS_WAKE, WM_REMINDERS_WAKE, WM_REPORT_DONE, WM_REPORT_PHOTO,
    WM_REPORT_ZIP,
};
use crate::capture;
use crate::pages::Page;
use crate::sys::{autostart, procs};

/// Trata mensagens de diálogo e conclusão de tarefas em segundo plano da `hub_proc`.
pub(crate) unsafe fn handle(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> Option<LRESULT> {
    let r = match m {
        WM_PICK_SND => {
            if let Some(path) = capture::choose_exe(h) {
                with(|a| {
                    a.cfg.snd_entry(&procs::exe_name(&path), &path);
                    a.cfg.save();
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_REPORT_PHOTO => {
            if let Some(path) = capture::choose_file(h, "Imagens", w!("*.png;*.jpg;*.jpeg;*.bmp;*.webp")) {
                with(|a| {
                    match capture::load_image(&path) {
                        Some((w, h, px)) => a.report.photo = Some(crate::report::Photo::new(w, h, px)),
                        None => a.toast.info("Não consegui abrir essa imagem"),
                    }
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_REPORT_DONE => {
            with(|a| a.invalidate());
            LRESULT(0)
        }
        WM_REPORT_ZIP => {
            if let Some(msg) = crate::pages::report::take_zip_toast() {
                with(|a| {
                    a.toast.info(&msg);
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PALETTE_SHOT => {
            if let Some(mh) = with(|a| a.main.as_ref().map(|m| m.hwnd)).flatten() {
                let _ = windows::Win32::Graphics::Gdi::UpdateWindow(mh);
            }
            with(|a| a.take_full_shot());
            LRESULT(0)
        }
        WM_POW_IN => {
            if let Some(path) = capture::choose_file(h, "Planos de energia", w!("*.pow")) {
                with(|a| {
                    let done = crate::sys::powerplan::import(&path).is_some();
                    a.refresh_plans();
                    a.toast.info(if done { "Plano importado" } else { "Não consegui importar esse arquivo" });
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_POW_OUT => {
            let plan = with(|a| a.plans.iter().find(|p| p.id == a.pw_sel).cloned()).flatten();
            if let Some(plan) = plan {
                if let Some(path) = capture::save_file(h, "Planos de energia", w!("*.pow"), w!("pow"), &plan.name) {
                    let done = crate::sys::powerplan::export(&path, &plan.id);
                    with(|a| {
                        let failed = if a.elevated { "Não consegui exportar o plano" } else { "Precisa do Prisma como administrador" };
                        a.toast.info(if done { "Plano exportado" } else { failed });
                    });
                }
            }
            LRESULT(0)
        }
        WM_PICK_WIN => {
            with(|a| a.show_picker());
            LRESULT(0)
        }
        WM_PICK_METER => {
            if let Some(path) = capture::choose_exe(h) {
                with(|a| {
                    a.add_meter_game(&procs::exe_name(&path), &path);
                    a.cfg.save();
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_GAME => {
            if let Some(path) = capture::choose_exe(h) {
                with(|a| {
                    let exe = procs::exe_name(&path);
                    if !a.cfg.hdr_games.iter().any(|g| g.exe.eq_ignore_ascii_case(&exe)) {
                        a.cfg.hdr_games.push(crate::config::HdrGame { exe, path, ..Default::default() });
                    }
                    a.cfg.save();
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PAD_OUT => {
            let p = with(|a| crate::pages::pad_profiles::current(a)).flatten();
            if let Some(p) = p {
                if let Some(path) = capture::save_file(h, "Perfis de controle", w!("*.txt"), w!("txt"), &p.name) {
                    let done = std::fs::write(&path, p.to_text()).is_ok();
                    with(|a| a.toast.info(if done { "Perfil exportado" } else { "Não consegui exportar o perfil" }));
                }
            }
            LRESULT(0)
        }
        WM_EQ_OUT => {
            if let Some((name, p)) = with(|a| crate::pages::equalizer::current(a)).flatten() {
                if let Some(path) = capture::save_file(h, "Perfis de equalizador", w!("*.txt"), w!("txt"), &name) {
                    let done = std::fs::write(&path, p.to_text()).is_ok();
                    with(|a| a.toast.info(if done { "Perfil exportado" } else { "Não consegui exportar o perfil" }));
                }
            }
            LRESULT(0)
        }
        WM_EQ_IN => {
            if let Some(path) = capture::choose_file(h, "Perfis de equalizador", w!("*.txt")) {
                // Arquivo de fora: tamanho limitado; o que não deu para ler fica de fora e é contado.
                let path = std::path::PathBuf::from(path);
                let r = crate::sys::eq::import_file(&path);
                let file = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
                with(|a| {
                    match r {
                        Ok((p, skipped)) => crate::pages::equalizer::imported(a, &file, p, skipped.len()),
                        Err(_) => a.toast.info("Não consegui ler esse arquivo"),
                    }
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_EQ_DONE => {
            with(|a| {
                crate::pages::equalizer::job_done(a, w.0 == 1);
                a.invalidate();
            });
            LRESULT(0)
        }
        WM_EQ_DEVICE => {
            with(|a| {
                if a.on(Page::Volume) {
                    a.eq_tick();
                }
            });
            LRESULT(0)
        }
        WM_PAD_IN => {
            if let Some(path) = capture::choose_file(h, "Perfis de controle", w!("*.txt")) {
                // Arquivo de fora: tamanho limitado e tudo conferido pelo `parse`.
                let p = std::fs::metadata(&path)
                    .ok()
                    .filter(|m| m.len() <= 256 * 1024)
                    .and_then(|_| std::fs::read_to_string(&path).ok())
                    .and_then(|t| crate::sys::remap::Profile::parse(&t));
                with(|a| {
                    match p {
                        Some(p) => crate::pages::pad_profiles::imported(a, p),
                        None => a.toast.info("Esse arquivo não é um perfil de controle do Prisma"),
                    }
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PASTE_KEY => {
            // Pasta que não é do disco (dentro de um .zip, Este Computador): o Ctrl+V volta para o
            // Explorer, que cola do jeito dele. O gancho deixa passar teclas enviadas por programa.
            match crate::sys::copy::explorer_folder(HWND(l.0 as *mut _)) {
                Some(dir) => {
                    if let Ok(ch) = std::process::Command::new(std::env::current_exe().unwrap_or_default()).arg(format!("--paste={}", dir.display())).spawn() {
                        let _ = unsafe { AllowSetForegroundWindow(ch.id()) };
                    }
                }
                None => crate::sys::copy::send_paste(),
            }
            LRESULT(0)
        }
        WM_DEL_KEY => {
            // Lixeira, biblioteca, dentro de um .zip, celular ou nada escolhido: o Shift+Del volta
            // para o Explorer. Os caminhos vão pela entrada do processo, que nenhum outro programa troca.
            match crate::sys::copy::explorer_selection(HWND(l.0 as *mut _)) {
                Some(items) => {
                    use std::io::Write;
                    let ch = std::process::Command::new(std::env::current_exe().unwrap_or_default()).arg("--erase").stdin(std::process::Stdio::piped()).spawn();
                    if let Ok(mut ch) = ch {
                        let _ = unsafe { AllowSetForegroundWindow(ch.id()) };
                        let list: String = items.iter().map(|p| format!("{}\n", p.display())).collect();
                        if let Some(mut pipe) = ch.stdin.take() {
                            let _ = pipe.write_all(list.as_bytes());
                        }
                    }
                }
                None => crate::sys::copy::send_keys(VK_SHIFT, VK_DELETE),
            }
            LRESULT(0)
        }
        WM_PICK_BACKUP => {
            if w.0 == crate::pages::backup::PICK_FILE {
                let paths = capture::choose_many(h, false);
                if !paths.is_empty() {
                    with(|a| {
                        crate::pages::backup::picked_files(a, &paths);
                        a.invalidate();
                    });
                }
            } else {
                let path = if w.0 == crate::pages::backup::PICK_CLIENT {
                    capture::choose_file(h, "JSON", w!("*.json"))
                } else if w.0 == crate::pages::backup::PICK_RECOVERY_FILE {
                    capture::choose_file(h, "TXT", w!("*.txt"))
                } else {
                    capture::choose_folder(h)
                };
                if let Some(path) = path {
                    with(|a| {
                        crate::pages::backup::picked(a, w.0, &path);
                        a.invalidate();
                    });
                }
            }
            LRESULT(0)
        }
        WM_PICK_REMINDER => {
            if let Some(path) = capture::choose_program(h) {
                with(|a| {
                    crate::pages::reminders::picked_exe(a, &path);
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_DOWNLOADS => {
            if let Some(path) = capture::choose_folder(h) {
                with(|a| {
                    crate::pages::downloads::folder_picked(a, std::path::PathBuf::from(path));
                });
            }
            LRESULT(0)
        }
        WM_DOWNLOADS_WAKE => {
            with(|a| {
                crate::downloads::notify::drain_pending();
                if a.page == Page::Downloads {
                    a.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_REMINDERS_WAKE => {
            with(|a| {
                crate::reminders::notify::drain_closed();
                if a.on(Page::Reminders) {
                    crate::reminders::tick(&mut a.toast);
                }
                crate::reminders::notify::drain_closed();
                if a.page == Page::Reminders {
                    a.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_FILES_WAKE => {
            crate::link::files_changed();
            with(|a| {
                a.poll_file_notices();
                if a.page == Page::Share && a.main.is_some() {
                    a.invalidate();
                }
            });
            LRESULT(0)
        }
        WM_ANALYZE_DONE => {
            with(|a| {
                if a.page != Page::Analyze {
                    crate::pages::analyze::drain_finished_bg(a);
                }
                a.invalidate();
            });
            LRESULT(0)
        }
        WM_PICK_FILES => {
            let paths = match w.0 {
                0 => capture::choose_many(h, false),
                1 => capture::choose_many(h, true),
                _ => capture::choose_folder(h).into_iter().collect(),
            };
            if !paths.is_empty() {
                with(|a| {
                    crate::pages::share::files_picked(a, w.0, paths);
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_COPY => {
            let paths = match w.0 {
                0 => capture::choose_many(h, false),
                1 => capture::choose_many(h, true),
                _ => capture::choose_folder(h).into_iter().collect(),
            };
            if !paths.is_empty() {
                with(|a| {
                    crate::pages::copies::picked(a, w.0, paths);
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_SHADER => {
            use crate::pages::shaders as shd;
            let path = match w.0 {
                shd::PICK_EXE => capture::choose_exe(h),
                shd::PICK_IMAGE => capture::choose_file(h, "Imagens", w!("*.png;*.jpg;*.jpeg;*.bmp;*.webp;*.jxr")),
                _ => capture::choose_file(h, "Presets de shader", w!("*.slangp")),
            };
            if let Some(path) = path {
                with(|a| {
                    shd::picked(a, w.0, path);
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_GAMES => {
            use crate::pages::games as gp;
            match w.0 {
                gp::ADD => {
                    if let Some(path) = capture::choose_file(h, "Programas", w!("*.exe;*.dll")) {
                        with(|a| gp::added(a, &path));
                    }
                }
                gp::SCAN => {
                    if let Some(dir) = capture::choose_folder(h) {
                        with(|a| crate::games::start_scan(dir.into(), a.hub.0 as isize));
                    }
                }
                _ => {}
            }
            with(|a| a.invalidate());
            LRESULT(0)
        }
        WM_PICK_RUN => {
            if let Some(path) = capture::choose_exe(h) {
                with(|a| {
                    crate::pages::shortcuts::set_program(a, w.0, &path);
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_RADIAL => {
            if let Some(path) = capture::choose_exe(h) {
                with(|a| {
                    crate::pages::controllers::set_radial_program(a, w.0.min(crate::sys::radial::ALL - 1), &path);
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_PAD => {
            if let Some(path) = capture::choose_exe(h) {
                with(|a| {
                    if w.0 == 1 {
                        crate::pages::pad_profiles::set_game(a, &path);
                    } else {
                        crate::pages::pad_profiles::set_program(a, &path);
                    }
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_NV => {
            if let Some(path) = capture::choose_exe(h) {
                with(|a| {
                    crate::pages::nvidia::add_game(a, &procs::exe_name(&path));
                    a.cfg.save();
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_FS => {
            if let Some(path) = capture::choose_exe(h) {
                with(|a| {
                    a.cfg.fs_note(&procs::exe_name(&path), &path);
                    a.cfg.save();
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK if w.0 == 1 => {
            if let Some(path) = capture::choose_exe(h) {
                with(|a| {
                    if autostart::add(&path) {
                        a.log(&format!("inicialização adicionou {path}"));
                        a.boot_items = autostart::list();
                        a.sort_boot(a.boot_sort);
                        a.invalidate();
                    }
                });
            }
            LRESULT(0)
        }
        WM_PICK if w.0 >= 2 => {
            if let Some(dir) = capture::choose_folder(h) {
                with(|a| {
                    if w.0 == 2 {
                        a.tool_src = dir;
                    } else {
                        a.tool_dst = dir;
                    }
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK_MODS => {
            // Pelo nome: com a janela de pastas aberta a lista ainda pode mudar e o índice apontar para outro jogo.
            let exe = with(|a| a.cfg.hdr_games.get(w.0).map(|g| g.exe.clone())).flatten();
            if let Some((exe, dir)) = exe.zip(capture::choose_folder(h)) {
                with(|a| {
                    let i = a.cfg.hdr_games.iter().position(|g| g.exe == exe);
                    if let Some(i) = i.filter(|_| crate::sys::inject::put_native(&dir)) {
                        a.cfg.hdr_games[i].mods = dir;
                        a.cfg.save();
                    } else {
                        a.toast.info("Não consegui gravar o gancho nessa pasta.");
                    }
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_PICK => {
            if let Some(dir) = capture::choose_folder(h) {
                with(|a| {
                    a.cfg.cap_dir = dir;
                    a.cfg.save();
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_CFG_EXPORT => {
            if let Some(mut path) = capture::save_file(h, "Pacotes do Prisma", w!("*.prisma-cfg.zip"), w!("prisma-cfg.zip"), "prisma-config") {
                let lower = path.to_ascii_lowercase();
                if !lower.ends_with(".prisma-cfg.zip") && !lower.ends_with(".zip") {
                    path.push_str(".prisma-cfg.zip");
                }
                with(|a| {
                    match crate::cfg_bundle::export_file(a, &path) {
                        Ok(n) => {
                            let msg = crate::i18n::tr("Configuração exportada ({n} funções)").replace("{n}", &n.to_string());
                            a.toast.info(&msg);
                        }
                        Err(e) => a.toast.info(&e),
                    }
                    a.invalidate();
                });
            }
            LRESULT(0)
        }
        WM_CFG_IMPORT if w.0 == 1 => {
            with(|a| {
                a.cfg_ui.loading = false;
                let res = a.cfg_ui.load_slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(res) = res {
                    match res {
                        Ok(p) => {
                            a.cfg_ui.preview = Some(p);
                            a.cfg_ui.last_result = None;
                        }
                        Err(e) => a.toast.info(&e),
                    }
                }
                a.invalidate();
            });
            LRESULT(0)
        }
        WM_CFG_IMPORT => {
            if let Some(path) = capture::choose_file(h, "Pacotes do Prisma", w!("*.prisma-cfg.zip;*.zip")) {
                with(|a| {
                    if a.cfg_ui.loading {
                        return;
                    }
                    a.cfg_ui.loading = true;
                    a.invalidate();
                    if !crate::cfg_bundle::start_load_preview(&a.cfg, path, a.cfg_ui.load_slot.clone(), h.0 as isize) {
                        a.cfg_ui.loading = false;
                        a.toast.info("Não consegui ler o pacote em segundo plano");
                        a.invalidate();
                    }
                });
            }
            LRESULT(0)
        }
        _ => return None,
    };
    Some(r)
}
