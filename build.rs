fn main() {
    println!("cargo:rerun-if-changed=res/prisma.ico");
    println!("cargo:rerun-if-changed=res/prisma.manifest");
    println!("cargo:rerun-if-changed=res/en.tsv");
    let mut res = winresource::WindowsResource::new();
    res.set_icon("res/prisma.ico");
    res.set_manifest_file("res/prisma.manifest");
    res.compile().expect("falha ao compilar recursos");
    // Windows N não traz o Media Foundation: só a gravação fica de fora, o resto abre.
    // O dbghelp só é preciso se o programa cair, o WinHTTP ao procurar atualização, o mscms na aba HDR, o secur32 ao criar tarefas e o version depois de atualizar.
    for dll in ["mfplat.dll", "mf.dll", "mfreadwrite.dll", "dbghelp.dll", "winhttp.dll", "mscms.dll", "secur32.dll", "version.dll"] {
        println!("cargo:rustc-link-arg=/DELAYLOAD:{dll}");
    }
    println!("cargo:rustc-link-arg=delayimp.lib");
    // As DLLs da abertura vêm só da System32: na versão portátil, um version.dll baixado para a
    // mesma pasta rodaria dentro do Prisma. As carregadas depois ficam com o `main`.
    println!("cargo:rustc-link-arg=/DEPENDENTLOADFLAG:0x800");
    build_hook();
    build_shader_hook();
    build_apo();
}

/// Localiza `target/<perfil>` (ou `target/<alvo>/<perfil>`) a partir de `OUT_DIR` sem depender de profundidade fixa,
/// inclusive em perfis customizados (`fast-release` herda `PROFILE=release`) e layout `build/prisma/<hash>/out`.
fn resolve_profile_dir(out_dir: &std::path::Path, profile: &str) -> std::path::PathBuf {
    let prof_os = std::ffi::OsStr::new(profile);
    out_dir
        .ancestors()
        .find(|p| p.file_name() == Some(prof_os) && p.join("build").is_dir())
        .or_else(|| out_dir.ancestors().find(|p| p.join("build").is_dir()))
        .or_else(|| out_dir.ancestors().nth(3))
        .expect("pasta do perfil em target/")
        .to_path_buf()
}

/// Pasta persistente em `%TEMP%\prisma_cargo_target\subcrates\<nome>` para manter deps quentes
/// sem engordar `target/` dentro do repositório; cai para `OUT_DIR` se `%TEMP%` falhar.
fn subcrate_cache_dir(out_dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir()
        .join("prisma_cargo_target")
        .join("subcrates")
        .join(name);
    if std::fs::create_dir_all(&dir).is_ok() {
        dir
    } else {
        out_dir.join(name)
    }
}

/// Coleta recursiva e determinística de `(caminho_normalizado, tamanho, mtime_ns)` para carimbo `.stamp`.
fn collect_stamp_entries(path: &std::path::Path, out: &mut Vec<(String, u64, u128)>) {
    let Ok(meta) = std::fs::metadata(path) else { return };
    if meta.is_file() {
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        out.push((path.to_string_lossy().replace('\\', "/"), meta.len(), mtime));
    } else if meta.is_dir() {
        let Ok(rd) = std::fs::read_dir(path) else { return };
        for entry in rd.flatten() {
            let name = entry.file_name();
            if name == "target" || name == ".git" {
                continue;
            }
            collect_stamp_entries(&entry.path(), out);
        }
    }
}

fn compute_source_stamp(paths: &[&str], extra: &str) -> String {
    let mut entries = Vec::new();
    for p in paths {
        collect_stamp_entries(std::path::Path::new(p), &mut entries);
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h1 ^= b as u64;
            h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
            h2 = h2.wrapping_mul(0x0000_0100_0000_01b3) ^ (b as u64).wrapping_add(0x517c_c1b7_2722_0a95);
        }
    };
    mix(extra.as_bytes());
    mix(&[0xff]);
    let mut total_bytes: u64 = 0;
    for (rel, len, mtime) in &entries {
        total_bytes = total_bytes.wrapping_add(*len);
        mix(rel.as_bytes());
        mix(&len.to_le_bytes());
        mix(&mtime.to_le_bytes());
        mix(&[0xfe]);
    }
    format!("v1:{extra}:{}:{total_bytes}:{h1:016x}:{h2:016x}", entries.len())
}

