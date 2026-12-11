# Installs the Avenue 4 creator CLI (avenue.exe) to %LOCALAPPDATA%\Avenue\bin.
#   irm https://avenue4.dev/cli/install.ps1 | iex
# Environment: AVENUE_CLI_BASE_URL (default https://avenue4.dev/cli/latest/), AVENUE_INSTALL_DIR.
$ErrorActionPreference = 'Stop'

$BaseUrl = if ($env:AVENUE_CLI_BASE_URL) { $env:AVENUE_CLI_BASE_URL } else { 'https://avenue4.dev/cli/latest/' }
if (-not $BaseUrl.EndsWith('/')) { $BaseUrl += '/' }
$InstallDir = if ($env:AVENUE_INSTALL_DIR) { $env:AVENUE_INSTALL_DIR } else { Join-Path $env:LOCALAPPDATA 'Avenue\bin' }

$arch = switch ($env:PROCESSOR_ARCHITECTURE) {
    'AMD64' { 'x86_64' }
    'ARM64' { 'aarch64' }
    default { throw "avenue install: unsupported CPU architecture: $env:PROCESSOR_ARCHITECTURE" }
}
$target = "$arch-pc-windows-msvc"
$archive = "avenue-$target.zip"

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("avenue-install-" + [guid]::NewGuid())
New-Item -ItemType Directory -Path $tmp | Out-Null
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    Write-Host "Downloading $BaseUrl$archive"
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl$archive" -OutFile (Join-Path $tmp $archive)
    Invoke-WebRequest -UseBasicParsing -Uri "$BaseUrl$archive.sha256" -OutFile (Join-Path $tmp "$archive.sha256")

    $expected = ((Get-Content (Join-Path $tmp "$archive.sha256") -Raw).Trim() -split '\s+')[0].ToLowerInvariant()
    $actual = (Get-FileHash -Algorithm SHA256 (Join-Path $tmp $archive)).Hash.ToLowerInvariant()
    if (-not $expected) { throw "avenue install: empty checksum file" }
    if ($expected -ne $actual) { throw "avenue install: SHA-256 mismatch for $archive (expected $expected, got $actual)" }

    Expand-Archive -Path (Join-Path $tmp $archive) -DestinationPath (Join-Path $tmp 'out') -Force
    $bin = Get-ChildItem -Path (Join-Path $tmp 'out') -Recurse -Filter 'avenue.exe' | Select-Object -First 1
    if (-not $bin) { throw "avenue install: the archive holds no avenue.exe" }

    New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null
    Copy-Item -Force $bin.FullName (Join-Path $InstallDir 'avenue.exe')
    $version = & (Join-Path $InstallDir 'avenue.exe') --version
    Write-Host "Installed $version to $InstallDir\avenue.exe"

    $userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
    if (-not (($userPath -split ';') -contains $InstallDir)) {
        Write-Host ""
        Write-Host "Add it to your PATH (then open a new terminal):"
        Write-Host "  [Environment]::SetEnvironmentVariable('Path', `"$InstallDir;`" + [Environment]::GetEnvironmentVariable('Path', 'User'), 'User')"
    }
} finally {
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
