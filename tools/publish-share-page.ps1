# Publica docs/c/ em prismashare/prismashare.github.io (index.html na raiz e c/index.html) e liga o GitHub Pages.
# Uso: pwsh -NoProfile -File tools/publish-share-page.ps1 [-DryRun]
param([switch]$DryRun)
$ErrorActionPreference = 'Stop'

$root = Split-Path $PSScriptRoot
$rootIndex = Join-Path $root 'docs\c\root-index.html'
$cIndex = Join-Path $root 'docs\c\index.html'
foreach ($f in $rootIndex, $cIndex) {
    if (-not (Test-Path $f)) { throw "Arquivo ausente: $f" }
}

$org = 'prismashare'
$repo = "$org/$org.github.io"
$gh = (Get-Command gh -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source -First 1)
if (-not $gh) { $gh = 'C:\Program Files\GitHub CLI\gh.exe' }
if (-not $DryRun -and -not (Test-Path $gh)) { throw "GitHub CLI (gh) não encontrado em $gh." }

$tmp = Join-Path ([IO.Path]::GetTempPath()) "prisma-share-page-$PID"
try {
    if ($DryRun) {
        Write-Host "[DryRun] Verificaria organização '$org' via: gh api orgs/$org"
        Write-Host "[DryRun] Verificaria/criaria repositório '$repo' (público)"
        New-Item -ItemType Directory -Path (Join-Path $tmp 'c') -Force | Out-Null
        Copy-Item $rootIndex (Join-Path $tmp 'index.html')
        Copy-Item $cIndex (Join-Path $tmp 'c\index.html')
        Push-Location $tmp
        try {
            git init -q -b main
            git config user.name 'prisma-dry-run'
            git config user.email 'dry-run@example.invalid'
            git add index.html c/index.html
            git commit -q -m 'Atualiza redirecionador de convites'
            $files = (git ls-files) -join ', '
            Write-Host "[DryRun] Commit local de teste criado em ${tmp}: $files"
        } finally {
            Pop-Location
        }
        Write-Host "[DryRun] Enviaria para origin/main e habilitaria GitHub Pages (branch=main, path=/)."
        return
    }

    & $gh auth status | Out-Null
    if ($LASTEXITCODE) { throw 'Faça login antes com: gh auth login' }

    & $gh api "orgs/$org" 2>$null | Out-Null
    if ($LASTEXITCODE) {
        throw "A organização '$org' não existe no GitHub (ou não está acessível). Crie-a em https://github.com/organizations/plan antes de publicar."
    }

    $created = $false
    & $gh repo view $repo 2>$null | Out-Null
    if ($LASTEXITCODE) {
        & $gh repo create $repo --public --description 'Prisma share invite redirector'
        if ($LASTEXITCODE) { throw "Falha ao criar o repositório $repo." }
        $created = $true
    }

    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    if ($created) {
        New-Item -ItemType Directory -Path $tmp -Force | Out-Null
        Push-Location $tmp
        try {
            git init -q -b main
            git remote add origin "https://github.com/$repo.git"
        } finally {
            Pop-Location
        }
    } else {
        & $gh repo clone $repo $tmp
        if ($LASTEXITCODE) { throw "Falha ao clonar $repo." }
    }

    Push-Location $tmp
    try {
        $hasHead = $false
        git rev-parse --verify HEAD 2>$null | Out-Null
        if ($LASTEXITCODE -eq 0) { $hasHead = $true }
        if ($hasHead) {
            git checkout -B main 2>$null | Out-Null
        } else {
            git checkout --orphan main 2>$null | Out-Null
        }

        New-Item -ItemType Directory -Path (Join-Path $tmp 'c') -Force | Out-Null
        Copy-Item $rootIndex (Join-Path $tmp 'index.html') -Force
        Copy-Item $cIndex (Join-Path $tmp 'c\index.html') -Force
        git add index.html c/index.html

        if ((git status --porcelain) -or -not $hasHead) {
            $gitName = git config user.name
            $gitEmail = git config user.email
            if (-not $gitName) { $gitName = git -C $root config user.name }
            if (-not $gitEmail) { $gitEmail = git -C $root config user.email }
            if ($gitName) { git config user.name $gitName }
            if ($gitEmail) { git config user.email $gitEmail }
            git commit -m 'Atualiza redirecionador de convites'
            if ($LASTEXITCODE) { throw 'Falha ao criar commit.' }
            git push -u origin main
            if ($LASTEXITCODE) { throw 'Falha ao enviar para origin/main.' }
        } else {
            Write-Host 'Arquivos já atualizados em origin/main.'
        }
    } finally {
        Pop-Location
    }

    $pages = & $gh api "repos/$repo/pages" 2>$null
    if ($LASTEXITCODE) {
        '{"source":{"branch":"main","path":"/"}}' | & $gh api -X POST "repos/$repo/pages" --input - | Out-Null
        if ($LASTEXITCODE) { throw 'Push feito, mas falhou ao habilitar o GitHub Pages.' }
    } else {
        $info = $pages | ConvertFrom-Json
        if ($info.source.branch -ne 'main' -or $info.source.path -ne '/') {
            '{"source":{"branch":"main","path":"/"}}' | & $gh api -X PUT "repos/$repo/pages" --input - | Out-Null
            if ($LASTEXITCODE) { throw 'Push feito, mas falhou ao ajustar branch/path do GitHub Pages.' }
        }
    }
    Write-Host "Publicado em https://$org.github.io/c/#"
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
