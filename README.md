# RustDesk Custom Edition

RustDesk Custom Edition is an independent experimental source fork of the [RustDesk](https://github.com/rustdesk/rustdesk) remote desktop project. The custom release is based on the official 1.5.3 source. The fork's `master` tracks official upstream. The Custom Edition is developed on `custom-edition`, with frozen release source on `release/1.5.3-rc3`.

## What the custom edition adds

| Area | RustDesk 1.5.3 baseline | Custom Edition RC3 |
| --- | --- | --- |
| Windows Privacy Mode 1 appearance | Built-in privacy presentation | Configurable local backgrounds and wallpaper, optional status text, tint, scaling and decorative elements |
| Emergency exit | Existing local Ctrl+P shortcut | Standard or compact instructions that keep Ctrl+P visible |
| Windows lock protection | Existing upstream session behavior | Optional Windows workstation lock request and confirmation on local privacy exit, plus separately configurable session-end policies |
| State and audit | Standard privacy-state events | Local exit notifications, opt-in audit logging, and controller state synchronization across late updates and reconnects |
| Protected appearance saves | Standard Windows privilege model | A scoped save with UAC approval, draft preservation on cancellation, and a readable result |
| Diagnostics | Standard RustDesk logs | Optional Windows connection phase tracing for troubleshooting |

The custom host implementation targets Windows. RC3 Windows x64 artifacts were built for isolated evaluation. Linux and macOS runtime compatibility for these additions remains unverified. Consult the [official RustDesk project](https://github.com/rustdesk/rustdesk) for upstream platform support.

## Demonstrate in a test lab

Use authorized test endpoints and a solid-color or synthetic checkerboard image. Enable Windows Privacy Mode 1 and show the appearance on the local display and the controller state separately. Press Ctrl+P on the host. Record the actual Windows lock screen only when lock protection is enabled, the controller checkbox clearing, and the result of a deliberate activation after normal authentication. Stop recording before entering credentials. Crop out peer IDs, usernames, filenames, addresses and desktop notifications. Reproduce disconnect and reconnect with the host console available.

## Build Windows x64

Use a clean checkout and the x64 Visual Studio Developer PowerShell. The demonstrated build used Rust 1.75.0, Flutter 3.24.5, LLVM 15.0.6 with resource headers, and the pinned vcpkg tree. The native component uses MSVC v142. The experimental MSI build used WiX 4.0.5 and the installed v145 toolset.

```powershell
git submodule update --init --recursive
$buildRoot = Join-Path (Get-Location).Path '.custom-build'
New-Item -ItemType Directory -Force $buildRoot | Out-Null
git clone https://github.com/rustdesk-org/RustDeskTempTopMostWindow.git (Join-Path $buildRoot 'RustDeskTempTopMostWindow')
git -C (Join-Path $buildRoot 'RustDeskTempTopMostWindow') checkout --detach ecd8d6a139eee76845ea66423fb739af450fda90
git clone https://github.com/microsoft/vcpkg.git (Join-Path $buildRoot 'vcpkg')
git -C (Join-Path $buildRoot 'vcpkg') checkout --detach 9e593bb18ea69cc5095e012465dcd675a822ed0d
$env:VCPKG_ROOT = Join-Path $buildRoot 'vcpkg'
$env:VCPKG_DISABLE_METRICS = '1'
& (Join-Path $env:VCPKG_ROOT 'bootstrap-vcpkg.bat') -disableMetrics
$installRoot = Join-Path $env:VCPKG_ROOT 'installed'
& (Join-Path $env:VCPKG_ROOT 'vcpkg.exe') install --triplet x64-windows-static --host-triplet x64-windows-static "--x-install-root=$installRoot"
```

Stage Flutter 3.24.5 at `.custom-build/flutter-3.24.5/flutter` and the complete LLVM 15.0.6 distribution. Pass `-LlvmBin` if LLVM is outside the standard build paths. Save the official Windows x64 Rust bootstrap as `.custom-build/rustup-init.exe`. Obtain the Windows x64 engine archive from the upstream release and store it as `.custom-build/windows-x64-release.zip`. The build script checks the expected SHA-256. The upstream asset uses a mutable tag, so preserve the verified archive and its provenance if the asset changes. [Rust toolchain](https://www.rust-lang.org/tools/install) · [Flutter SDK archive](https://docs.flutter.dev/install/archive) · [LLVM 15.0.6](https://github.com/llvm/llvm-project/releases/tag/llvmorg-15.0.6) · [RustDesk engine](https://github.com/rustdesk/engine/releases/download/main/windows-x64-release.zip)

```powershell
$env:CARGO_HOME = Join-Path $buildRoot 'cargo'
$env:RUSTUP_HOME = Join-Path $buildRoot 'rustup'
& (Join-Path $buildRoot 'rustup-init.exe') -y --no-modify-path --profile minimal --default-toolchain 1.75.0-x86_64-pc-windows-msvc
```

Obtain a verified bridge archive from the pinned 1.5.3 workflow or the isolated recipe in `scripts/bridge`. The recipe records its pinned generator and expects Git archives of the official application commit and its pinned `hbb_common` commit. Consult the repository guidance and build authorization before invoking the generator. Generated bindings belong in the build workspace. [Upstream bridge workflow](https://github.com/rustdesk/rustdesk/blob/1.5.3/.github/workflows/bridge.yml)

```powershell
$env:CARGO_BUILD_JOBS = '1'
$env:RUST_MIN_STACK = '33554432'
$env:CARGO_PROFILE_RELEASE_LTO = 'thin'
$bridge = Read-Host 'Path to the verified 1.5.3 bridge archive'
$bridgeSha = Read-Host 'SHA-256 from verified bridge provenance'
& .\scripts\Build-WindowsBaseline.ps1 -Stage Application -Custom -BuildRoot $buildRoot -BridgeArchive $bridge -BridgeSha256 $bridgeSha
```

Use `-VisualStudio2026` on Visual Studio 2026 or `-Offline` for a fully staged cache. Use `-SkipTests` to separate packaging from regression tests. The application stage applies the included overlay patch to the pinned MIT-licensed component and records source and dependency inputs. For MSI packaging, stage NuGet 6.12.1 and the upstream-pinned USB Mobile Monitor archive under `.custom-build/packaging`. The installer script validates both hashes. Pass the staged runner directory and the installed supported MSVC toolset to `scripts/Build-WindowsCustomInstaller.ps1`. The MSI uses the upstream RustDesk upgrade identity and should be tested only on an authorized disposable system with rollback. [NuGet 6.12.1](https://dist.nuget.org/win-x86-commandline/v6.12.1/nuget.exe) · [Pinned USB Mobile Monitor distribution](https://github.com/rustdesk-org/rdev/releases/tag/usbmmidd_v2)

These instructions provide the build inputs and process. A sanitized checkout has its own Git revision, so generated provenance and time-dependent package metadata can differ from an earlier local build.

## Security and limitations

The preview is for lab testing. Keep normal Windows authentication, local access, and administrator recovery available. A workstation lock request and actual lock confirmation are separate outcomes. Capture exclusion depends on Windows and the capture path. The local cursor can remain visible, and a dropped connection can prevent an exit notification from reaching the controller. Paired hardware validation, transition exposure, UAC cancellation, installer rollback and comparative performance need acceptance evidence for this release.

Report a vulnerability privately to the maintainer of the affected project. For fork-specific reports use the fork's private reporting channel once enabled. For upstream issues use the official security reporting page. Supply a minimal reproduction without credentials, real session IDs or personal desktop images. [Upstream security page](https://github.com/rustdesk/rustdesk/security)

## License and contributions

RustDesk and this application's corresponding source use the GNU Affero General Public License, version 3, as documented in [LICENCE](LICENCE). The separately maintained Windows overlay's baseline retains its MIT notice. The MSI packaging inputs can include Amyuni Technologies Inc.'s USB Mobile Monitor driver under its separate notice. Preserve those notices and review corresponding-source and dependency obligations before distributing binaries. [Overlay license](https://github.com/rustdesk-org/RustDeskTempTopMostWindow/blob/ecd8d6a139eee76845ea66423fb739af450fda90/LICENSE)

Independent upstream proposals are planned for Flutter privacy-state synchronization, Windows privacy appearance, optional local-exit locking and administrator elevation UX. Follow upstream's current approval and testing process. [Contribution guidelines](https://github.com/rustdesk/rustdesk/blob/master/docs/CONTRIBUTING.md) · [Feature approval policy](https://github.com/rustdesk/rustdesk/discussions/17223)

Thanks to RustDesk and native component contributors. The project owner defined the requirements and feature design, directed development, performed physical Windows testing, discovered and reproduced bugs, and reviewed and coordinated implementation. OpenAI Codex assisted with implementation, tests, investigation and documentation. No RustDesk maintainer endorsement is claimed.
