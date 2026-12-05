# MonoHarness installer for native Windows (PowerShell).
# Usage:
#   irm https://amqs.net/install.ps1 | iex
#   irm https://raw.githubusercontent.com/AMQStudio/MonoHarness/main/scripts/install.ps1 | iex

$ErrorActionPreference = "Stop"

$Repo = if ($env:MONO_GITHUB_REPO) { $env:MONO_GITHUB_REPO } else { "AMQStudio/MonoHarness" }
$InstallDir = if ($env:MONO_INSTALL_DIR) { $env:MONO_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA "MonoHarness\bin" }
$SrcDir = if ($env:MONO_SRC_DIR) { $env:MONO_SRC_DIR } else { Join-Path $env:LOCALAPPDATA "MonoHarness\src" }
$Version = if ($env:MONO_VERSION) { $env:MONO_VERSION } else { "latest" }
$FromSource = ($env:MONO_FROM_SOURCE -eq "1")

function Write-Info($msg) { Write-Host "[MonoHarness] $msg" -ForegroundColor Cyan }
function Write-Warn($msg) { Write-Host "[MonoHarness] $msg" -ForegroundColor Yellow }

function Install-Aliases($binDir) {
    $src = Join-Path $binDir "monoagens.exe"
    Copy-Item $src (Join-Path $binDir "mono.exe") -Force
    Copy-Item $src (Join-Path $binDir "monoharness.exe") -Force
}

function Add-ToUserPath($dir) {
    $current = [Environment]::GetEnvironmentVariable("Path", "User")
    if (-not $current) { $current = "" }
    $parts = $current.Split(";") | Where-Object { $_ -ne "" }
    if ($parts -notcontains $dir) {
        $newPath = ($parts + $dir) -join ";"
        [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
        $env:Path = "$dir;$env:Path"
        Write-Info "Added $dir to your user PATH."
    }
}

function Try-InstallPrebuilt {
    $tag = $Version
    if ($tag -eq "latest") {
        try {
            $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ "User-Agent" = "MonoHarness-Installer" } -TimeoutSec 10
            $tag = $rel.tag_name
        } catch {
            return $false
        }
    }
    if (-not $tag) { return $false }

    $asset = "monoharness-$tag-x86_64-pc-windows-msvc.zip"
    $baseUrl = "https://github.com/$Repo/releases/download/$tag"
    $tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("monoharness-" + [System.Guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $tmp -Force | Out-Null

    try {
        $zipPath = Join-Path $tmp $asset
        Write-Info "Downloading $asset..."
        Invoke-WebRequest -Uri "$baseUrl/$asset" -OutFile $zipPath -UseBasicParsing -TimeoutSec 60

        try {
            $sumsPath = Join-Path $tmp "SHA256SUMS.txt"
            Invoke-WebRequest -Uri "$baseUrl/SHA256SUMS.txt" -OutFile $sumsPath -UseBasicParsing -TimeoutSec 15
            $line = Get-Content $sumsPath | Where-Object { $_ -match ([regex]::Escape($asset)) } | Select-Object -First 1
            if ($line) {
                $expected = ($line -split '\s+')[0].ToLowerInvariant()
                $actual = (Get-FileHash -Algorithm SHA256 -Path $zipPath).Hash.ToLowerInvariant()
                if ($actual -ne $expected) {
                    throw "SHA256 mismatch for $asset (expected $expected, got $actual)"
                }
                Write-Info "Checksum verified ($asset)."
            }
        } catch {
            Write-Warn "Skipping SHA256 check: $_"
        }

        Expand-Archive -Path $zipPath -DestinationPath $tmp -Force
        $exe = Get-ChildItem -Path $tmp -Recurse -Filter "monoagens.exe" | Select-Object -First 1
        if (-not $exe) { return $false }

        New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
        Copy-Item $exe.FullName (Join-Path $InstallDir "monoagens.exe") -Force
        Install-Aliases $InstallDir
        Write-Info "Installed MonoHarness $tag to $InstallDir (mono, monoharness, monoagens)."
        return $true
    } catch {
        return $false
    } finally {
        Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
    }
}

function Install-FromSource {
    if (-not (Get-Command git -ErrorAction SilentlyContinue)) {
        throw "git is required to build from source."
    }
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw "Rust toolchain (cargo) not found. Install Rust first from https://rustup.rs"
    }
    $parent = Split-Path -Parent $SrcDir
    New-Item -ItemType Directory -Path $parent -Force | Out-Null
    if (Test-Path (Join-Path $SrcDir ".git")) {
        Write-Info "Updating source checkout in $SrcDir..."
        git -C $SrcDir fetch --depth 1 origin main
        git -C $SrcDir checkout -q origin/main
    } else {
        Write-Info "Cloning https://github.com/$Repo.git into $SrcDir..."
        git clone --depth 1 "https://github.com/$Repo.git" $SrcDir
    }
    Write-Info "Building release binary (monoagens-cli)..."
    cargo build --release --manifest-path (Join-Path $SrcDir "Cargo.toml") -p monoagens-cli
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Copy-Item (Join-Path $SrcDir "target\release\monoagens.exe") (Join-Path $InstallDir "monoagens.exe") -Force
    Install-Aliases $InstallDir
    Write-Info "Built & installed MonoHarness from source to $InstallDir (mono, monoharness, monoagens)."
}

if ($FromSource -or -not (Try-InstallPrebuilt)) {
    if (-not $FromSource) {
        Write-Warn "No prebuilt Windows release found ($Version); falling back to source build."
    }
    Install-FromSource
}

Add-ToUserPath $InstallDir
Write-Host ""
Write-Info "Done! Open a new terminal and run 'mono' (or 'monoharness'), or 'mono update' anytime to upgrade."
