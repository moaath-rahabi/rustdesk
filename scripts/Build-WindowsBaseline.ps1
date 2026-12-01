[CmdletBinding()]
param(
    [ValidateSet('Component', 'Dependencies', 'Application')]
    [string]$Stage = 'Application',
    [string]$SourceRoot = (Split-Path -Parent $PSScriptRoot),
    [string]$BuildRoot,
    [string]$MSBuild,
    [string]$FlutterRoot,
    [string]$LlvmBin,
    [string]$BridgeArchive,
    [ValidatePattern('^[0-9a-fA-F]{64}$')]
    [string]$BridgeSha256,
    [string]$EngineArchive,
    [switch]$VisualStudio2026,
    [switch]$Custom,
    [switch]$Offline,
    [ValidatePattern('^[0-9a-fA-F]{64}$')]
    [string]$ResolvedFlutterPackageConfigSha256,
    [switch]$SkipTests
)

$ErrorActionPreference = 'Stop'
$rustdeskRevision = '95cca3f661f635b3cc85c04935fe8d96d8f432ef'
$commonRevision = 'fae47e024dd83cef6aaecde0aa7d11731df11649'
$componentRevision = 'ecd8d6a139eee76845ea66423fb739af450fda90'
$vcpkgRevision = '9e593bb18ea69cc5095e012465dcd675a822ed0d'
$flutterRevision = 'dec2ee5c1f98f8e84a7d5380c05eb8a3d0a81668'
$engineSha256 = 'EC8CABF36EE4FF24C8D98DE25B00E70781EB03876265AEE84D0FE554A110036E'
$source = (Resolve-Path -LiteralPath $SourceRoot).Path
if (!$BuildRoot) { $BuildRoot = Join-Path $source '.custom-build' }
$BuildRoot = [IO.Path]::GetFullPath($BuildRoot)
$componentRoot = Join-Path $BuildRoot 'RustDeskTempTopMostWindow'
$vcpkgRoot = Join-Path $BuildRoot 'vcpkg'
$artifactFamily = if ($Custom) { 'custom-edition-1.5.3' } else { 'upstream-1.5.3' }
if ($Custom -and $Stage -eq 'Dependencies') {
    throw 'Build the shared pinned dependencies without -Custom.'
}
if ($ResolvedFlutterPackageConfigSha256 -and (!$Offline -or $Stage -ne 'Application')) {
    throw 'Reuse a verified Flutter package configuration only in an offline application build.'
}

function Invoke-Checked {
    param([string]$Executable, [string[]]$Arguments)
    Write-Host "$Executable $($Arguments -join ' ')"
    & $Executable @Arguments | Out-Host
    if ($LASTEXITCODE -ne 0) {
        throw "$Executable exited with code $LASTEXITCODE"
    }
}

function Get-Revision {
    param([string]$Directory)
    $revision = git -C $Directory rev-parse --verify HEAD
    if ($LASTEXITCODE -ne 0) { throw "Cannot read revision in $Directory" }
    return $revision
}

function Assert-PinnedSource {
    param(
        [string]$Directory,
        [string]$Revision,
        [string[]]$Paths = @('.'),
        [switch]$AllowDocumentationCommits
    )
    if ((Get-Revision $Directory) -ne $Revision) {
        if (!$AllowDocumentationCommits) { throw "Expected Git revision $Revision in $Directory" }
        git -C $Directory merge-base --is-ancestor $Revision HEAD
        if ($LASTEXITCODE -ne 0) { throw "Expected $Revision in the history of $Directory" }
        git -C $Directory diff --quiet $Revision HEAD -- @Paths
        if ($LASTEXITCODE -ne 0) { throw "Source differs from baseline $Revision in $Directory" }
    }
    $changes = git -C $Directory status --porcelain --untracked-files=normal -- @Paths
    if ($LASTEXITCODE -ne 0 -or $changes) {
        throw "Use unmodified source in $Directory. Changes found $changes"
    }
}

