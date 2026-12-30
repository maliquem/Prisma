# Fecha uma versão depois que o GitHub Actions cria o rascunho: compila aqui, assina com a chave desta
# conta e só então publica. A cópia do GitHub serve só para conferir que compila; a que vai para as
# pessoas sai deste PC, do mesmo commit da etiqueta.
#
#   tools/publish.ps1 -Version 1.2.3
param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$tag = "v$Version"
$gh = 'C:\Program Files\GitHub CLI\gh.exe'
Set-Location $root

$targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path ([IO.Path]::GetTempPath()) 'prisma_cargo_target' }
$env:CARGO_TARGET_DIR = $targetDir

# 1. A etiqueta do GitHub é a mesma daqui, e a pasta não tem mudança fora do commit.
$here = (git rev-parse "$tag^{commit}").Trim()
$there = ((git ls-remote origin "refs/tags/$tag^{}") -split '\s')[0]
if (-not $there) { $there = ((git ls-remote origin "refs/tags/$tag") -split '\s')[0] }
if ($here -ne $there) { throw "A etiqueta $tag no GitHub ($there) não é a daqui ($here)." }
if ((git rev-parse HEAD).Trim() -ne $here) { throw "Faça checkout de $tag antes de publicar." }
if (git status --porcelain --untracked-files=no) { throw 'Há mudanças fora do commit.' }

# 2. Confere notas no CHANGELOG.md e pré-verifica o estado da release sem criar rascunho antes da build.
$changelogText = Get-Content -LiteralPath (Join-Path $root 'CHANGELOG.md') -Raw -Encoding utf8
$m = [regex]::Match($changelogText, "(?ms)^## $([regex]::Escape($Version))\s*\r?\n(.*?)(?=^## |\z)")
if (-not $m.Success) { throw "Seção ## $Version não encontrada em CHANGELOG.md." }
$changelogBody = $m.Groups[1].Value.Trim()
if (-not $changelogBody) { throw "Seção ## $Version em CHANGELOG.md está vazia." }

$prevEap = $ErrorActionPreference
$ErrorActionPreference = 'Continue'
$rawInfo = & $gh release view $tag --json isDraft 2>$null
$viewExit = $LASTEXITCODE
$ErrorActionPreference = $prevEap
$draftExists = $false
if ($viewExit -eq 0 -and $rawInfo) {
    $info = $rawInfo | ConvertFrom-Json
    if (-not $info.isDraft) { throw "$tag já foi publicada e não está em rascunho." }
    $draftExists = $true
}

