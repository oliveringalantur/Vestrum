# Native llama.cpp bridge for manifest-verified GGUF checkpoints.
#
# LLAMA_CPP_DIR must point at a llama.cpp source tree (v0.8.0); Gradle passes
# -DLLAMA_CPP_DIR=... (default: the read-only tooling checkout under
# ~/Projects/vestrum-app/.tooling/llama.cpp, override with -PllamaCppDir= or
# the LLAMA_CPP_DIR env var). The tree is only read, never written: CMake
# places every generated file in this build directory.
cmake_minimum_required(VERSION 3.22)
project(vestrumllama C CXX)

set(LLAMA_CPP_DIR "" CACHE PATH "Path to the llama.cpp source tree")
if(NOT LLAMA_CPP_DIR)
  message(FATAL_ERROR "LLAMA_CPP_DIR must point at a llama.cpp source tree (pass -DLLAMA_CPP_DIR=...)")
endif()
if(NOT EXISTS "${LLAMA_CPP_DIR}/CMakeLists.txt")
  message(FATAL_ERROR "LLAMA_CPP_DIR=${LLAMA_CPP_DIR} is not a llama.cpp source tree")
endif()

# assembleDebug makes AGP pass -DCMAKE_BUILD_TYPE=Debug, which compiles all
# of ggml/llama (the quantized matmul kernels) at -O0 — measured ~50-100x
# slower than optimized code on the handset. Force Release in the cache so
# the engine is always built -O3, regardless of argument order on the CMake
# command line.
if(NOT CMAKE_BUILD_TYPE OR CMAKE_BUILD_TYPE STREQUAL "Debug")
  set(CMAKE_BUILD_TYPE Release CACHE STRING "Forced Release for the native engine" FORCE)
endif()

# Self-contained static CPU-only build for arm64-v8a: no dynamic backend
# loading, no tools/examples/tests, no curl/openssl. GGML_NATIVE stays OFF so
# the flags are deterministic cross-compile flags, not host probes.
set(BUILD_SHARED_LIBS OFF CACHE BOOL "" FORCE)
set(GGML_NATIVE OFF CACHE BOOL "" FORCE)
set(GGML_BACKEND_DL OFF CACHE BOOL "" FORCE)
# Target the qualification handset's CPU class (Snapdragon 8 Gen 3 / SM8550:
# Cortex-X4 + A720/A520, all with dotprod, fp16 vector arithmetic and i8mm).
# ggml keys its ARM kernels off the __ARM_FEATURE_* macros that
# -march=armv8.2-a+dotprod+fp16+i8mm defines (accepted by the NDK clang).
# GGML_CPU_ALL_VARIANTS would be runtime-dispatched but requires
# GGML_BACKEND_DL, which this static build deliberately keeps OFF.
# GGML_CPU_KLEIDIAI is available in this llama.cpp but FetchContent-downloads
# KleidiAI at configure time — not a clean offline-reproducible build, so it
# stays OFF. GGML_LLAMAFILE stays at its upstream default ON (its sgemm
# kernels are runtime-gated on the same feature macros).
set(GGML_CPU_ARM_ARCH "armv8.2-a+dotprod+fp16+i8mm" CACHE STRING "ggml: CPU architecture for ARM")
message(STATUS "vestrumllama: CMAKE_BUILD_TYPE=${CMAKE_BUILD_TYPE} GGML_CPU_ARM_ARCH=${GGML_CPU_ARM_ARCH} GGML_NATIVE=${GGML_NATIVE}")
set(LLAMA_BUILD_COMMON ON CACHE BOOL "" FORCE)
set(LLAMA_BUILD_TESTS OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_TOOLS OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_EXAMPLES OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_SERVER OFF CACHE BOOL "" FORCE)
set(LLAMA_BUILD_APP OFF CACHE BOOL "" FORCE)
set(LLAMA_CURL OFF CACHE BOOL "" FORCE)
set(LLAMA_OPENSSL OFF CACHE BOOL "" FORCE)
set(LLAMA_ALL_WARNINGS OFF CACHE BOOL "" FORCE)
set(LLAMA_FATAL_WARNINGS OFF CACHE BOOL "" FORCE)

add_subdirectory("${LLAMA_CPP_DIR}" "${CMAKE_CURRENT_BINARY_DIR}/llama.cpp")

add_library(vestrumllama SHARED vestrum_llama_jni.cpp)
target_link_libraries(vestrumllama PRIVATE llama llama-common ggml log)
# Release already implies -O3; the explicit flag keeps the JNI TU optimized
# even if the build type is changed again.
target_compile_options(vestrumllama PRIVATE -O3 -march=${GGML_CPU_ARM_ARCH} -fvisibility=hidden)
set_target_properties(vestrumllama PROPERTIES
  CXX_STANDARD 17
  CXX_STANDARD_REQUIRED ON
  C_STANDARD 11)
