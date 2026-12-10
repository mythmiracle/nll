param([switch]$Test)
$ErrorActionPreference = 'Stop'

$taskVswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
if (!(Test-Path -LiteralPath $taskVswhere)) { throw 'Visual Studio C++ Build Tools are required.' }
$taskVsRoot = & $taskVswhere -latest -prerelease -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
if (!$taskVsRoot) { throw 'The Visual Studio C++ x64 toolset was not found.' }
$taskDevCmd = Join-Path $taskVsRoot 'Common7/Tools/VsDevCmd.bat'

$taskScratch = Join-Path $PSScriptRoot '.tmp/tauri-storage'
New-Item -ItemType Directory -Path $taskScratch -Force | Out-Null
$taskBatch = Join-Path $taskScratch 'msvc-environment.cmd'
@('@echo off', ('call "' + $taskDevCmd + '" -no_logo -arch=x64 -host_arch=x64'), 'if errorlevel 1 exit /b 1', 'set') | Set-Content -LiteralPath $taskBatch -Encoding ascii
$taskEnvironment = & $env:ComSpec /d /c $taskBatch
if ($LASTEXITCODE -ne 0) { throw 'Could not initialise the MSVC environment.' }
foreach ($taskLine in $taskEnvironment) {
  if ($taskLine -match '^([^=]+)=(.*)$') { [Environment]::SetEnvironmentVariable($matches[1], $matches[2], 'Process') }
}

$taskSdkRoot = Join-Path $taskScratch 'windows-sdk'
if (Test-Path -LiteralPath (Join-Path $taskSdkRoot 'Microsoft.Windows.SDK.CPP/.complete')) {
  $taskSdkC = Join-Path $taskSdkRoot 'Microsoft.Windows.SDK.CPP/c'
  $taskSdkInclude = Join-Path $taskSdkC 'Include/10.0.26100.0'
  $taskSdkX64 = Join-Path $taskSdkRoot 'Microsoft.Windows.SDK.CPP.x64/c'
  $taskSdkBin = Join-Path $taskSdkRoot 'Microsoft.Windows.SDK.BuildTools/bin/10.0.26100.0/x64'
  $env:INCLUDE = "$taskSdkInclude/ucrt;$taskSdkInclude/shared;$taskSdkInclude/um;$taskSdkInclude/winrt;$env:INCLUDE"
  $env:LIB = "$taskSdkX64/um/x64;$taskSdkX64/ucrt/x64;$env:LIB"
  $env:PATH = "$taskSdkBin;$env:PATH"
  $env:WindowsSdkDir = "$taskSdkC/"
  $env:WindowsSDKVersion = '10.0.26100.0/'
  $env:WindowsSdkVerBinPath = (Join-Path $taskSdkRoot 'Microsoft.Windows.SDK.BuildTools/bin/10.0.26100.0') + '/'
  $env:UniversalCRTSdkDir = "$taskSdkC/"
  $env:UCRTVersion = '10.0.26100.0'
  $env:RC = Join-Path $taskSdkBin 'rc.exe'
}

$taskNpm = (Get-Command npm.cmd -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source)
if (!$taskNpm) { $taskNpm = 'npm' }
& $taskNpm --prefix $PSScriptRoot run prepare:tauri
if ($LASTEXITCODE -ne 0) { throw 'Could not prepare Tauri frontend assets.' }

$env:AWS_LC_SYS_PREBUILT_NASM = '1'
$env:CL = '/utf-8 ' + $env:CL
$taskManifest = Join-Path $PSScriptRoot 'src-tauri/Cargo.toml'
$taskToolchainList = (& rustup toolchain list 2>$null) -join "`n"
$taskToolchain = if ($taskToolchainList -match 'stable-x86_64-pc-windows-msvc') { '+stable-x86_64-pc-windows-msvc' } else { '+stable' }
$taskJobs = if ($env:GITHUB_ACTIONS -eq 'true') { '4' } else { '2' }

if ($Test) {
  & cargo $taskToolchain test --release --locked --features custom-protocol --lib --manifest-path $taskManifest --jobs $taskJobs
  exit $LASTEXITCODE
}

& cargo $taskToolchain build --release --locked --features custom-protocol --manifest-path $taskManifest --jobs $taskJobs
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$taskDestination = Join-Path $PSScriptRoot 'dist-tauri'
New-Item -ItemType Directory -Path $taskDestination -Force | Out-Null
$oldExe = Join-Path $taskDestination 'tavern-launcher.exe'
if (Test-Path -LiteralPath $oldExe) { Remove-Item -LiteralPath $oldExe -Force -ErrorAction SilentlyContinue }
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'src-tauri/target/release/nll-launcher.exe') -Destination (Join-Path $taskDestination 'nll-launcher.exe') -Force
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'readme.md') -Destination (Join-Path $taskDestination 'readme.md') -Force
Write-Output ('Built: ' + (Join-Path $taskDestination 'nll-launcher.exe'))
