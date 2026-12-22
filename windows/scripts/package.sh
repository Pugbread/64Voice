#!/bin/bash
# Builds 64Voice for Windows and packs it as a zip: scripts/package.sh x64|arm64
#
# On Windows this uses the Visual C++ build tools, elsewhere llvm-mingw (its bin folder has to be on the PATH).
# The result doesn't depend on which one: neither needs a runtime to be installed.
# DIST: where the zip goes, by default dist/.
set -euo pipefail

# ONNX Runtime with the C++ runtime built in and without a telemetry client. Microsoft's own download needs
# the Visual C++ redistributable, which is missing on many computers.
runtime=1.30.0
case "${1:-}" in
    x64) cpu=x86_64 sha=8b7b1609eea5f539e2bf1c9ef1d526c6ff9ed1de031258c36c4d835839c9af30 ;;
    arm64) cpu=aarch64 sha=441ae3011a2efa3ab132146da2369b426d4b95014086fae5cd50555dbc219794 ;;
    *) echo "usage: $0 x64|arm64" >&2; exit 2 ;;
esac
arch=$1

cd "$(dirname "$0")/.."
version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml)
target_dir=${CARGO_TARGET_DIR:-target}
dist=${DIST:-dist}
case "$(uname -s)" in
    MINGW* | MSYS*) triple=$cpu-pc-windows-msvc tar=/c/Windows/System32/tar.exe python=python remap=() ;;
    *)
        triple=$cpu-pc-windows-gnullvm tar=tar python=python3
        # Panic messages contain source paths; leave the name of the home folder out of them.
        remap=(--config "target.'cfg(windows)'.rustflags=['--remap-path-prefix=$HOME=~']")
        ;;
esac
checksum() { if command -v sha256sum > /dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

name=onnxruntime-win-$arch-MT-Release-$runtime
cache=$target_dir/runtime
if [ ! -f "$cache/$name/lib/onnxruntime.dll" ]; then
    mkdir -p "$cache"
    curl --fail --location --silent --show-error --retry 3 --output "$cache/$name.tar.bz2" \
        "https://github.com/csukuangfj/onnxruntime-libs/releases/download/v$runtime/$name.tar.bz2"
    if [ "$(checksum "$cache/$name.tar.bz2")" != "$sha" ]; then
        echo "$name.tar.bz2 isn't the file that was checked for 64Voice" >&2
        exit 1
    fi
    (cd "$cache" && "$tar" -xjf "$name.tar.bz2" "$name/lib/onnxruntime.dll" "$name/LICENSE" "$name/ThirdPartyNotices.txt")
fi

cargo build --release --locked -p voice64 --target "$triple" ${remap[@]+"${remap[@]}"}

package=64Voice-$version-windows-$arch
rm -rf "${dist:?}/$package" "$dist/$package.zip"
mkdir -p "$dist/$package/licenses"
cp "$target_dir/$triple/release/64Voice.exe" "$cache/$name/lib/onnxruntime.dll" "$dist/$package/"
cp README.md "$dist/$package/README.txt"
cp ../LICENSE "$dist/$package/licenses/64Voice.txt"
cp "$cache/$name/LICENSE" "$dist/$package/licenses/ONNX Runtime.txt"
cp "$cache/$name/ThirdPartyNotices.txt" "$dist/$package/licenses/ONNX Runtime third parties.txt"
"$python" scripts/notices.py "$triple" > "$dist/$package/licenses/Rust packages.txt"
"$python" scripts/check-pe.py "$arch" "$dist/$package/64Voice.exe" "$dist/$package/onnxruntime.dll"
"$python" -c 'import shutil, sys; shutil.make_archive(sys.argv[1] + "/" + sys.argv[2], "zip", *sys.argv[1:])' "$dist" "$package"
echo "$dist/$package.zip"
