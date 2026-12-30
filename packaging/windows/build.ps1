# Build the Windows release for this machine's architecture from this checkout, into
# target/dist/:
#   phrasehook-<version>-<arch>-pc-windows-msvc-setup.exe   the installer (phrasehook.iss)
#   phrasehook-<version>-<arch>-pc-windows-msvc.zip         phrasehook.exe and phrasehookw.exe (its
#                                                            windowless launcher), the licenses,
#                                                            README
#
# Needs Blood, Clang, the MSVC build tools and Windows SDK, and Inno Setup 6.3 or later for the installer
# (on PATH, in $env:ISCC, or installed where its installer puts it). -InstallInnoSetup fetches
# the pinned version into target/tools first if none is found; -NoInstaller skips it. Run it on
# x86_64 or ARM64 Windows; CI runs it on both.
[CmdletBinding()]
param(
    [switch] $NoInstaller,
    [switch] $InstallInnoSetup
)
$ErrorActionPreference = 'Stop'

$root = (Resolve-Path "$PSScriptRoot/../..").Path
$version = (Select-String -Path "$root/package.blood" -Pattern '^\s*version: "(.*)"$' |
    Select-Object -First 1).Matches[0].Groups[1].Value
$arch = switch ([System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
    'X64' { 'x86_64' }
    'Arm64' { 'aarch64' }
    default { throw "build.ps1: no Windows build for $_" }
}
$target = "$arch-pc-windows-msvc"
$bin = "$root/target/blood"

# Inno Setup, fetched by -InstallInnoSetup: pinned, and checked before it runs.
$innoVersion = '7.1.1'
$innoUrl = "https://github.com/jrsoftware/issrc/releases/download/is-$($innoVersion -replace '\.', '_')/innosetup-$innoVersion-x64.exe"
$innoSha256 = '8A5A6711C3766A6E5FB74F280BA0E3551E719CE94538D901FDBD1F8F9920B3F0'
$innoSigner = 'CN=Pyrsys B.V.,*'
$innoDir = "$root/target/tools/innosetup"

function Find-Iscc {
    $found = @(
        $env:ISCC
        (Get-Command ISCC.exe -ErrorAction SilentlyContinue).Source
        "$innoDir/ISCC.exe"
        foreach ($base in $env:LOCALAPPDATA, $env:ProgramFiles, ${env:ProgramFiles(x86)}) {
            if ($base) { "$base/Programs/Inno Setup 7/ISCC.exe", "$base/Inno Setup 7/ISCC.exe", "$base/Inno Setup 6/ISCC.exe" }
        }
    ) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
    $found
}

function Install-InnoSetup {
    $setup = "$root/target/tools/innosetup-$innoVersion-x64.exe"
    New-Item -ItemType Directory -Force (Split-Path $setup) | Out-Null
    Write-Host "Fetching Inno Setup $innoVersion"
    Invoke-WebRequest $innoUrl -OutFile $setup -UseBasicParsing
    $hash = (Get-FileHash $setup -Algorithm SHA256).Hash
    if ($hash -ne $innoSha256) { throw "Inno Setup download has SHA-256 $hash, expected $innoSha256" }
    $signature = Get-AuthenticodeSignature $setup
    if ($signature.Status -ne 'Valid' -or $signature.SignerCertificate.Subject -notlike $innoSigner) {
        throw "Inno Setup download is not signed as expected: $($signature.Status), $($signature.SignerCertificate.Subject)"
    }
    # Per user, into target/tools: no administrator rights, nothing outside this checkout but
    # its uninstall entry.
    $process = Start-Process $setup -Wait -PassThru -ArgumentList @(
        '/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', '/CURRENTUSER', '/NOICONS',
        "/DIR=`"$innoDir`"")
    if ($process.ExitCode -ne 0) { throw "Inno Setup's installer failed ($($process.ExitCode))" }
}

Push-Location $root
try {
    python tools/setup.py
    if ($LASTEXITCODE -ne 0) { throw "Runtime setup failed" }
    New-Item -ItemType Directory -Force $bin | Out-Null
    if ($arch -eq 'aarch64') {
        python tools/windows-arm64-clang.py blood build --target windows-arm64 -o "$bin/phrasehook.exe"
    } else {
        blood build --target windows-x64 -o "$bin/phrasehook.exe"
    }
    if ($LASTEXITCODE -ne 0) { throw "blood build failed ($LASTEXITCODE)" }
    Copy-Item "$bin/phrasehook.exe" "$bin/phrasehookw.exe" -Force
    # The same Blood entry point dispatches on its executable name. Mark the
    # launcher's PE OptionalHeader.Subsystem as WINDOWS_GUI (2), keeping the CLI
    # binary WINDOWS_CUI (3).
    $stream = [IO.File]::Open("$bin/phrasehookw.exe", 'Open', 'ReadWrite')
    try {
        $reader = [IO.BinaryReader]::new($stream)
        $stream.Position = 0x3c
        $pe = $reader.ReadInt32()
        $stream.Position = $pe
        if ($reader.ReadUInt32() -ne 0x00004550) { throw 'Invalid PE signature' }
        # Windows on ARM can also run x64 binaries, so starting the executable
        # alone cannot confirm that we built the requested architecture.
        $machine = if ($arch -eq 'aarch64') { 0xAA64 } else { 0x8664 }
        if ($reader.ReadUInt16() -ne $machine) { throw "Wrong PE machine type for $arch" }
        $stream.Position = $pe + 24 + 68
        $stream.WriteByte(2)
        $stream.WriteByte(0)
    } finally { $stream.Dispose() }
} finally {
    Pop-Location
}

& "$bin/phrasehook.exe" --version
if ($LASTEXITCODE -ne 0) { throw "phrasehook.exe --version failed ($LASTEXITCODE)" }

$name = "phrasehook-$version-$target"
$out = "$root/target/dist"
$stage = "$out/$name"
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force $stage | Out-Null
Copy-Item "$bin/phrasehook.exe", "$bin/phrasehookw.exe" $stage
Copy-Item "$root/LICENSE-MIT", "$root/LICENSE-APACHE", "$root/README.md", "$root/THIRD_PARTY.md" $stage
Copy-Item -Recurse "$root/third-party" $stage
Compress-Archive -Path $stage -DestinationPath "$out/$name.zip" -Force
Remove-Item -Recurse -Force $stage
Write-Host "Built $out/$name.zip"

if ($NoInstaller) { return }
$iscc = Find-Iscc
if (-not $iscc -and $InstallInnoSetup) {
    Install-InnoSetup
    $iscc = Find-Iscc
}
if (-not $iscc) {
    throw "Inno Setup's ISCC.exe was not found: install Inno Setup, set `$env:ISCC, or pass -InstallInnoSetup (or -NoInstaller to skip the installer)."
}
$innoArch = if ($arch -eq 'aarch64') { 'arm64' } else { 'x64' }
& $iscc /Qp "/DAppVersion=$version" "/DArch=$innoArch" "/DTarget=$target" `
    "/DBinDir=$((Resolve-Path $bin).Path)" "/DOutputDir=$((Resolve-Path $out).Path)" `
    "$PSScriptRoot/phrasehook.iss"
if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
Write-Host "Built $out/$name-setup.exe"
