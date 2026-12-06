#!/bin/sh
# Cross-compiles the Windows streamer on macOS: the SteamVR driver (bin/win64/driver_alvr_server.dll) and the dashboard
# (ALVR Dashboard.exe). Pass "driver" or "dashboard" to build only one, or "deps" to only build Intel VPL.
#
# One-time setup:
#   brew install llvm lld cmake ninja nasm
#   rustup target add --toolchain <channel from rust-toolchain.toml> x86_64-pc-windows-msvc
#   cargo install --locked cargo-xwin
#   git submodule update --init --depth 1 openvr
#
# cargo-xwin downloads the MSVC C runtime, ATL and Windows SDK; XWIN_ACCEPT_LICENSE=1 accepts Microsoft's license for
# them. The driver links Intel VPL on Windows. The first driver build downloads libvpl and builds it into
# deps/windows/libvpl/alvr_build with cargo-xwin's CMake toolchain, as `cargo xtask prepare-deps` does on Windows.
# The driver is built without the GPL FFmpeg software encoder, so its CPU fallback is unavailable; NVENC, AMF and VPL
# are unaffected. Everything links the static MSVC runtime (.cargo/config.toml sets +crt-static).
#
# The result is staged in build/alvr_streamer_windows with the layout of `cargo xtask build-streamer`: ALVR
# Dashboard.exe, driver.vrdrivermanifest, and bin/win64 with driver_alvr_server.dll (+ .pdb), openvr_api.dll and
# libvpl.dll. The cross-compiled dashboard has no embedded icon (winres only runs on Windows hosts).
set -eu
what=${1:-all}

repo_dir=$(cd "$(dirname "$0")" && pwd)
llvm_bin=$(brew --prefix llvm)/bin
lld_bin=$(brew --prefix lld)/bin
target=x86_64-pc-windows-msvc
release_dir=$repo_dir/target/$target/release
stage_dir=$repo_dir/build/alvr_streamer_windows
vpl_version=2.15.0
vpl_dir=$repo_dir/deps/windows/libvpl

# MSVC accepts the implicit narrowing conversions in FrameRender.cpp's brace initializers; clang-cl rejects them by
# default, and cargo-xwin overwrites CXXFLAGS, so the flag is added through a wrapper.
wrapper_dir=$(mktemp -d)
trap 'rm -rf "$wrapper_dir"' EXIT
printf '#!/bin/sh\nexec "%s/clang-cl" -Wno-c++11-narrowing "$@"\n' "$llvm_bin" > "$wrapper_dir/clang-cl"
chmod +x "$wrapper_dir/clang-cl"

export PATH="$wrapper_dir:$llvm_bin:$lld_bin:$HOME/.cargo/bin:$PATH"
export LIBCLANG_PATH
LIBCLANG_PATH=$(brew --prefix llvm)/lib
export XWIN_ACCEPT_LICENSE=1
# The VPL encoder uses ATL. cargo-xwin doesn't add ATL to a cache that was set up without it, hence a separate cache.
export XWIN_INCLUDE_ATL=true XWIN_ARCH=x86_64
export XWIN_CACHE_DIR="${XWIN_CACHE_DIR:-$HOME/Library/Caches/cargo-xwin-atl}"

build_vpl() {
    rm -rf "$vpl_dir"
    mkdir -p "$vpl_dir"
    curl -fsSL "https://github.com/intel/libvpl/archive/refs/tags/v$vpl_version.tar.gz" |
        tar -xzf - -C "$vpl_dir" --strip-components 1
    # The version resource has a Windows-1252 registered sign, which llvm-rc rejects without a code page option, and
    # CMake passes RC flags to the clang-cl preprocessing step too.
    LC_ALL=C sed -i '' "s/$(printf '\256')/(R)/g" "$vpl_dir/libvpl/src/windows/version.rc.in"
    toolchain=$(cd "$repo_dir" && cargo xwin env --target "$target" |
        sed -n "s/^export CMAKE_TOOLCHAIN_FILE_x86_64_pc_windows_msvc=['\"]*\([^'\";]*\).*/\1/p")
    xwin_dir=$(sed -n 's#^ */imsvc \(.*\)/crt/include$#\1#p' "$toolchain")
    # libvpl only enables CMP0091, which USE_MSVC_STATIC_RUNTIME needs, when MSVC is already defined before project().
    # INSTALL_LIB=OFF skips InstallRequiredSystemLibraries, which looks for a Visual Studio installation and fails on
    # macOS; the DLL it would install is copied by hand instead. The toolchain clears CMake's default Windows libraries,
    # so the ones the dispatcher uses are linked explicitly.
    cmake -S "$vpl_dir" -B "$vpl_dir/build" -G Ninja -DCMAKE_BUILD_TYPE=Release -DCMAKE_TOOLCHAIN_FILE="$toolchain" \
        -DCMAKE_POLICY_DEFAULT_CMP0091=NEW -DUSE_MSVC_STATIC_RUNTIME=ON -DINSTALL_LIB=OFF -DINSTALL_EXAMPLES=OFF \
        -DCMAKE_SHARED_LINKER_FLAGS="advapi32.lib ole32.lib" -DCMAKE_INSTALL_PREFIX="$vpl_dir/alvr_build"
    # The toolchain passes the SDK headers to C/C++ compiles only. Resource files are preprocessed with clang-cl, which
    # also reads INCLUDE (separated by ';' on every host).
    INCLUDE="$xwin_dir/crt/include;$xwin_dir/sdk/include/ucrt;$xwin_dir/sdk/include/um;$xwin_dir/sdk/include/shared" \
        cmake --build "$vpl_dir/build"
    cmake --install "$vpl_dir/build"
    mkdir -p "$vpl_dir/alvr_build/bin"
    cp "$vpl_dir/build/libvpl.dll" "$vpl_dir/alvr_build/bin/"
}

if [ "$what" = deps ] || { [ "$what" != dashboard ] && [ ! -f "$vpl_dir/alvr_build/bin/libvpl.dll" ]; }; then
    build_vpl
fi
if [ "$what" = all ] || [ "$what" = driver ]; then
    (cd "$repo_dir/alvr/server_openvr" && cargo xwin build --locked --release --target "$target")
    mkdir -p "$stage_dir/bin/win64"
    cp "$release_dir/alvr_server_openvr.dll" "$stage_dir/bin/win64/driver_alvr_server.dll"
    cp "$release_dir/alvr_server_openvr.pdb" "$stage_dir/bin/win64/alvr_server_openvr.pdb"
    cp "$repo_dir/openvr/bin/win64/openvr_api.dll" "$vpl_dir/alvr_build/bin/libvpl.dll" "$stage_dir/bin/win64/"
    cp "$repo_dir/alvr/xtask/resources/driver.vrdrivermanifest" "$stage_dir/"
fi
if [ "$what" = all ] || [ "$what" = dashboard ]; then
    (cd "$repo_dir" && cargo xwin build --locked --release --target "$target" -p alvr_dashboard)
    mkdir -p "$stage_dir"
    cp "$release_dir/alvr_dashboard.exe" "$stage_dir/ALVR Dashboard.exe"
fi
if [ "$what" != deps ]; then
    ls -lR "$stage_dir"
fi