fn stamp_matches(stamp_path: &std::path::Path, expected: &str) -> bool {
    std::fs::read_to_string(stamp_path).is_ok_and(|cur| cur == expected)
}

/// Copia artefato preservando mtime do destino quando conteúdo já é idêntico (evita re-disparar `include_bytes!`).
fn mirror_artifact(from: &std::path::Path, to: &std::path::Path) {
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent).unwrap_or_else(|e| panic!("criar {}: {e}", parent.display()));
    }
    let unchanged = match (std::fs::metadata(from), std::fs::metadata(to)) {
        (Ok(a), Ok(b)) if a.len() == b.len() => {
            match (std::fs::read(from), std::fs::read(to)) {
                (Ok(ba), Ok(bb)) => ba == bb,
                _ => false,
            }
        }
        _ => false,
    };
    if !unchanged {
        std::fs::copy(from, to).unwrap_or_else(|e| panic!("copiar {} -> {}: {e}", from.display(), to.display()));
    }
}

/// O motor do equalizador (APO) também vai embutido, com `Cargo.lock` travado no repositório.
fn build_apo() {
    let watched = [
        "crates/prisma-apo/src",
        "crates/prisma-apo/Cargo.toml",
        "crates/prisma-apo/Cargo.lock",
        "crates/prisma-eq/src",
        "crates/prisma-eq/Cargo.toml",
    ];
    for p in watched {
        println!("cargo:rerun-if-changed={p}");
    }
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let cache = subcrate_cache_dir(&out_dir, "apo");
    let built_dll = cache.join("release").join("prisma_apo.dll");
    let stamp_path = cache.join(".stamp");
    let stamp = compute_source_stamp(&watched, "apo:release");
    if !(stamp_matches(&stamp_path, &stamp) && built_dll.is_file()) {
        let mut cmd = std::process::Command::new(std::env::var("CARGO").unwrap());
        cmd.args(["build", "--release", "--lib", "--manifest-path", "crates/prisma-apo/Cargo.toml", "--target-dir"])
            .arg(&cache);
        if std::path::Path::new("crates/prisma-apo/Cargo.lock").is_file() {
            cmd.arg("--locked");
        }
        let done = cmd.status().expect("falha ao chamar o cargo");
        assert!(done.success(), "falha ao compilar o APO do equalizador");
        let _ = std::fs::write(&stamp_path, &stamp);
    }
    mirror_artifact(&built_dll, &out_dir.join("apo").join("release").join("prisma_apo.dll"));
}

/// O limitador é uma DLL própria, embutida no programa: tudo continua sendo um arquivo só.
fn build_hook() {
    let watched = ["hook/src", "hook/build.rs", "hook/Cargo.toml", "hook/Cargo.lock"];
    for p in watched {
        println!("cargo:rerun-if-changed={p}");
    }
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let cache = subcrate_cache_dir(&out_dir, "hook");
    let built_dll = cache.join("release").join("prisma_hook.dll");
    let stamp_path = cache.join(".stamp");
    let stamp = compute_source_stamp(&watched, "hook:release");
    if !(stamp_matches(&stamp_path, &stamp) && built_dll.is_file()) {
        let cargo = std::env::var("CARGO").unwrap();
        let done = std::process::Command::new(cargo)
            .args(["build", "--release", "--locked", "--manifest-path", "hook/Cargo.toml", "--target-dir"])
            .arg(&cache)
            .status()
            .expect("falha ao chamar o cargo");
        assert!(done.success(), "falha ao compilar o limitador");
        let _ = std::fs::write(&stamp_path, &stamp);
    }
    mirror_artifact(&built_dll, &out_dir.join("hook").join("release").join("prisma_hook.dll"));
}