# 3. Compila e assina aqui. Embute o cliente OAuth do Google Drive para ninguém precisar gerar JSON.
if (-not $env:PRISMA_GDRIVE_CLIENT_ID -or -not $env:PRISMA_GDRIVE_CLIENT_SECRET) {
    foreach ($cj in (Join-Path $env:APPDATA 'Prisma\backup\client.json'), (Join-Path $root 'PrismaData\backup\client.json')) {
        if (Test-Path -LiteralPath $cj) {
            $inst = (Get-Content -LiteralPath $cj -Raw -Encoding utf8 | ConvertFrom-Json).installed
            if ($inst.client_id -and $inst.client_secret) {
                $env:PRISMA_GDRIVE_CLIENT_ID = [string]$inst.client_id
                $env:PRISMA_GDRIVE_CLIENT_SECRET = [string]$inst.client_secret
                break
            }
        }
    }
}
if (-not $env:PRISMA_GDRIVE_CLIENT_ID -or -not $env:PRISMA_GDRIVE_CLIENT_SECRET) {
    throw 'Faltam PRISMA_GDRIVE_CLIENT_ID e PRISMA_GDRIVE_CLIENT_SECRET (ou backup\client.json em %APPDATA%\Prisma) para embutir o cliente do Google Drive na release.'
}
if (Test-Path 'K:\rust\cargo\bin') {
    $env:RUSTUP_HOME = 'K:\rust\rustup'
    $env:CARGO_HOME = 'K:\rust\cargo'
    $env:PATH = "K:\rust\cargo\bin;$env:PATH"
}
foreach ($lf in 'Cargo.lock', 'hook\Cargo.lock', 'shader-hook\Cargo.lock', 'crates\prisma-apo\Cargo.lock') {
    if (-not (Test-Path -LiteralPath (Join-Path $root $lf))) { throw "Falta $lf versionado para build reproduzível." }
}
$xwinRunner = Join-Path ([IO.Path]::GetTempPath()) 'prisma_build_shims\run_cargo_xwin.ps1'
$useXwin = (-not (Get-Command cl.exe -ErrorAction SilentlyContinue)) -and (Test-Path -LiteralPath $xwinRunner)
function Invoke-Cargo {
    param([Parameter(ValueFromRemainingArguments)][string[]]$CargoArgs)
    if ($useXwin) {
        & $xwinRunner @CargoArgs
    } else {
        & cargo @CargoArgs
    }
}
$keyScript = Join-Path $PSScriptRoot 'update-key.ps1'
$usePwshForSign = $PSVersionTable.PSVersion.Major -lt 7
function Invoke-Sign {
    param([string]$TargetPath)
    if ($usePwshForSign) {
        if (-not (Get-Command pwsh -ErrorAction SilentlyContinue)) {
            throw 'PowerShell 7 (pwsh) é necessário para assinar com DSASignatureFormat.'
        }
        & pwsh -NoProfile -ExecutionPolicy Bypass -File $keyScript -Sign $TargetPath -Version $Version
    } else {
        & $keyScript -Sign $TargetPath -Version $Version
    }
    if ($LASTEXITCODE) { throw "Falha ao assinar $TargetPath." }
}
# A DLL de shaders sai também em 32 bits, para os jogos de 32 bits.
if (-not $useXwin) {
    rustup target add i686-pc-windows-msvc
    if ($LASTEXITCODE) { throw 'Falha ao instalar target i686-pc-windows-msvc.' }
}
Invoke-Cargo test --locked
if ($LASTEXITCODE) { throw 'Os testes do binário principal falharam.' }
foreach ($manifest in @(
    'crates/prisma-eq/Cargo.toml',
    'crates/prisma-link/Cargo.toml',
    'crates/prisma-shader/Cargo.toml',
    'crates/prisma-apo/Cargo.toml',
    'hook/Cargo.toml',
    'shader-hook/Cargo.toml'
)) {
    $isLocked = Test-Path -LiteralPath ((Split-Path $manifest) + '\Cargo.lock')
    if ($isLocked) { Invoke-Cargo test --locked --manifest-path $manifest } else { Invoke-Cargo test --manifest-path $manifest }
    if ($LASTEXITCODE) { throw "Os testes de $manifest falharam." }
}
Invoke-Cargo build --release --locked
if ($LASTEXITCODE) { throw 'A compilação falhou.' }
$out = Join-Path ([IO.Path]::GetTempPath()) "prisma-$tag"
if (Test-Path -LiteralPath $out) { Remove-Item -LiteralPath $out -Recurse -Force }
New-Item -ItemType Directory -Path $out | Out-Null
$exe = Join-Path $out 'Prisma.exe'
Copy-Item -LiteralPath (Join-Path $targetDir 'release\prisma.exe') -Destination $exe
$hash = (Get-FileHash -LiteralPath $exe -Algorithm SHA256).Hash.ToLower()
[IO.File]::WriteAllText("$exe.sha256", "$hash  Prisma.exe`n")
Invoke-Sign -TargetPath $exe
# O modo Injeção vai num zip à parte, assinado como o exe: o Prisma só põe no jogo a DLL conferida e da mesma versão.
$zip = Join-Path $out 'Prisma-injecao.zip'
# Cada arquivo leva a própria assinatura (.sig no zip): o Prisma confere de novo antes de cada injeção.
$inj = Join-Path $targetDir 'release\injecao'
$injStage = Join-Path $out 'injecao'
New-Item -ItemType Directory -Path $injStage | Out-Null
$zipEntries = New-Object System.Collections.Generic.List[string]
foreach ($f in 'prisma_shader_hook.dll', 'prisma_shader_hook32.dll', 'prisma_hook32.exe') {
    $srcFile = Join-Path $inj $f
    $dstFile = Join-Path $injStage $f
    if (-not (Test-Path -LiteralPath $srcFile)) { throw "Falta artefato de injeção: $srcFile" }
    Copy-Item -LiteralPath $srcFile -Destination $dstFile
    Invoke-Sign -TargetPath $dstFile
    $zipEntries.Add($dstFile)
    $zipEntries.Add("$dstFile.sig")
}
$verSrc = Join-Path $inj 'versao.txt'
$verDst = Join-Path $injStage 'versao.txt'
if (-not (Test-Path -LiteralPath $verSrc)) { throw "Falta versao.txt em $inj" }
Copy-Item -LiteralPath $verSrc -Destination $verDst
$zipEntries.Add($verDst)
Compress-Archive -LiteralPath $zipEntries.ToArray() -DestinationPath $zip
$hash = (Get-FileHash -LiteralPath $zip -Algorithm SHA256).Hash.ToLower()
[IO.File]::WriteAllText("$zip.sha256", "$hash  Prisma-injecao.zip`n")
Invoke-Sign -TargetPath $zip

# 4. Garante o rascunho atualizado, envia os artefatos assinados e publica.
$notesFile = Join-Path ([IO.Path]::GetTempPath()) "prisma-release-notes-$tag.md"
try {
    [IO.File]::WriteAllText($notesFile, $changelogBody, [System.Text.UTF8Encoding]::new($false))
    if ($draftExists) {
        & $gh release edit $tag --notes-file $notesFile
        if ($LASTEXITCODE) { throw "Falha ao atualizar as notas do rascunho de $tag." }
    } else {
        & $gh release create $tag --title "Prisma $tag" --notes-file $notesFile --draft
        if ($LASTEXITCODE) { throw "Falha ao criar o rascunho de $tag no GitHub." }
    }
    & $gh release upload $tag $exe "$exe.sha256" "$exe.sig" $zip "$zip.sha256" "$zip.sig" --clobber
    if ($LASTEXITCODE) { throw 'O envio falhou. O rascunho continua sem publicar.' }
    & $gh release edit $tag --draft=false
    if ($LASTEXITCODE) { throw "Falha ao publicar o rascunho de $tag." }
} finally {
    Remove-Item -LiteralPath $notesFile -Force -ErrorAction SilentlyContinue
}
"Publicado $tag, assinado."
