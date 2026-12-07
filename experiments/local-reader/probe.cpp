#include "reader_inference.h"
#include <iostream>
#include <memory>
#include <string>

// This experimental process receives only a question. It has no mailbox tools.
int main(int argc, char **argv) {
    if (argc != 2) return 2;
    const char *instructions = "Classify the user's question about one travel booking. Output exactly one label: Departure, Platform, Baggage, or Unknown. If the question asks about something else, output Unknown.";
    std::string question;
    while (std::getline(std::cin, question)) {
        auto job = std::unique_ptr<reader_job, decltype(&reader_job_destroy)>(reader_job_create(), reader_job_destroy);
        if (reader_job_generate(job.get(), argv[1], instructions, question.c_str()) != 0) {
            std::cerr << reader_job_error(job.get()) << std::endl;
            return 1;
        }
        std::cout << reader_job_result(job.get()) << std::endl;
    }
}
