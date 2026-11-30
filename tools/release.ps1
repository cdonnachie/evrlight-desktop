<#
.SYNOPSIS
  Build the Windows installers for a release on this computer, sign them, and
  optionally attach them to the draft GitHub release for the version.

.DESCRIPTION
  Signing happens here, not in GitHub Actions, because the signing key lives
  on the maintainer's computer. How to sign is read from
  src-tauri\tauri.signing.json, which is not committed; copy
  src-tauri\tauri.signing.example.json to create it. See docs\RELEASING.md.

  Nothing is uploaded unless -Upload is given, and an upload only ever goes
  to a draft release, which stays private until it is published by hand.

.PARAMETER Unsigned
  Build without signing (for trying the packaging). Never upload such a build
  as a release without saying so in its notes.

.PARAMETER SkipTests
  Do not run the test suites first.

.PARAMETER AllowDirty
  Build even with uncommitted changes or without the version's tag on this
  commit. For trial builds only; refused together with -Upload.

.PARAMETER Upload
  Attach the installers and SHA256SUMS.txt to the draft release for this
  version, creating the draft if GitHub Actions has not already done so.
  Needs the GitHub CLI (gh), signed in.

.EXAMPLE
  tools\release.ps1 -Unsigned -AllowDirty      # does the packaging work at all?
  tools\release.ps1                            # signed build of the tagged commit
  tools\release.ps1 -Upload                    # the same, attached to the draft release
