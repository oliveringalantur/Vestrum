#!/bin/sh
# Direct-compile fallback for selector_probe, using the existing ignored
# artifacts/reader-build object and static libraries (no llama.cpp rebuild).
# Usage: sh build.sh   (output: ../../artifacts/passage-selector-build/selector_probe)
set -eu
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
root=$(CDPATH= cd -- "$here/../.." && pwd)
build="$root/artifacts/passage-selector-build"
reader_obj="$root/artifacts/reader-build/CMakeFiles/intent_probe.dir/reader_inference.cpp.o"
llama="$root/artifacts/reader-build/llama"
mkdir -p "$build"
# shellcheck disable=SC2086
c++ -O3 -DNDEBUG -std=gnu++17 -arch arm64 \
    -I"$here/../local-reader" \
    "$here/selector_probe.cpp" "$reader_obj" \
    "$llama/src/libllama.a" \
    "$llama/ggml/src/libggml.a" \
    "$llama/ggml/src/libggml-cpu.a" \
    "$llama/ggml/src/ggml-blas/libggml-blas.a" \
    "$llama/ggml/src/libggml-base.a" \
    -lm -framework Accelerate \
    -o "$build/selector_probe"
echo "built $build/selector_probe"
