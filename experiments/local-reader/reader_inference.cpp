#include "reader_inference.h"
#include "llama.h"
#include <algorithm>
#include <atomic>
#include <memory>
#include <mutex>
#include <stdexcept>
#include <string>
#include <thread>
#include <vector>

struct reader_job {
    std::atomic_bool cancelled{false};
    std::string result;
    std::string error;
};
static bool should_abort(void *data) { return static_cast<reader_job *>(data)->cancelled.load(); }
static void check(reader_job *job) { if(job->cancelled.load()) throw std::runtime_error("Cancelled."); }
extern "C" reader_job *reader_job_create() { return new reader_job(); }
extern "C" void reader_job_cancel(reader_job *job) { if(job) job->cancelled.store(true); }
extern "C" const char *reader_job_result(reader_job *job) { return job->result.c_str(); }
extern "C" const char *reader_job_error(reader_job *job) { return job->error.c_str(); }
extern "C" void reader_job_destroy(reader_job *job) { delete job; }

extern "C" int reader_job_generate(reader_job *job, const char *path, const char *system, const char *user) {
    try {
        static std::mutex inference_mutex;
        std::unique_lock<std::mutex> exclusive(inference_mutex,std::try_to_lock);
        if(!exclusive.owns_lock()) throw std::runtime_error("The previous local request is still finishing. Try again shortly.");
        check(job);
        static std::once_flag initialized;
        std::call_once(initialized, [] {
            llama_log_set([](enum ggml_log_level,const char *,void *) {},nullptr);
            llama_backend_init();
        });
        auto mp=llama_model_default_params();
        mp.load_mode=LLAMA_LOAD_MODE_MMAP;
        mp.n_gpu_layers=0; // Conservative CPU candidate. Hardware acceleration is a separate measured decision.
        mp.progress_callback=[](float,void *data) {return !should_abort(data);};
        mp.progress_callback_user_data=job;
        std::unique_ptr<llama_model,decltype(&llama_model_free)> model(llama_model_load_from_file(path,mp),llama_model_free);
        if(!model) throw std::runtime_error("Could not load this GGUF model. Its architecture may be unsupported.");
        check(job);
        const char *chat_template=llama_model_chat_template(model.get(),nullptr);
        if(!chat_template) throw std::runtime_error("This model has no chat template. Install an instruction-tuned GGUF model.");
        char architecture[64] = {};
        llama_model_meta_val_str(model.get(), "general.architecture", architecture, sizeof(architecture));
        const bool lfm3 = std::string(architecture) == "lfm3";
        // Official LFM3 template, single-turn text-only subset with enable_thinking=false.
        // Tokenization adds the model's BOS. ChatML supplies roles and turn separators.
        if(lfm3) chat_template = "chatml";
        llama_chat_message messages[]={{"system",system},{"user",user}};
        std::vector<char> formatted(32768);
        auto length=llama_chat_apply_template(chat_template,messages,2,true,formatted.data(),formatted.size());
        if(length<0) throw std::runtime_error("This model's chat template is unsupported by the current local adapter.");
        if(static_cast<size_t>(length)>=formatted.size()) {
            formatted.resize(length+1);
            length=llama_chat_apply_template(chat_template,messages,2,true,formatted.data(),formatted.size());
        }
        if(length<=0) throw std::runtime_error("Could not format the model input.");
        std::string prompt(formatted.data(), length);
        if(lfm3) prompt += "<think></think>";
        const auto *vocab=llama_model_get_vocab(model.get());
        std::vector<llama_token> tokens(8192);
        auto count=llama_tokenize(vocab,prompt.data(),prompt.size(),tokens.data(),tokens.size(),true,true);
        constexpr int output_budget=256;
        auto context_limit=std::min(4096,llama_model_n_ctx_train(model.get()));
        if(count<=0 || count+output_budget>context_limit)
            throw std::runtime_error("This passage exceeds the installed model's context limit. Select a shorter passage; the selection was not truncated.");
        tokens.resize(count);
        auto cp=llama_context_default_params();
        cp.n_ctx=context_limit;cp.n_batch=256;cp.n_ubatch=128;
        cp.n_threads=cp.n_threads_batch=std::max(1u,std::min(4u,std::thread::hardware_concurrency()));
        cp.abort_callback=should_abort;cp.abort_callback_data=job;
        std::unique_ptr<llama_context,decltype(&llama_free)> context(llama_init_from_model(model.get(),cp),llama_free);
        if(!context) throw std::runtime_error("Not enough memory for this model's context.");
        for(int offset=0;offset<count;offset+=256) {
            check(job);
            auto batch=llama_batch_get_one(tokens.data()+offset,std::min(256,count-offset));
            if(llama_decode(context.get(),batch)!=0) throw std::runtime_error("Local prompt processing failed or was cancelled.");
        }
        std::unique_ptr<llama_sampler,decltype(&llama_sampler_free)> sampler(llama_sampler_chain_init(llama_sampler_chain_default_params()),llama_sampler_free);
        llama_sampler_chain_add(sampler.get(), llama_sampler_init_penalties(llama_vocab_n_tokens(vocab), 64, 1.1f, 0.0f, 0.0f));
        llama_sampler_chain_add(sampler.get(), llama_sampler_init_top_k(50));
        llama_sampler_chain_add(sampler.get(), llama_sampler_init_temp(0.1f));
        llama_sampler_chain_add(sampler.get(), llama_sampler_init_dist(42));
        std::string output;
        bool completed=false;
        for(int i=0;i<output_budget;i++) {
            check(job);
            auto token=llama_sampler_sample(sampler.get(),context.get(),-1);
            if(llama_vocab_is_eog(vocab,token)) {completed=true;break;}
            std::vector<char> piece(512);
            auto size=llama_token_to_piece(vocab,token,piece.data(),piece.size(),0,false);
            if(size<0) {piece.resize(-size);size=llama_token_to_piece(vocab,token,piece.data(),piece.size(),0,false);}
            if(size>0) output.append(piece.data(),size);
            auto batch=llama_batch_get_one(&token,1);
            if(llama_decode(context.get(),batch)!=0) throw std::runtime_error("Local generation failed or was cancelled.");
        }
        check(job);
        // Never persist a partial answer or a reasoning-only response as a successful card.
        if(!completed) throw std::runtime_error("The local model did not finish within the answer budget. Nothing was saved.");
        auto end=output.find("</think>");
        if(end!=std::string::npos) output=output.substr(end+8);
        if(output.find("<think>")!=std::string::npos || output.find_first_not_of(" \t\r\n")==std::string::npos)
            throw std::runtime_error("The local model returned no usable answer.");
        job->result=output;
        return 0;
    } catch(const std::exception &error) {job->error=error.what();return 1;}
}