#>
param(
  [switch]$Unsigned,
  [switch]$SkipTests,
  [switch]$AllowDirty,
  [switch]$Upload
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# Run a native command only for its exit code. (Windows PowerShell turns
# anything a native command writes to stderr into a terminating error when
# the error preference is Stop, so that is relaxed for the duration.)
function Test-Native {
  param([scriptblock]$Command)
  $previous = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try { & $Command *> $null; return ($LASTEXITCODE -eq 0) } finally { $ErrorActionPreference = $previous }
}

function Get-NativeLine {
  param([scriptblock]$Command)
  $previous = $ErrorActionPreference
  $ErrorActionPreference = 'Continue'
  try { $out = & $Command 2>$null; if ($LASTEXITCODE -eq 0 -and $out) { return ([string]($out | Select-Object -First 1)).Trim() } return $null } finally { $ErrorActionPreference = $previous }
}

function Invoke-Checked {
  param([string]$What, [scriptblock]$Command)
  Write-Host ""
  Write-Host "== $What" -ForegroundColor Cyan
  & $Command
  if ($LASTEXITCODE -ne 0) { throw "$What failed (exit code $LASTEXITCODE)." }
}

$version = (Get-Content src-tauri/tauri.conf.json -Raw | ConvertFrom-Json).version
$tag = "v$version"
Write-Host "EvrLight Desktop $version"

# --- A release is built from exactly what is committed and tagged. ---------
if ($Upload -and $AllowDirty) { throw "-Upload and -AllowDirty cannot be used together." }
$dirty = @(git status --porcelain)
$head = Get-NativeLine { git rev-parse -q --verify HEAD }
$tagged = Get-NativeLine { git rev-parse -q --verify "refs/tags/$tag^{commit}" }
$problems = @()
if (-not $head) { $problems += "nothing has been committed yet" }
if ($dirty.Count -gt 0) { $problems += "there are uncommitted changes" }
if (-not $tagged) { $problems += "there is no tag $tag (git tag $tag)" }
elseif ($tagged -ne $head) { $problems += "tag $tag is not on the current commit" }
if ($problems.Count -gt 0) {
  $message = "Not a clean, tagged commit: " + ($problems -join "; ") + "."
  if ($AllowDirty) { Write-Warning "$message Continuing because of -AllowDirty: this is a trial build." }
  else { throw "$message Fix that, or pass -AllowDirty for a trial build." }
}

# --- How to sign. -----------------------------------------------------------
$signing = Join-Path $root 'src-tauri\tauri.signing.json'
if (-not $Unsigned -and -not (Test-Path $signing)) {
  throw "No signing configuration at $signing. Copy src-tauri\tauri.signing.example.json to that name and fill it in (docs\RELEASING.md), or pass -Unsigned."
}

# --- Tests. -----------------------------------------------------------------
if (-not $SkipTests) {
  Invoke-Checked "Frontend dependencies" { npm ci }
  Invoke-Checked "Interface build" { npm run build }
  Invoke-Checked "Frontend tests" { npm test }
  Invoke-Checked "Rust tests" { cargo test --workspace --features evrlight-core/mock }
}

# --- Build (and sign: Tauri signs the program, then each installer). --------
if ($Unsigned) {
  Write-Warning "Building UNSIGNED installers."
  Invoke-Checked "Build" { npm run tauri build }
} else {
  Write-Host ""
  Write-Host "Signing uses your certificate. If it lives in a cloud or token service, sign in to it now." -ForegroundColor Yellow
  Invoke-Checked "Build and sign" { npm run tauri build -- --config $signing }
}

# --- What was produced. -----------------------------------------------------
$bundle = Join-Path $root 'target\release\bundle'
$installers = @(Get-ChildItem -Path (Join-Path $bundle 'nsis'), (Join-Path $bundle 'msi') -File -ErrorAction SilentlyContinue |
  Where-Object { $_.Name -like "*$version*" -and ($_.Extension -in '.exe', '.msi') })
if ($installers.Count -eq 0) { throw "No installers for $version were found under $bundle." }

$program = Join-Path $root 'target\release\evrlight-desktop.exe'
Write-Host ""
Write-Host "== Signatures" -ForegroundColor Cyan
$unsignedFiles = @()
foreach ($file in @($program) + $installers.FullName) {
  $signature = Get-AuthenticodeSignature -LiteralPath $file
  $who = if ($signature.SignerCertificate) { $signature.SignerCertificate.Subject } else { "-" }
  Write-Host ("{0,-12} {1}  [{2}]" -f $signature.Status, (Split-Path $file -Leaf), $who)
  if ($signature.Status -ne 'Valid') { $unsignedFiles += $file }
}
if (-not $Unsigned -and $unsignedFiles.Count -gt 0) {
  throw "Signing was configured but these files do not carry a valid signature: $($unsignedFiles -join ', ')"
}

$sums = Join-Path $bundle 'SHA256SUMS.txt'
$lines = $installers | Sort-Object Name | ForEach-Object {
  "{0}  {1}" -f (Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash.ToLower(), $_.Name
}
# LF line endings and no BOM, so that `sha256sum -c` accepts the file.
[System.IO.File]::WriteAllText($sums, (($lines -join "`n") + "`n"), (New-Object System.Text.UTF8Encoding($false)))

Write-Host ""
Write-Host "== Built" -ForegroundColor Cyan
$installers | ForEach-Object { Write-Host ("{0,10:N1} MB  {1}" -f ($_.Length / 1MB), $_.FullName) }
Write-Host "            $sums"
Get-Content $sums | ForEach-Object { Write-Host "            $_" }

# --- Attach to the draft release. -------------------------------------------
if ($Upload) {
  if ($Unsigned) { Write-Warning "Uploading UNSIGNED installers. Say so in the release notes." }
  if (-not (Test-Native { gh release view $tag })) {
    Invoke-Checked "Create the draft pre-release" {
      gh release create $tag --draft --prerelease --verify-tag --title "EvrLight Desktop $version (testnet preview)" --notes-file docs/RELEASE_NOTES.md
    }
  }
  $files = @($installers.FullName) + $sums
  Invoke-Checked "Attach the installers" { gh release upload $tag @files --clobber }
  Write-Host ""
  Write-Host "Attached to the release for $tag. If it is still a draft, review it on GitHub and publish it when ready." -ForegroundColor Green
} else {
  Write-Host ""
  Write-Host "Nothing was uploaded. Run again with -Upload to attach these to the draft release for $tag."
}
