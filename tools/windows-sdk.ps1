# Scope the SDK to this PowerShell process so separate CI steps can target
# different architectures without inheriting each other's libraries.
param(
    [Parameter(Mandatory)]
    [ValidateSet('x64', 'arm64')]
    [string] $Arch
)
$ErrorActionPreference = 'Stop'
$vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
$vs = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (-not $vs) { throw 'MSVC C++ Build Tools were not found' }
$devcmd = Join-Path $vs 'Common7\Tools\VsDevCmd.bat'
$settings = & cmd.exe /d /s /c "`"$devcmd`" -no_logo -arch=$Arch -host_arch=x64 && set"
if ($LASTEXITCODE -ne 0) { throw "Could not initialize the Windows SDK for $Arch" }
foreach ($line in $settings) {
    if ($line -match '^(INCLUDE|LIB|LIBPATH|PATH)=(.*)$') {
        [Environment]::SetEnvironmentVariable($Matches[1], $Matches[2], 'Process')
    }
}
