#!/usr/bin/env bash
set -euo pipefail

readonly source_sha=515564aee6abaf1a73c09ca1fa74910803380fc7e9bd9adfbb3ebd497250e3c0
readonly common_sha=335748229bf49e30d603be1f9c2b1256b420cf941192749444e870664ba8144a
readonly -a generated=(
    src/bridge_generated.rs
    src/bridge_generated.io.rs
    flutter/lib/generated_bridge.dart
    flutter/lib/generated_bridge.freezed.dart
)

printf '%s  %s\n' "$source_sha" /input/rustdesk-1.5.3.tar \
    "$common_sha" /input/hbb-common.tar | sha256sum -c -
mkdir /work
cd /work
tar -xf /input/rustdesk-1.5.3.tar
mkdir -p libs/hbb_common
tar -xf /input/hbb-common.tar -C libs/hbb_common

git init -q
git add -f -- .
git -c user.name='RustDesk baseline' -c user.email='baseline@localhost' \
    -c core.hooksPath=/dev/null commit -qm 'Record pinned archive contents'

{
    rustc --version
    cargo --version
    cargo expand --version
    flutter_rust_bridge_codegen --version
    flutter --version
    dpkg-query -W
} > /out/tool-versions.txt

# Match the tagged x64 CI bridge job. These pubspec changes stay inside this container.
sed -i 's/extended_text: 14\.0\.0/extended_text: 13.0.0/g' flutter/pubspec.yaml
(cd flutter && flutter pub get)
flutter_rust_bridge_codegen --rust-input ./src/flutter_ffi.rs \
    --dart-output ./flutter/lib/generated_bridge.dart \
    --c-output ./flutter/macos/Runner/bridge_generated.h
cp ./flutter/macos/Runner/bridge_generated.h ./flutter/ios/Runner/bridge_generated.h

git diff --check
git diff -- flutter/pubspec.yaml flutter/pubspec.lock > /out/bridge-pubspec.diff
git diff --exit-code -- . ':(exclude)flutter/pubspec.yaml' ':(exclude)flutter/pubspec.lock'
git status --porcelain --untracked-files=all > /out/bridge-source-status.txt
test -z "$(git ls-files --others --exclude-standard)"
for file in "${generated[@]}"; do
    test -s "$file"
done
sha256sum "${generated[@]}" > /out/bridge-files.sha256
zip -X /out/bridge-artifact-1.5.3.zip "${generated[@]}"
(cd /out && sha256sum bridge-artifact-1.5.3.zip > bridge-artifact-1.5.3.sha256)