function Assert-Hash {
    param([string]$File, [string]$Expected)
    if ((Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash -ine $Expected) {
        throw "SHA-256 mismatch for $File"
    }
}

function Export-Hashes {
    param([string]$Directory)
    $root = $Directory.TrimEnd([IO.Path]::DirectorySeparatorChar)
    $checksums = foreach ($file in (Get-ChildItem -LiteralPath $root -File -Recurse | Sort-Object FullName)) {
        $relative = $file.FullName.Substring($root.Length + 1).Replace('\', '/')
        $hash = (Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
        Write-Host "$relative $($file.Length) bytes"
        "$hash *$relative"
    }
    $checksums | Set-Content -LiteralPath (Join-Path $root 'SHA256SUMS.txt') -Encoding ascii
}

function New-StageOutput {
    $run = Get-Date -Format 'yyyyMMdd-HHmmss-fff'
    $directory = Join-Path $BuildRoot "artifacts/$artifactFamily/$Stage-$run"
    New-Item -Path $directory -ItemType Directory -ErrorAction Stop | Out-Null
    return $directory
}

function Apply-FlutterPatch {
    param([string]$Patch, [switch]$RefreshTool)
    git -C $FlutterRoot apply --reverse --check $Patch 2>$null
    if ($LASTEXITCODE -ne 0) {
        Invoke-Checked 'git' @('-C', $FlutterRoot, 'apply', $Patch)
        if ($RefreshTool) {
            $stamp = Join-Path $FlutterRoot 'bin/cache/flutter_tools.stamp'
            Set-Content -LiteralPath $stamp -Value '"refresh-visual-studio-generator:"' -Encoding ascii
        }
    }
}

function Build-Component {
    param([string]$Directory = $componentRoot)
    if (!$MSBuild) {
        $programFilesX86 = [Environment]::GetEnvironmentVariable('ProgramFiles(x86)')
        $vswhere = Join-Path $programFilesX86 'Microsoft Visual Studio/Installer/vswhere.exe'
        $MSBuild = & $vswhere -latest -products '*' -requires Microsoft.Component.MSBuild -find 'MSBuild\Current\Bin\amd64\MSBuild.exe' |
            Select-Object -First 1
    }
    if (!$MSBuild -or !(Test-Path -LiteralPath $MSBuild -PathType Leaf)) {
        throw 'Set -MSBuild to the x64 MSBuild executable for a Visual Studio installation with v142.'
    }
    Assert-PinnedSource $componentRoot $componentRevision
    if ($Custom) {
        $patch = Join-Path $PSScriptRoot 'patches/windowinjection-appearance.patch'
        Invoke-Checked 'git' @('-C', $componentRoot, 'apply', '--check', $patch)
        Invoke-Checked 'git' @('-C', $componentRoot, 'archive', '--format=zip',
            "--output=$Directory.zip", $componentRevision)
        Expand-Archive -LiteralPath "$Directory.zip" -DestinationPath $Directory
        $oldCeiling = $env:GIT_CEILING_DIRECTORIES
        $env:GIT_CEILING_DIRECTORIES = Split-Path -Parent $Directory
        Push-Location -LiteralPath $Directory
        try {
            Invoke-Checked 'git' @('apply', '--whitespace=nowarn', $patch)
        }
        finally {
            Pop-Location
            $env:GIT_CEILING_DIRECTORIES = $oldCeiling
        }
    }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    Invoke-Checked $MSBuild @(
        (Join-Path $Directory 'WindowInjection/WindowInjection.vcxproj'),
        '-nologo', '-t:Rebuild', '-p:Configuration=Release', '-p:Platform=x64',
        '-p:TargetVersion=Windows10'
    )
    Write-Host "Privacy component build seconds $([Math]::Round($timer.Elapsed.TotalSeconds, 2))"
    return (Join-Path $Directory 'WindowInjection/x64/Release/WindowInjection.dll')
}

if ($Stage -eq 'Component') {
    $output = New-StageOutput
    $componentDll = if ($Custom) { Build-Component "$output-source" } else { Build-Component }
    Copy-Item -LiteralPath $componentDll -Destination $output
    if ($Custom) {
        Copy-Item -LiteralPath (Join-Path $componentRoot 'LICENSE') -Destination $output
    }
    Export-Hashes $output
    Write-Host "Artifacts $output"
    return
}

$sourcePaths = @('.', ':(exclude).custom-build/**', ':(exclude)docs/**', ':(exclude).gitignore', ':(exclude)CHANGELOG_CUSTOM.md',
    ':(exclude)scripts/Build-WindowsBaseline.ps1', ':(exclude)scripts/bridge/**',
    ':(exclude)scripts/flutter-3.24.5-vs2026.patch')
$sourceRevision = Get-Revision $source
if ($Custom) {
    Invoke-Checked 'git' @('-C', $source, 'merge-base', '--is-ancestor', $rustdeskRevision, 'HEAD')
    Assert-PinnedSource $source $sourceRevision
    Invoke-Checked 'git' @('-C', $source, 'diff', '--exit-code', $rustdeskRevision, '--',
        'Cargo.lock', 'flutter/pubspec.lock', 'vcpkg.json', 'AGENTS.md')
} else {
    Assert-PinnedSource $source $rustdeskRevision $sourcePaths -AllowDocumentationCommits
}
Assert-PinnedSource (Join-Path $source 'libs/hbb_common') $commonRevision
if ((Get-Revision $vcpkgRoot) -ne $vcpkgRevision) {
    throw "Expected vcpkg revision $vcpkgRevision in $vcpkgRoot"
}

$oldPath = $env:Path
$oldVcpkgRoot = $env:VCPKG_ROOT
$oldVcpkgMetrics = $env:VCPKG_DISABLE_METRICS
$oldCargoHome = $env:CARGO_HOME
$oldRustupHome = $env:RUSTUP_HOME
$oldLibclangPath = $env:LIBCLANG_PATH
$oldCargoTarget = $env:CARGO_BUILD_TARGET
$oldCargoTargetDir = $env:CARGO_TARGET_DIR
$oldCargoGit = $env:CARGO_NET_GIT_FETCH_WITH_CLI
$oldCargoOffline = $env:CARGO_NET_OFFLINE
$oldPubCache = $env:PUB_CACHE

Push-Location -LiteralPath $source
try {
    $env:VCPKG_ROOT = $vcpkgRoot
    $env:VCPKG_DISABLE_METRICS = '1'
    if ($Stage -eq 'Dependencies') {
        Invoke-Checked (Join-Path $vcpkgRoot 'vcpkg.exe') @(
            'install', '--triplet', 'x64-windows-static', '--host-triplet', 'x64-windows-static',
            "--x-install-root=$vcpkgRoot/installed"
        )
        return
    }

    $missing = @()
    if (!$FlutterRoot) { $FlutterRoot = Join-Path $BuildRoot 'flutter-3.24.5/flutter' }
    if (!$LlvmBin) {
        $LlvmBin = Join-Path $vcpkgRoot 'downloads/tools/clang/clang-15.0.6/bin'
        if (!(Test-Path -LiteralPath (Join-Path $LlvmBin 'clang.exe'))) {
            $LlvmBin = Join-Path $BuildRoot 'llvm-15.0.6/bin'
        }
    }
    if (!$EngineArchive) { $EngineArchive = Join-Path $BuildRoot 'windows-x64-release.zip' }
    if (!(Test-Path -LiteralPath (Join-Path $FlutterRoot 'bin/flutter.bat'))) {
        $missing += 'Flutter 3.24.5 (-FlutterRoot)'
    }
    $clangPath = Join-Path $LlvmBin 'clang.exe'
    $clangHeader = Join-Path (Split-Path -Parent $LlvmBin) 'lib/clang/15.0.6/include/stdint.h'
    if (!(Test-Path -LiteralPath $clangPath) -or
        !(Test-Path -LiteralPath (Join-Path $LlvmBin 'libclang.dll')) -or
        !(Test-Path -LiteralPath $clangHeader)) {
        $missing += 'complete LLVM 15.0.6 distribution with resource headers (-LlvmBin)'
    }
    if (!(Test-Path -LiteralPath $EngineArchive -PathType Leaf)) {
        $missing += 'RustDesk Windows x64 engine (-EngineArchive)'
    }
    if (!$BridgeArchive -or !(Test-Path -LiteralPath $BridgeArchive -PathType Leaf) -or !$BridgeSha256) {
        $missing += 'verified 1.5.3 CI bridge archive (-BridgeArchive and -BridgeSha256)'
    }
    if (!(Test-Path -LiteralPath (Join-Path $vcpkgRoot 'installed/x64-windows-static/lib/avcodec.lib'))) {
        $missing += 'static vcpkg libraries (-Stage Dependencies)'
    }
    $env:CARGO_HOME = Join-Path $BuildRoot 'cargo'
    $env:RUSTUP_HOME = Join-Path $BuildRoot 'rustup'
    $cargoBin = Join-Path $env:CARGO_HOME 'bin'
    if (!(Test-Path -LiteralPath (Join-Path $cargoBin 'cargo.exe'))) {
        $missing += 'workspace Rust and Cargo 1.75.0 (see BUILD_GUIDE.md)'
    }
    if ($missing) { throw "Missing Windows x64 baseline inputs: $($missing -join '; ')" }

    $flutterBin = Join-Path $FlutterRoot 'bin'
    $flutter = Join-Path $flutterBin 'flutter.bat'
    $env:Path = "$cargoBin;$flutterBin;$LlvmBin;$oldPath"
    $env:LIBCLANG_PATH = $LlvmBin
    $env:CARGO_BUILD_TARGET = $null
    $env:CARGO_TARGET_DIR = $null
    $env:CARGO_NET_GIT_FETCH_WITH_CLI = 'true'
    if ($Offline) { $env:CARGO_NET_OFFLINE = 'true' }
    $env:PUB_CACHE = Join-Path $BuildRoot 'pub-cache'
    if ((rustc --version) -notmatch '^rustc 1\.75\.0\b' -or $LASTEXITCODE -ne 0) {
        throw 'Rust 1.75.0 is required'
    }
    $clangVersion = & $clangPath --version | Select-Object -First 1
    if ($LASTEXITCODE -ne 0 -or $clangVersion -notmatch '^clang version 15\.0\.6\b') {
        throw 'Clang 15.0.6 is required'
    }
    if ((Get-Revision $FlutterRoot) -ne $flutterRevision) { throw 'Flutter 3.24.5 is required' }
    Assert-Hash $EngineArchive $engineSha256
    Assert-Hash $BridgeArchive $BridgeSha256

    $output = New-StageOutput
    $bridgeDir = "$output-bridge"
    Expand-Archive -LiteralPath $BridgeArchive -DestinationPath $bridgeDir
    foreach ($file in @('src/bridge_generated.rs', 'src/bridge_generated.io.rs',
            'flutter/lib/generated_bridge.dart', 'flutter/lib/generated_bridge.freezed.dart')) {
        $generated = Join-Path $bridgeDir $file
        if (!(Test-Path -LiteralPath $generated -PathType Leaf)) { throw "Bridge archive is missing $file" }
        Copy-Item -LiteralPath $generated -Destination (Join-Path $source $file) -Force
    }

    if ($VisualStudio2026) {
        Apply-FlutterPatch (Join-Path $PSScriptRoot 'flutter-3.24.5-vs2026.patch') -RefreshTool
    }
    if (!$Offline) {
        Invoke-Checked $flutter @('doctor', '-v')
        Invoke-Checked $flutter @('precache', '--windows')
    }
    Apply-FlutterPatch (Join-Path $source '.github/patches/flutter_3.24.4_dropdown_menu_enableFilter.diff')
    $engineDir = Join-Path $FlutterRoot 'bin/cache/artifacts/engine/windows-x64-release'
    Expand-Archive -LiteralPath $EngineArchive -DestinationPath $engineDir -Force
    Push-Location -LiteralPath (Join-Path $source 'flutter')
    try {
        if ($ResolvedFlutterPackageConfigSha256) {
            Assert-Hash '.dart_tool/package_config.json' $ResolvedFlutterPackageConfigSha256
        }
        else {
            $pubArgs = @('pub', 'get', '--enforce-lockfile')
            if ($Offline) { $pubArgs += '--offline' }
            Invoke-Checked $flutter $pubArgs
        }
    }
    finally {
        Pop-Location
    }

    $componentDll = if ($Custom) { Build-Component "$output-component" } else { Build-Component }
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $buildArgs = @('build.py', '--portable', '--flutter', '--skip-portable-pack', '--hwcodec', '--vram')
    if ($Offline) { $buildArgs += '--skip-flutter-pub' }
    Invoke-Checked 'python' $buildArgs
    Write-Host "Application build seconds $([Math]::Round($timer.Elapsed.TotalSeconds, 2))"
    Invoke-Checked 'git' @('diff', '--exit-code', $rustdeskRevision, '--', 'Cargo.lock', 'flutter/pubspec.lock')
    if ($Custom) { Assert-PinnedSource $source $sourceRevision }
    $runner = Join-Path $source 'flutter/build/windows/x64/runner/Release'
    $version = (& (Join-Path $runner 'rustdesk.exe') --version | Out-String).Trim()
    if ($LASTEXITCODE -ne 0 -or $version -ne '1.5.3') {
        throw "Runner version check failed: $version"
    }
    Get-ChildItem -LiteralPath $runner | Copy-Item -Destination $output -Recurse
    Copy-Item -LiteralPath $componentDll -Destination $output
    if ($Custom) {
        Copy-Item -LiteralPath (Join-Path $source 'LICENCE') -Destination (Join-Path $output 'LICENSE-RustDesk.txt')
        Copy-Item -LiteralPath (Join-Path $componentRoot 'LICENSE') -Destination (Join-Path $output 'LICENSE-RustDeskTempTopMostWindow.txt')
    }
    $inputs = @(
        "source=$sourceRevision",
        "common=$commonRevision",
        "component=$componentRevision",
        "vcpkg=$vcpkgRevision",
        "flutter=$flutterRevision",
        "engine_sha256=$engineSha256",
        "bridge_sha256=$BridgeSha256"
    )
    if ($env:CARGO_PROFILE_RELEASE_LTO) {
        $inputs += "cargo_profile_release_lto=$env:CARGO_PROFILE_RELEASE_LTO"
    }
    if ($ResolvedFlutterPackageConfigSha256) {
        $inputs += "resolved_flutter_package_config_sha256=$ResolvedFlutterPackageConfigSha256"
    }
    if ($Custom) {
        $patch = Join-Path $PSScriptRoot 'patches/windowinjection-appearance.patch'
        $inputs += "component_patch_sha256=$((Get-FileHash -LiteralPath $patch).Hash)"
    }
    $inputs | Set-Content -LiteralPath (Join-Path $output 'BUILD-INPUTS.txt') -Encoding ascii
    Export-Hashes $output
    Write-Host "Artifacts $output"

    if ($SkipTests) { return }
    Invoke-Checked 'cargo' @('test', '--locked', '--lib', '--features', 'hwcodec,vram,flutter')
    Invoke-Checked 'cargo' @('test', '--locked', '-p', 'clipboard')
    Invoke-Checked 'python' @('-m', 'unittest', 'res/update/test_generate_update_metadata.py',
        'res/update/test_update_metadata_cli.py', 'res/update/test_macos_update_scripts.py')
}
finally {
    Pop-Location
    $env:Path = $oldPath
    $env:VCPKG_ROOT = $oldVcpkgRoot
    $env:VCPKG_DISABLE_METRICS = $oldVcpkgMetrics
    $env:CARGO_HOME = $oldCargoHome
    $env:RUSTUP_HOME = $oldRustupHome
    $env:LIBCLANG_PATH = $oldLibclangPath
    $env:CARGO_BUILD_TARGET = $oldCargoTarget
    $env:CARGO_TARGET_DIR = $oldCargoTargetDir
    $env:CARGO_NET_GIT_FETCH_WITH_CLI = $oldCargoGit
    $env:CARGO_NET_OFFLINE = $oldCargoOffline
    $env:PUB_CACHE = $oldPubCache
}
