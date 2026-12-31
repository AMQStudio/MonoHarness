# Safe isolated fixture test for scripts/install.ps1 on Windows PowerShell 5.1 and pwsh.
# Shadows Invoke-RestMethod and Invoke-WebRequest with local fixture responders;
# performs zero network requests and never modifies the user's PATH.
$ErrorActionPreference = "Stop"

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$Installer = Join-Path $ScriptDir "install.ps1"
$Work = Join-Path ([System.IO.Path]::GetTempPath()) ("mono-qa-fix-" + [System.Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $Work -Force | Out-Null

$Pass = 0
$Fail = 0
function Ok($name) { $script:Pass++; Write-Host "ok   $name" }
function Bad($name, $why) { $script:Fail++; Write-Host "FAIL $name`: $why" }

$PathBefore = [Environment]::GetEnvironmentVariable("Path", "User")

try {
    # Build a valid fixture zip containing monoharness.exe.
    $FixtureDir = Join-Path $Work "fixtures"
    $StageDir = Join-Path $FixtureDir "stage"
    New-Item -ItemType Directory -Path $StageDir -Force | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $StageDir "monoharness.exe"), "fixture-windows-binary")
    $ZipPath = Join-Path $FixtureDir "fixture.zip"
    Compress-Archive -Path (Join-Path $StageDir "monoharness.exe") -DestinationPath $ZipPath -Force
    $ValidSha = (Get-FileHash -Algorithm SHA256 -Path $ZipPath).Hash.ToLowerInvariant()
    $WrongSha = ("0" * 64)

    function Invoke-Case {
        param(
            [string]$Name,
            [object]$LatestError,
            [string]$LatestJson,
            [string]$ReleasesJson,
            [string]$SumsTemplate,
            [switch]$ExpectOk,
            [string]$ExpectMatch,
            [string]$ForbidMatch
        )
        $CaseDir = Join-Path $Work $Name
        $InstallDir = Join-Path $CaseDir "bin"
        $SrcDir = Join-Path $CaseDir "src"
        New-Item -ItemType Directory -Path $CaseDir -Force | Out-Null

        # Write fixture data files read by shadowed cmdlets.
        if ($LatestJson) { [System.IO.File]::WriteAllText((Join-Path $CaseDir "latest.json"), $LatestJson) }
        if ($ReleasesJson) { [System.IO.File]::WriteAllText((Join-Path $CaseDir "releases.json"), $ReleasesJson) }
        if ($SumsTemplate) { [System.IO.File]::WriteAllText((Join-Path $CaseDir "sums.txt"), $SumsTemplate) }

        # Shadowed global functions win over cmdlets in the installer dot-source scope.
        $WrapperPath = Join-Path $CaseDir "run.ps1"
        $Wrapper = @"
`$ErrorActionPreference = "Stop"
`$env:MONO_INSTALL_DIR = "$($InstallDir -replace '\\','\\')"
`$env:MONO_SRC_DIR = "$($SrcDir -replace '\\','\\')"
`$env:MONO_NO_PATH_UPDATE = "1"
Remove-Item Env:MONO_FROM_SOURCE -ErrorAction SilentlyContinue
Remove-Item Env:MONO_VERSION -ErrorAction SilentlyContinue

function global:Invoke-RestMethod {
    param([string]`$Uri, [hashtable]`$Headers, [int]`$TimeoutSec)
    if (`$Uri -like "*/releases/latest") {
        if (Test-Path "$((Join-Path $CaseDir 'latest.json') -replace '\\','\\')") {
            return (Get-Content "$((Join-Path $CaseDir 'latest.json') -replace '\\','\\')" -Raw | ConvertFrom-Json)
        }
        throw "404 Not Found"
    }
    if (`$Uri -like "*/releases?per_page=*") {
        `$raw = Get-Content "$((Join-Path $CaseDir 'releases.json') -replace '\\','\\')" -Raw
        return (ConvertFrom-Json `$raw)
    }
    throw "Unexpected REST Uri: `$Uri"
}

function global:Invoke-WebRequest {
    param([string]`$Uri, [string]`$OutFile, [switch]`$UseBasicParsing, [int]`$TimeoutSec)
    if (`$Uri -like "*SHA256SUMS.txt") {
        Copy-Item "$((Join-Path $CaseDir 'sums.txt') -replace '\\','\\')" `$OutFile -Force
        return
    }
    if (`$Uri -like "*.zip") {
        Copy-Item "$($ZipPath -replace '\\','\\')" `$OutFile -Force
        return
    }
    throw "Unexpected download Uri: `$Uri"
}

& "$($Installer -replace '\\','\\')"
"@
        [System.IO.File]::WriteAllText($WrapperPath, $Wrapper)
        $Shell = if (Get-Command powershell.exe -ErrorAction SilentlyContinue) { "powershell.exe" } else { "pwsh" }
        $PrevEap = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            $Output = (& $Shell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File $WrapperPath 2>&1 | Out-String)
            $Code = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $PrevEap
        }
        $Failed = $false
        $Why = @()
        if ($ExpectOk -and $Code -ne 0) { $Failed = $true; $Why += "expected exit 0, got $Code" }
        if (-not $ExpectOk -and $Code -eq 0) { $Failed = $true; $Why += "expected non-zero exit, got 0" }
        if ($ExpectMatch -and $Output -notmatch $ExpectMatch) { $Failed = $true; $Why += "missing /$ExpectMatch/" }
        if ($ForbidMatch -and $Output -match $ForbidMatch) { $Failed = $true; $Why += "forbidden /$ForbidMatch/ appeared" }
        if ($Failed) {
            Bad $Name ($Why -join "; ")
            Write-Host $Output
        } else {
            Ok $Name
        }
    }

    # 1. Pre-release chosen with warning when releases/latest is 404 (tests PS5.1 array unrolling).
    $PreRel = '[{"tag_name":"v0.1.0-rc.3","draft":false,"prerelease":true}]'
    $PreSums = "$ValidSha  monoharness-v0.1.0-rc.3-x86_64-pc-windows-msvc.zip`n"
    Invoke-Case -Name "prerelease_with_warning" -ReleasesJson $PreRel -SumsTemplate $PreSums -ExpectOk -ExpectMatch "pre-release v0\.1\.0-rc\.3" -ForbidMatch "falling back to source build"

    # 2. Drafts are skipped even if newest.
    $DraftRel = '[{"tag_name":"v9.9.9","draft":true,"prerelease":false},{"tag_name":"v0.1.0-rc.4","draft":false,"prerelease":true}]'
    $DraftSums = "$ValidSha  monoharness-v0.1.0-rc.4-x86_64-pc-windows-msvc.zip`n"
    Invoke-Case -Name "drafts_skipped" -ReleasesJson $DraftRel -SumsTemplate $DraftSums -ExpectOk -ExpectMatch "v0\.1\.0-rc\.4" -ForbidMatch "v9\.9\.9"

    # 3. Stable preferred over newer pre-release.
    $StableRel = '[{"tag_name":"v0.2.0-rc.1","draft":false,"prerelease":true},{"tag_name":"v0.1.0","draft":false,"prerelease":false}]'
    $StableSums = "$ValidSha  monoharness-v0.1.0-x86_64-pc-windows-msvc.zip`n"
    Invoke-Case -Name "stable_preferred" -ReleasesJson $StableRel -SumsTemplate $StableSums -ExpectOk -ExpectMatch "Installed MonoHarness v0\.1\.0" -ForbidMatch "pre-release"

    # 4. Wrong checksum stops immediately with NO source build fallback.
    $BadSums = "$WrongSha  monoharness-v0.1.0-rc.3-x86_64-pc-windows-msvc.zip`n"
    Invoke-Case -Name "wrong_checksum_stops" -ReleasesJson $PreRel -SumsTemplate $BadSums -ExpectMatch "SHA256 mismatch" -ForbidMatch "falling back to source build"

    # 5. Missing checksum entry stops immediately with NO source build fallback.
    $MissSums = "$ValidSha  monoharness-v0.1.0-rc.3-other-target.zip`n"
    Invoke-Case -Name "missing_checksum_stops" -ReleasesJson $PreRel -SumsTemplate $MissSums -ExpectMatch "no checksum entry" -ForbidMatch "falling back to source build"

    $PathAfter = [Environment]::GetEnvironmentVariable("Path", "User")
    if ($PathBefore -ceq $PathAfter) {
        Ok "user_path_unchanged"
    } else {
        Bad "user_path_unchanged" "User Path changed!"
    }
} finally {
    Remove-Item -Recurse -Force $Work -ErrorAction SilentlyContinue
}

Write-Host "Summary: $Pass passed, $Fail failed"
if ($Fail -gt 0) { exit 1 }
