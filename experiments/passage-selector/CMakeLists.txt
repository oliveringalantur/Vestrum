# Small optional executable for the passage-selector experiment.
# It links the EXISTING local-reader build in artifacts/reader-build (ignored):
# the already-compiled reader_inference.cpp.o plus the prebuilt llama.cpp static
# libraries. Nothing is rebuilt from llama.cpp sources and no network is used.
cmake_minimum_required(VERSION 3.20)
project(vestrum_passage_selector LANGUAGES CXX)
set(CMAKE_CXX_STANDARD 17)
set(CMAKE_CXX_STANDARD_REQUIRED ON)

set(READER_BUILD "${CMAKE_CURRENT_SOURCE_DIR}/../../artifacts/reader-build"
    CACHE PATH "Existing local-reader build tree (ignored artifacts/reader-build)")
set(READER_OBJECT "${READER_BUILD}/CMakeFiles/intent_probe.dir/reader_inference.cpp.o")

if(NOT EXISTS "${READER_OBJECT}")
    message(FATAL_ERROR
        "Expected the existing reader object at ${READER_OBJECT}. "
        "Build experiments/local-reader first (see docs/HANDOFF.md), or use build.sh.")
endif()

find_library(ACCELERATE_FRAMEWORK Accelerate REQUIRED)

add_executable(selector_probe selector_probe.cpp "${READER_OBJECT}")
target_include_directories(selector_probe PRIVATE "${CMAKE_CURRENT_SOURCE_DIR}/../local-reader")
if(NOT CMAKE_BUILD_TYPE)
    set(CMAKE_BUILD_TYPE Release)
endif()
target_link_libraries(selector_probe PRIVATE
    "${READER_BUILD}/llama/src/libllama.a"
    "${READER_BUILD}/llama/ggml/src/libggml.a"
    "${READER_BUILD}/llama/ggml/src/libggml-cpu.a"
    "${READER_BUILD}/llama/ggml/src/ggml-blas/libggml-blas.a"
    "${READER_BUILD}/llama/ggml/src/libggml-base.a"
    m
    "${ACCELERATE_FRAMEWORK}")
