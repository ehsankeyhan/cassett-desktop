#!/bin/zsh
# ONNX Runtime for the stem engine, from Microsoft's own releases:
#   macOS: Apple Silicon 1.31.1 (from Microsoft's Python wheel: the same library, half the size of the
#   C release) + Intel 1.23.2 (the last Intel build), joined into one universal library.
#   Windows x64: the DirectML build 1.24.4 and DirectML itself, from NuGet.
# The app asks the library for API 23, which every one of these provides.
set -e
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
get() { curl -fsSL --retry 8 --retry-delay 5 --retry-all-errors --connect-timeout 30 -o "$work/$2" "$1"; }

get https://files.pythonhosted.org/packages/d7/55/b511099a435972b86b5d04ef374cdca8de920311cc979180029b80145bf5/onnxruntime-1.31.1-cp314-cp314-macosx_14_0_arm64.whl arm.whl
get https://github.com/microsoft/onnxruntime/releases/download/v1.23.2/onnxruntime-osx-x86_64-1.23.2.tgz intel.tgz
unzip -q -o -j "$work/arm.whl" 'onnxruntime/capi/libonnxruntime.1.31.1.dylib' -d "$work"; tar xzf "$work/intel.tgz" -C "$work"
mkdir -p src-tauri/resources/windows
lipo -create "$work"/libonnxruntime.1.31.1.dylib "$work"/onnxruntime-osx-x86_64-1.23.2/lib/libonnxruntime.1.23.2.dylib \
  -output src-tauri/resources/libonnxruntime.dylib
lipo -info src-tauri/resources/libonnxruntime.dylib
# One architecture each, for the separate Apple Silicon and Intel builds.
lipo src-tauri/resources/libonnxruntime.dylib -thin arm64 -output src-tauri/resources/libonnxruntime-arm64.dylib
lipo src-tauri/resources/libonnxruntime.dylib -thin x86_64 -output src-tauri/resources/libonnxruntime-x86_64.dylib

get https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.directml/1.24.4/microsoft.ml.onnxruntime.directml.1.24.4.nupkg ort-dml.zip
get https://api.nuget.org/v3-flatcontainer/microsoft.ai.directml/1.15.4/microsoft.ai.directml.1.15.4.nupkg dml.zip
unzip -q -o -j "$work/ort-dml.zip" 'runtimes/win-x64/native/onnxruntime.dll' -d src-tauri/resources/windows
unzip -q -o -j "$work/dml.zip" 'bin/x64-win/DirectML.dll' -d src-tauri/resources/windows
ls -la src-tauri/resources src-tauri/resources/windows
