#!/usr/bin/env bash
# Builds llama.cpp for the iPhone on Linux, with the tools xtool's Darwin SDK
# build uses (Swift's clang, the iPhoneOS SDK, llvm-ar), into a static
# llama.xcframework that Device Lab can use in place of llama.cpp's prebuilt
# release. Step 3 of docs/metal-kernels-plan.md: our own build is what lets
# us change llama.cpp's Metal kernels (the prebuilt one embeds its kernel
# source, so nothing can be swapped in).
#
#   scripts/build-llama-ios.sh            build (cached by source and patches)
#   scripts/build-llama-ios.sh --force    rebuild even if the stamp matches
#
# Then build Device Lab against it:
#
#   FORGE_LLAMA_LOCAL=1 forge run ios --project examples/device-lab
#
# Package.swift reads FORGE_LLAMA_LOCAL: unset, Device Lab uses the prebuilt
# release as before. The local framework has only the iPhone slice, so
# leave FORGE_LLAMA_LOCAL unset for macOS host tests. If SwiftPM keeps the
# old choice after you switch, remove .build/ (it caches the manifest).
#
# Settings (environment):
#   LLAMA_REPO     git URL (default ggml-org/llama.cpp)
#   LLAMA_REF      tag or commit (default b12596, the prebuilt release's)
#   LLAMA_PATCHES  directory of *.patch files applied in name order (default
#                  scripts/llama-patches if it exists)
#   LLAMA_CACHE    work directory (default ~/.cache/forge/llama-ios)
#   SDKROOT, FORGE_IOS_CC, FORGE_IOS_DEPLOYMENT_TARGET as in build-package.sh
#
# Heavy (about 5-15 minutes, several cores): on the shared laptop run it in
# the build queue, `forge queue run --note "<thread>" -- scripts/build-llama-ios.sh`.
set -euo pipefail

say() { printf '[llama-ios] %s\n' "$*"; }
fail() { printf '[llama-ios] error: %s\n' "$*" >&2; exit 1; }

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
app="$(cd "$here/.." && pwd)"
force=0
[[ "${1:-}" == "--force" ]] && force=1

repo="${LLAMA_REPO:-https://github.com/ggml-org/llama.cpp}"
ref="${LLAMA_REF:-b12596}"
patches="${LLAMA_PATCHES:-$here/llama-patches}"
cache="${LLAMA_CACHE:-$HOME/.cache/forge/llama-ios}"
out="$app/Generated/llama/llama.xcframework"
min_ios="${FORGE_IOS_DEPLOYMENT_TARGET:-17.0}"
target="arm64-apple-ios$min_ios"

command -v cmake >/dev/null || fail "cmake is missing (sudo apt install cmake)"
command -v git >/dev/null || fail "git is missing"
generator="Unix Makefiles"
command -v ninja >/dev/null && generator="Ninja"

# --- the tools: the same discovery as scripts/build-package.sh -------------------
sdk="${SDKROOT:-}"
toolset_dir=""
if [[ -z "$sdk" ]] && command -v xcrun >/dev/null 2>&1; then
  sdk="$(xcrun --sdk iphoneos --show-sdk-path 2>/dev/null || true)"
fi
if [[ -z "$sdk" ]] && command -v swift >/dev/null 2>&1; then
  config="$(swift sdk configure darwin aarch64-apple-ios --show-configuration 2>/dev/null \
    || swift sdk configure darwin arm64-apple-ios --show-configuration 2>/dev/null || true)"
  sdk="$(echo "$config" | awk -F': ' '/sdkRootPath/ {print $2; exit}')"
  toolset="$(echo "$config" | awk -F': ' '/toolsetPaths/ {print $2; exit}' | tr -d '[]"' | cut -d, -f1)"
  [[ -n "$toolset" ]] && toolset_dir="$(dirname "$toolset")"
fi
[[ -n "$sdk" && -d "$sdk" ]] || fail "no iPhoneOS SDK (install xtool's Darwin SDK: xtool setup)"

cc="${FORGE_IOS_CC:-}"
if [[ -z "$cc" ]] && command -v swift >/dev/null 2>&1; then
  swift_bin="$(dirname "$(readlink -f "$(command -v swift)")")"
  [[ -x "$swift_bin/clang" ]] && cc="$swift_bin/clang"
