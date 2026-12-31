# MonoHarness installer for native Windows (PowerShell).
# Usage:
#   irm https://mono.amqs.net/install.ps1 | iex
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
    $src = Join-Path $binDir "monoharness.exe"
    Copy-Item $src (Join-Path $binDir "mono.exe") -Force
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

# Tri-state outcome, mirroring install.sh:
#   $true  = prebuilt installed (checksum verified)
#   $false = no prebuilt available (unknown release / asset download failed);
#            the caller may fall back to a source build
#   throw  = integrity failure (missing/invalid/mismatched checksum);
#            aborts the script and NEVER falls back to a source build
# SHA256SUMS.txt is unsigned, so checksum verification is integrity checking
# over TLS only -- not signature or provenance verification.
function Try-InstallPrebuilt {
    $tag = $Version
    if ($tag -eq "latest") {
        $tag = $null
        try {
            $rel = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers @{ "User-Agent" = "MonoHarness-Installer" } -TimeoutSec 10
            $tag = $rel.tag_name
        } catch {
            $tag = $null
        }
        if (-not $tag) {
            try {
                $releasesRaw = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases?per_page=20" -Headers @{ "User-Agent" = "MonoHarness-Installer" } -TimeoutSec 10
                $releases = @($releasesRaw | ForEach-Object { $_ })
                $live = @($releases | Where-Object { -not $_.draft -and $_.tag_name })
                $chosen = ($live | Where-Object { -not $_.prerelease } | Select-Object -First 1)
                if (-not $chosen) {
                    $chosen = ($live | Where-Object { $_.prerelease } | Select-Object -First 1)
                }
                if ($chosen) {
                    $tag = $chosen.tag_name
                    if ($chosen.prerelease) {
                        Write-Warn "No stable release published yet; installing newest pre-release $tag."
                    }
                }
            } catch {
                return $false
            }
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
        try {
            Invoke-WebRequest -Uri "$baseUrl/$asset" -OutFile $zipPath -UseBasicParsing -TimeoutSec 60
        } catch {
            Write-Warn "No prebuilt asset $asset available to download: $_"
            return $false
        }

        # Fail closed: a missing checksum manifest is an integrity failure.
        $sumsPath = Join-Path $tmp "SHA256SUMS.txt"
        try {
            Invoke-WebRequest -Uri "$baseUrl/SHA256SUMS.txt" -OutFile $sumsPath -UseBasicParsing -TimeoutSec 15
        } catch {
            throw "Integrity check failed: could not download SHA256SUMS.txt for $tag. Aborting; refusing to install an unverified prebuilt artifact. ($_)"
        }

        $expected = $null
        foreach ($sumsLine in (Get-Content $sumsPath)) {
            $parts = @($sumsLine -split '\s+' | Where-Object { $_ -ne "" })
            if ($parts.Count -ge 2 -and ($parts[1] -eq $asset -or $parts[1] -eq "*$asset")) {
                $expected = $parts[0]
                break
            }
        }
        if (-not $expected) {
            throw "Integrity check failed: no checksum entry for $asset in SHA256SUMS.txt. Aborting; refusing to install an unverified prebuilt artifact."
        }
        if ($expected -notmatch '^[0-9a-fA-F]{64}$') {
            throw "Integrity check failed: malformed checksum entry for $asset in SHA256SUMS.txt. Aborting; refusing to install an unverified prebuilt artifact."
        }
        $actual = (Get-FileHash -Algorithm SHA256 -Path $zipPath).Hash.ToLowerInvariant()
        if ($actual -ne $expected.ToLowerInvariant()) {
            throw "Integrity check failed: SHA256 mismatch for $asset (expected $($expected.ToLowerInvariant()), got $actual). Aborting."
        }
        Write-Info "Checksum verified ($asset)."

        try {
            Expand-Archive -Path $zipPath -DestinationPath $tmp -Force
            $exe = Get-ChildItem -Path $tmp -Recurse -Filter "monoharness.exe" | Select-Object -First 1
            if (-not $exe) { return $false }

            New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
            Copy-Item $exe.FullName (Join-Path $InstallDir "monoharness.exe") -Force
            Install-Aliases $InstallDir
        } catch {
            Write-Warn "Verified prebuilt archive could not be installed: $_"
            return $false
        }
        Write-Info "Installed MonoHarness $tag to $InstallDir (mono, monoharness)."
        return $true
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
    if (Test-Path (Join-Path $SrcDir "web")) {
        if ((Get-Command node -ErrorAction SilentlyContinue) -and (Get-Command npm -ErrorAction SilentlyContinue)) {
            Write-Info "Building WebUI SPA (web/)..."
            Push-Location (Join-Path $SrcDir "web")
            try {
                npm ci --ignore-scripts
                if ($LASTEXITCODE -ne 0) { throw "npm ci failed with exit code $LASTEXITCODE" }
                npm run build
                if ($LASTEXITCODE -ne 0) { throw "npm run build failed with exit code $LASTEXITCODE" }
            } finally {
                Pop-Location
            }
        } else {
            Write-Warn "node/npm not found; WebUI will embed the placeholder page. Install Node.js and run: cd $(Join-Path $SrcDir 'web') && npm ci --ignore-scripts && npm run build"
        }
    }
    Write-Info "Building release binary (monoharness-cli)..."
    cargo build --release --manifest-path (Join-Path $SrcDir "Cargo.toml") -p monoharness-cli
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Copy-Item (Join-Path $SrcDir "target\release\monoharness.exe") (Join-Path $InstallDir "monoharness.exe") -Force
    Install-Aliases $InstallDir
    Write-Info "Built & installed MonoHarness from source to $InstallDir (mono, monoharness)."
}

if ($FromSource -or -not (Try-InstallPrebuilt)) {
    if (-not $FromSource) {
        Write-Warn "No prebuilt Windows release found ($Version); falling back to source build."
    }
    Install-FromSource
}

if ($env:MONO_NO_PATH_UPDATE -ne "1") {
    Add-ToUserPath $InstallDir
}
Write-Host ""
Write-Info "Done! Open a new terminal and run 'mono' (or 'monoharness'), or 'mono update' anytime to upgrade."
