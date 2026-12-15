# Build the unsigned Inno Setup installer.
# Uses ISCC already on the runner when it is there, otherwise Chocolatey
# package innosetup at the pinned version. Never signs the result.

$ErrorActionPreference = 'Stop'

$root = Resolve-Path (Join-Path $PSScriptRoot '..\..')
$iscc = Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'
$pinned = '6.7.1'

if (Test-Path $iscc) {
  Write-Host "Using Inno Setup at $iscc"
} else {
  Write-Host "Installing Inno Setup $pinned with Chocolatey"
  & choco install innosetup --version=$pinned -y --no-progress
  if ($LASTEXITCODE -ne 0) {
    throw "choco install innosetup --version=$pinned failed ($LASTEXITCODE)"
  }
  if (-not (Test-Path $iscc)) {
    throw "ISCC.exe was not installed at $iscc"
  }
}

$payloadDir = Join-Path $PSScriptRoot 'payload'
$expected = Join-Path $payloadDir 'swarm.exe'
if (-not (Test-Path $expected)) {
  $found = Get-ChildItem -Path $payloadDir -Filter swarm.exe -Recurse -ErrorAction SilentlyContinue |
    Select-Object -First 1
  if (-not $found) {
    Write-Host "Contents of $payloadDir :"
    Get-ChildItem -Path $payloadDir -Recurse -ErrorAction SilentlyContinue |
      ForEach-Object { $_.FullName }
    throw "swarm.exe was not downloaded next to the installer script"
  }
  New-Item -ItemType Directory -Force -Path $payloadDir | Out-Null
  Copy-Item $found.FullName $expected -Force
}

$exe = Get-Item $expected
if ($exe.Length -lt 1MB) {
  throw "swarm.exe looks too small ($($exe.Length) bytes) to be the release binary"
}

# Same rule as tools/release-version.sh: a tag of major.minor.patch
# (SWARM_RELEASE_VERSION, or GITHUB_REF_NAME on a tag build), otherwise
# the version in cli/Cargo.toml. Passed to iscc as /DMyAppVersion, which
# is the installer's file version and the Add or Remove Programs version.
function Get-BundleVersion([string]$Raw) {
  if ([string]::IsNullOrWhiteSpace($Raw)) { return $null }
  $stamped = $Raw.Trim().TrimStart('v')
  if ($stamped -match '^[0-9]+\.[0-9]+\.[0-9]+$') { return $stamped }
  return $null
}

$version = Get-BundleVersion $env:SWARM_RELEASE_VERSION
if (-not $version -and $env:GITHUB_REF_TYPE -eq 'tag') {
  $version = Get-BundleVersion $env:GITHUB_REF_NAME
}
if (-not $version) {
  $cargoToml = Join-Path $root 'cli\Cargo.toml'
  $cargo = Get-Content $cargoToml -Raw
  if ($cargo -notmatch '(?m)^version\s*=\s*"(\d+\.\d+\.\d+)"') {
    throw "Could not read a major.minor.patch version from $cargoToml"
  }
  $version = $Matches[1]
}

$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force -Path $dist | Out-Null
$out = Join-Path $dist 'Swarm-x86_64-windows-setup.exe'
if (Test-Path $out) {
  Remove-Item $out -Force
}

Write-Host "Building $out version $version"
& $iscc "/DMyAppVersion=$version" (Join-Path $PSScriptRoot 'swarm.iss')
if ($LASTEXITCODE -ne 0) {
  throw "ISCC exited $LASTEXITCODE"
}
if (-not (Test-Path $out)) {
  throw "Installer was not created at $out"
}

$sig = Get-AuthenticodeSignature $out
if ($sig.Status -ne 'NotSigned') {
  throw "Installer must stay unsigned (no Windows certificate). Signature status: $($sig.Status)"
}
Write-Host "Built unsigned installer $out ($($sig.Status)), version $version"