fi
[[ -n "$cc" ]] || cc="$(command -v clang || true)"
[[ -n "$cc" ]] || fail "no clang (Swift's, from the toolchain xtool uses)"
cxx="${cc%clang}clang++"
[[ -x "$cxx" ]] || cxx="$cc"
tools_bin="$(dirname "$cc")"
ar=""
for candidate in "$tools_bin/llvm-ar" "$(command -v llvm-ar || true)"; do
  if [[ -z "$ar" && -n "$candidate" && -x "$candidate" ]]; then ar="$candidate"; fi
done
[[ -n "$ar" ]] || fail "no llvm-ar (GNU ar can't index Mach-O archives; it comes with Swift's toolchain)"
ranlib="${ar%llvm-ar}llvm-ranlib"
[[ -x "$ranlib" ]] || ranlib="$(command -v llvm-ranlib || echo "$ar")"
# CMake's Apple platform files insist on install_name_tool, which Linux lacks. Only shared
# libraries need it and this build makes static ones, so /bin/true stands in when no LLVM copy exists.
install_name_tool=""
for candidate in "$tools_bin/llvm-install-name-tool" "$(command -v llvm-install-name-tool || true)" \
                 "$(command -v install_name_tool || true)" /bin/true; do
  if [[ -z "$install_name_tool" && -n "$candidate" && -x "$candidate" ]]; then install_name_tool="$candidate"; fi
done
say "clang: $cc"
say "SDK: $sdk"
say "install_name_tool: $install_name_tool"
say "target: $target"
say "source: $repo @ $ref"

# --- the source --------------------------------------------------------------------
src="$cache/src"
mkdir -p "$cache"
if [[ ! -d "$src/.git" ]]; then
  git init -q "$src"
  git -C "$src" remote add origin "$repo"
fi
git -C "$src" remote set-url origin "$repo"
git -C "$src" fetch -q --depth 1 origin "$ref" || git -C "$src" fetch -q --depth 1 origin "refs/tags/$ref:refs/tags/$ref"
git -C "$src" checkout -q --force FETCH_HEAD
git -C "$src" clean -qfdx
commit="$(git -C "$src" rev-parse HEAD)"
patch_list=()
if [[ -d "$patches" ]]; then
  while IFS= read -r p; do patch_list+=("$p"); done < <(find "$patches" -maxdepth 1 -name '*.patch' | sort)
fi
for p in "${patch_list[@]}"; do
  say "patch: $(basename "$p")"
  git -C "$src" apply --whitespace=nowarn "$p" || fail "patch $(basename "$p") does not apply to $ref"
done

stamp_want="$commit $(cat "${patch_list[@]}" /dev/null | sha256sum | cut -c1-16) $min_ios"
stamp="$out/../.stamp"
if [[ $force -eq 0 && -f "$stamp" && "$(cat "$stamp")" == "$stamp_want" && -d "$out" ]]; then
  say "up to date: $out"
  exit 0
fi

# --- configure and build ---------------------------------------------------------
build="$cache/build"
rm -rf "$build"
flags="-target $target -isysroot $sdk"
cmake -S "$src" -B "$build" -G "$generator" \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_SYSTEM_NAME=iOS \
  -DCMAKE_SYSTEM_PROCESSOR=arm64 \
  -DCMAKE_OSX_SYSROOT="$sdk" \
  -DCMAKE_OSX_ARCHITECTURES=arm64 \
  -DCMAKE_OSX_DEPLOYMENT_TARGET="$min_ios" \
  -DCMAKE_C_COMPILER="$cc" \
  -DCMAKE_CXX_COMPILER="$cxx" \
  -DCMAKE_OBJC_COMPILER="$cc" \
  -DCMAKE_ASM_COMPILER="$cc" \
  -DCMAKE_C_COMPILER_TARGET="$target" \
  -DCMAKE_CXX_COMPILER_TARGET="$target" \
  -DCMAKE_OBJC_COMPILER_TARGET="$target" \
  -DCMAKE_ASM_COMPILER_TARGET="$target" \
  -DCMAKE_C_FLAGS="$flags" \
  -DCMAKE_CXX_FLAGS="$flags" \
  -DCMAKE_OBJC_FLAGS="$flags" \
  -DCMAKE_ASM_FLAGS="$flags" \
  -DCMAKE_AR="$ar" \
  -DCMAKE_RANLIB="$ranlib" \
  -DCMAKE_INSTALL_NAME_TOOL="$install_name_tool" \
  -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY \
  -DBUILD_SHARED_LIBS=OFF \
  -DLLAMA_BUILD_COMMON=OFF \
  -DLLAMA_BUILD_APP=OFF \
  -DLLAMA_BUILD_EXAMPLES=OFF \
  -DLLAMA_BUILD_TOOLS=OFF \
  -DLLAMA_BUILD_TESTS=OFF \
  -DLLAMA_BUILD_SERVER=OFF \
  -DLLAMA_CURL=OFF \
  -DLLAMA_OPENSSL=OFF \
  -DGGML_NATIVE=OFF \
  -DGGML_OPENMP=OFF \
  -DGGML_BLAS=OFF \
  -DGGML_METAL=ON \
  -DGGML_METAL_EMBED_LIBRARY=ON \
  -DGGML_METAL_TARGET_OS=ios
