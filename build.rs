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

/// Localiza `target/<perfil>` (ou `target/<alvo>/<perfil>`) a partir de `OUT_DIR` sem depender de profundidade fixa.
fn resolve_profile_dir(out_dir: &std::path::Path, profile: &str) -> std::path::PathBuf {
    let prof_os = std::ffi::OsStr::new(profile);
    out_dir
        .ancestors()
        .find(|p| p.file_name() == Some(prof_os) && p.join("build").is_dir())
        .or_else(|| out_dir.ancestors().nth(3))
        .expect("pasta do perfil em target/")
        .to_path_buf()
}

/// O motor do equalizador (APO) também vai embutido, com `Cargo.lock` travado no repositório.
fn build_apo() {
    for p in ["crates/prisma-apo/src", "crates/prisma-apo/Cargo.toml", "crates/prisma-apo/Cargo.lock", "crates/prisma-eq/src", "crates/prisma-eq/Cargo.toml"] {
        println!("cargo:rerun-if-changed={p}");
    }
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("apo");
    let mut cmd = std::process::Command::new(std::env::var("CARGO").unwrap());
    cmd.args(["build", "--release", "--lib", "--manifest-path", "crates/prisma-apo/Cargo.toml", "--target-dir"])
        .arg(&out);
    if std::path::Path::new("crates/prisma-apo/Cargo.lock").is_file() {
        cmd.arg("--locked");
    }
    let done = cmd.status().expect("falha ao chamar o cargo");
    assert!(done.success(), "falha ao compilar o APO do equalizador");
}

/// O limitador é uma DLL própria, embutida no programa: tudo continua sendo um arquivo só.
fn build_hook() {
    for p in ["hook/src", "hook/Cargo.toml", "hook/Cargo.lock"] {
        println!("cargo:rerun-if-changed={p}");
    }
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("hook");
    let cargo = std::env::var("CARGO").unwrap();
    let done = std::process::Command::new(cargo)
        .args(["build", "--release", "--locked", "--manifest-path", "hook/Cargo.toml", "--target-dir"])
        .arg(&out)
        .status()
        .expect("falha ao chamar o cargo");
    assert!(done.success(), "falha ao compilar o limitador");
}

/// Os shaders no modo Injeção: outra DLL, para o limitador continuar pequeno. Sai no mesmo perfil do programa
/// (debug no `cargo build`), travada com `shader-hook/Cargo.lock`. Fica em `target\<perfil>\injecao`, que a
/// release zipa (`Prisma-injecao.zip`) e o debug usa direto.
fn build_shader_hook() {
    for p in [
        "shader-hook/src",
        "shader-hook/Cargo.toml",
        "shader-hook/Cargo.lock",
        "shader-hook/vendor",
        "crates/prisma-shader/src",
        "crates/prisma-shader/Cargo.toml",
    ] {
        println!("cargo:rerun-if-changed={p}");
    }
    let out_dir = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let out = out_dir.join("shader-hook");
    let has_lock = std::path::Path::new("shader-hook/Cargo.lock").is_file();
    // A de 64 bits e, para os jogos de 32 bits, a mesma DLL em i686 com o ajudante que a prende no jogo
    // (precisa de `rustup target add i686-pc-windows-msvc`).
    for target in [None, Some("i686-pc-windows-msvc")] {
        let mut cmd = std::process::Command::new(std::env::var("CARGO").unwrap());
        cmd.args(["build", "--manifest-path", "shader-hook/Cargo.toml", "--target-dir"]).arg(&out);
        if has_lock {
            cmd.arg("--locked");
        }
        match target {
            Some(t) => cmd.args(["--target", t]),
            None => cmd.arg("--lib"),
        };
        if std::env::var("PROFILE").as_deref() == Ok("release") {
            cmd.arg("--release");
        }
        let hint = if target.is_some() { " (falta o alvo? rode: rustup target add i686-pc-windows-msvc)" } else { "" };
        assert!(cmd.status().expect("falha ao chamar o cargo").success(), "falha ao compilar a DLL de shaders ({target:?}){hint}");
    }
    let profile = std::env::var("PROFILE").unwrap();
    let profile_dir = resolve_profile_dir(&out_dir, &profile);
    let mut dests = vec![profile_dir.join("injecao")];
    // Se compilado com `--target x86_64-pc-windows-msvc`, espelha também em `target/<perfil>/injecao`.
    if let Some(root_prof) = profile_dir
        .parent()
        .and_then(|p| p.parent())
        .filter(|root| root.join("CACHEDIR.TAG").is_file() || profile_dir.parent().and_then(|t| t.file_name()).is_some_and(|n| n.to_string_lossy().contains("-windows-")))
        .map(|root| root.join(&profile).join("injecao"))
    {
        if root_prof != dests[0] {
            dests.push(root_prof);
        }
    }
    let i686 = out.join("i686-pc-windows-msvc").join(&profile);
    let artifacts = [
        (out.join(&profile).join("prisma_shader_hook.dll"), "prisma_shader_hook.dll"),
        (i686.join("prisma_shader_hook.dll"), "prisma_shader_hook32.dll"),
        (i686.join("prisma_hook32.exe"), "prisma_hook32.exe"),
    ];
    let ver = std::env::var("CARGO_PKG_VERSION").unwrap();
    for dest in dests {
        std::fs::create_dir_all(&dest).expect("pasta injecao");
        for (from, to) in &artifacts {
            std::fs::copy(from, dest.join(to)).unwrap_or_else(|e| panic!("copiar {}: {e}", from.display()));
        }
        std::fs::write(dest.join("versao.txt"), &ver).expect("versao.txt");
    }
}