/// Os shaders no modo Injeção: outra DLL, para o limitador continuar pequeno. Sai no mesmo perfil do programa
/// (debug no `cargo build`; `fast-release` reutiliza `--release`), travada com `shader-hook/Cargo.lock`.
/// Fica em `target\<perfil>\injecao`, que a release zipa (`Prisma-injecao.zip`) e o debug usa direto.
fn build_shader_hook() {
    let watched = [
        "shader-hook/src",
        "shader-hook/Cargo.toml",
        "shader-hook/Cargo.lock",
        "shader-hook/vendor",
        "crates/prisma-shader/src",
        "crates/prisma-shader/Cargo.toml",
    ];
    for p in watched {
        println!("cargo:rerun-if-changed={p}");
    }
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let profile = std::env::var("PROFILE").unwrap();
    let is_release = matches!(profile.as_str(), "release" | "fast-release");
    let sub_profile = if is_release { "release" } else { "debug" };
    let cache = subcrate_cache_dir(&out_dir, "shader-hook");
    let i686 = cache.join("i686-pc-windows-msvc").join(sub_profile);
    let artifacts = [
        (cache.join(sub_profile).join("prisma_shader_hook.dll"), "prisma_shader_hook.dll"),
        (i686.join("prisma_shader_hook.dll"), "prisma_shader_hook32.dll"),
        (i686.join("prisma_hook32.exe"), "prisma_hook32.exe"),
    ];
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
    let stamp_path = cache.join(format!(".stamp-{sub_profile}"));
    let stamp = compute_source_stamp(&watched, &format!("shader-hook:{sub_profile}:{ver}"));
    let all_present = artifacts.iter().all(|(p, _)| p.is_file());
    if !(stamp_matches(&stamp_path, &stamp) && all_present) {
        let has_lock = std::path::Path::new("shader-hook/Cargo.lock").is_file();
        // A de 64 bits e, para os jogos de 32 bits, a mesma DLL em i686 com o ajudante que a prende no jogo
        // (precisa de `rustup target add i686-pc-windows-msvc`).
        for target in [None, Some("i686-pc-windows-msvc")] {
            let mut cmd = std::process::Command::new(std::env::var("CARGO").unwrap());
            cmd.args(["build", "--manifest-path", "shader-hook/Cargo.toml", "--target-dir"]).arg(&cache);
            if has_lock {
                cmd.arg("--locked");
            }
            match target {
                Some(t) => cmd.args(["--target", t]),
                None => cmd.arg("--lib"),
            };
            if is_release {
                cmd.arg("--release");
            }
            let hint = if target.is_some() { " (falta o alvo? rode: rustup target add i686-pc-windows-msvc)" } else { "" };
            assert!(cmd.status().expect("falha ao chamar o cargo").success(), "falha ao compilar a DLL de shaders ({target:?}){hint}");
        }
        let _ = std::fs::write(&stamp_path, &stamp);
    }
    let profile_dir = resolve_profile_dir(&out_dir, &profile);
    let profile_dir_name = profile_dir
        .file_name()
        .map(std::ffi::OsStr::to_os_string)
        .unwrap_or_else(|| std::ffi::OsString::from(&profile));
    let mut dests = vec![profile_dir.join("injecao")];
    // Se compilado com `--target x86_64-pc-windows-msvc`, espelha também em `target/<perfil>/injecao`.
    if let Some(root_prof) = profile_dir
        .parent()
        .and_then(|p| p.parent())
        .filter(|root| root.join("CACHEDIR.TAG").is_file() || profile_dir.parent().and_then(|t| t.file_name()).is_some_and(|n| n.to_string_lossy().contains("-windows-")))
        .map(|root| root.join(&profile_dir_name).join("injecao"))
    {
        if root_prof != dests[0] {
            dests.push(root_prof);
        }
    }
    for dest in dests {
        std::fs::create_dir_all(&dest).expect("pasta injecao");
        for (from, to) in &artifacts {
            mirror_artifact(from, &dest.join(to));
        }
        let ver_path = dest.join("versao.txt");
        if std::fs::read_to_string(&ver_path).ok().as_deref() != Some(ver.as_str()) {
            std::fs::write(&ver_path, &ver).expect("versao.txt");
        }
    }
}