cmake --build "$build" --config Release -j "$(nproc 2>/dev/null || echo 4)"

# --- one static library ----------------------------------------------------------
mapfile -t libs < <(find "$build" -name '*.a' | sort)
[[ ${#libs[@]} -gt 0 ]] || fail "the build made no static libraries"
for need in libllama.a libggml.a libggml-base.a libggml-cpu.a libggml-metal.a; do
  printf '%s\n' "${libs[@]}" | grep -q "/$need\$" || fail "$need was not built"
done
say "combining: $(printf '%s ' "${libs[@]##*/}")"
work="$cache/framework"
rm -rf "$work"
mkdir -p "$work"
{
  echo "create $work/libllama-combined.a"
  for l in "${libs[@]}"; do echo "addlib $l"; done
  echo "save"
  echo "end"
} | "$ar" -M
"$ranlib" "$work/libllama-combined.a"

# --- the framework, laid out like llama.cpp's release (iPhone slice only) --------
fw="$work/llama.xcframework/ios-arm64/llama.framework"
mkdir -p "$fw/Headers" "$fw/Modules"
cp "$work/libllama-combined.a" "$fw/llama"
for h in include/llama.h ggml/include/ggml.h ggml/include/ggml-opt.h ggml/include/ggml-alloc.h \
  ggml/include/ggml-backend.h ggml/include/ggml-metal.h ggml/include/ggml-cpu.h ggml/include/gguf.h; do
  cp "$src/$h" "$fw/Headers/"
done
[[ -f "$src/ggml/include/ggml-blas.h" ]] && cp "$src/ggml/include/ggml-blas.h" "$fw/Headers/"
cat > "$fw/Modules/module.modulemap" <<'EOF'
framework module llama {
    umbrella "Headers"

    link "c++"
    link framework "Accelerate"
    link framework "Metal"
    link framework "Foundation"

    export *
}
EOF
cat > "$fw/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleExecutable</key><string>llama</string>
    <key>CFBundleIdentifier</key><string>org.ggml.llama</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>llama</string>
    <key>CFBundlePackageType</key><string>FMWK</string>
    <key>CFBundleShortVersionString</key><string>1.0</string>
    <key>CFBundleVersion</key><string>1</string>
    <key>MinimumOSVersion</key><string>$min_ios</string>
    <key>CFBundleSupportedPlatforms</key><array><string>iPhoneOS</string></array>
</dict>
</plist>
EOF
cat > "$work/llama.xcframework/Info.plist" <<'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>AvailableLibraries</key>
    <array>
        <dict>
            <key>BinaryPath</key><string>llama.framework/llama</string>
            <key>LibraryIdentifier</key><string>ios-arm64</string>
            <key>LibraryPath</key><string>llama.framework</string>
            <key>SupportedArchitectures</key><array><string>arm64</string></array>
            <key>SupportedPlatform</key><string>ios</string>
        </dict>
    </array>
    <key>CFBundlePackageType</key><string>XFWK</string>
    <key>XCFrameworkFormatVersion</key><string>1.0</string>
</dict>
</plist>
EOF

rm -rf "$out"
mkdir -p "$(dirname "$out")"
mv "$work/llama.xcframework" "$out"
echo "$stamp_want" > "$stamp"
say "built $out ($(du -sh "$out" | cut -f1)) from $commit${patch_list:+ + ${#patch_list[@]} patch(es)}"
say "next: FORGE_LLAMA_LOCAL=1 forge run ios --project examples/device-lab"
