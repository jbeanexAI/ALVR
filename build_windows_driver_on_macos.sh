#!/bin/sh
# Cross-compiles the Windows SteamVR driver (bin/win64/driver_alvr_server.dll) on macOS.
#
# One-time setup:
#   brew install llvm lld cmake ninja nasm
#   rustup target add x86_64-pc-windows-msvc
#   cargo install --locked cargo-xwin
#   git submodule update --init --depth 1 openvr
#
# cargo-xwin downloads the MSVC C runtime and Windows SDK; XWIN_ACCEPT_LICENSE=1 accepts Microsoft's license for them.
# The driver is built without the GPL FFmpeg software encoder, so its CPU fallback is unavailable; NVENC and AMF are
# unaffected. It links the dynamic MSVC runtime, so the PC needs the Visual C++ 2015-2022 redistributable.
#
# Output: target/x86_64-pc-windows-msvc/release/alvr_server_openvr.dll (+ .pdb). Copy it over
# bin/win64/driver_alvr_server.dll in an existing 20.14.x streamer folder.
set -eu

repo_dir=$(cd "$(dirname "$0")" && pwd)
llvm_bin=$(brew --prefix llvm)/bin
lld_bin=$(brew --prefix lld)/bin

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

cd "$repo_dir/alvr/server_openvr"
cargo xwin build --locked --release --target x86_64-pc-windows-msvc
ls -l "$repo_dir/target/x86_64-pc-windows-msvc/release/alvr_server_openvr.dll"
