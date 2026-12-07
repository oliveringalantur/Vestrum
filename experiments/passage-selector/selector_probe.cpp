#include "reader_inference.h"
#include <chrono>
#include <iostream>
#include <memory>
#include <sstream>
#include <string>

// Passage-selection probe for the passage-selector experiment.
// One user prompt per invocation: argv[2], or all of stdin when omitted.
// The system instruction is fixed here so the measured prompt cannot drift.
// The reader C ABI (reader_inference.cpp) is linked from the existing
// artifacts/reader-build object; see CMakeLists.txt / build.sh.
int main(int argc, char **argv) {
    if (argc < 2 || argc > 3) {
        std::cerr << "usage: selector_probe <model.gguf> [user-prompt]" << std::endl;
        return 2;
    }
    const char *instructions =
        "You are a strict evidence selector. Given a question and numbered passages, "
        "reply with exactly one token and nothing else: the number of the single passage "
        "that contains the answer to the question, or NONE if no passage contains the answer. "
        "A passage that is only related to the topic, or that mentions the subject without "
        "answering the question, does not contain the answer. Never explain.";
    std::string user;
    if (argc == 3) {
        user = argv[2];
    } else {
        std::ostringstream buffer;
        buffer << std::cin.rdbuf();
        user = buffer.str();
    }
    auto job = std::unique_ptr<reader_job, decltype(&reader_job_destroy)>(reader_job_create(), reader_job_destroy);
    const auto start = std::chrono::steady_clock::now();
    if (reader_job_generate(job.get(), argv[1], instructions, user.c_str()) != 0) {
        std::cerr << reader_job_error(job.get()) << std::endl;
        return 1;
    }
    const double seconds = std::chrono::duration<double>(std::chrono::steady_clock::now() - start).count();
    std::cout << reader_job_result(job.get()) << std::endl;
    std::cerr << "SECONDS " << seconds << std::endl;
    return 0;
}
