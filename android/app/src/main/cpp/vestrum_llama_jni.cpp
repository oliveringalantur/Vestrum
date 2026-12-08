// JNI bridge between org.vestrum.desk.engine.LlamaCppEngine and llama.cpp.
//
// The native side loads a manifest-verified GGUF (never renamed or
// repackaged), renders each request with the model's own chat template
// (thinking disabled, like the product's chat_template_kwargs), samples
// deterministically (temperature 0 + request seed), caps output tokens inside
// a bounded context, and can stream each generated piece back to Java as soon
// as it is produced. CPU-only arm64-v8a build; one completion at a time is
// serialized by the Kotlin @Synchronized engine methods.
#include <jni.h>
#include <android/log.h>
#include <cstdint>
#include <string>
#include <vector>

#include "llama.h"
#include "common.h"
#include "chat.h"

#define TAG "vestrum-llamacpp"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, TAG, __VA_ARGS__)
#define LOGE(...) __android_log_print(ANDROID_LOG_ERROR, TAG, __VA_ARGS__)

namespace {

// GBNF grammar for "any JSON object" (same rules as llama.cpp's
// grammars/json.gbnf, MIT, ggml-org/llama.cpp). Used for response_format
// json_object mode: the keys/values cannot contain control characters, so the
// reply is strict JSON by construction.
const char* kJsonObjectGrammar =
    "root   ::= object\n"
    "value  ::= object | array | string | number | (\"true\" | \"false\" | \"null\") ws\n"
    "object ::= \"{\" ws ( string \":\" ws value (\",\" ws string \":\" ws value)* )? \"}\" ws\n"
    "array  ::= \"[\" ws ( value (\",\" ws value)* )? \"]\" ws\n"
    "string ::= \"\\\"\" ( [^\"\\\\\\x7F\\x00-\\x1F] | \"\\\\\" ([\"\\\\bfnrt] | \"u\" [0-9a-fA-F]{4}) )* \"\\\"\" ws\n"
    "number ::= (\"-\"? ([0-9] | [1-9] [0-9]{0,15})) (\".\" [0-9]+)? ([eE] [-+]? [0-9] [1-9] [0-9]{0,15})? ws\n"
    "ws     ::= | \" \" | \"\\n\" [ \\t]{0,20}\n";

struct Engine {
    llama_model* model = nullptr;
    llama_context* ctx = nullptr;
    int n_ctx = 0;
    int n_threads = 0;
};

Engine* engineOf(jlong handle) {
    return reinterpret_cast<Engine*>(static_cast<uintptr_t>(handle));
}

std::string jstr(JNIEnv* env, jstring s) {
    if (!s) return {};
    const char* c = env->GetStringUTFChars(s, nullptr);
    std::string out(c ? c : "");
    if (c) env->ReleaseStringUTFChars(s, c);
    return out;
}

std::string jsonEscape(const std::string& s) {
    std::string out;
    out.reserve(s.size() + 8);
    for (unsigned char c : s) {
        switch (c) {
            case '"': out += "\\\""; break;
            case '\\': out += "\\\\"; break;
            case '\n': out += "\\n"; break;
            case '\r': out += "\\r"; break;
            case '\t': out += "\\t"; break;
            default:
                if (c < 0x20) {
                    char buf[8];
                    snprintf(buf, sizeof(buf), "\\u%04x", c);
                    out += buf;
                } else {
                    out += (char) c;
                }
        }
    }
    return out;
}

std::string resultJson(const std::string& content, const std::string& finish,
                       int promptTokens, int completionTokens) {
    return std::string("{\"content\":\"") + jsonEscape(content) +
           "\",\"finish_reason\":\"" + finish +
           "\",\"prompt_tokens\":" + std::to_string(promptTokens) +
           ",\"completion_tokens\":" + std::to_string(completionTokens) + "}";
}

std::string errorJson(const std::string& msg) {
    return std::string("{\"error\":\"") + jsonEscape(msg) + "\"}";
}

} // namespace

extern "C" {

JNIEXPORT jlong JNICALL
Java_org_vestrum_desk_engine_LlamaCppEngine_nativeLoad(JNIEnv* env, jclass, jstring jpath, jint nCtx, jint nThreads) {
    static bool backendReady = false;
    if (!backendReady) {
        llama_backend_init();
        backendReady = true;
    }
    const std::string path = jstr(env, jpath);
    auto* e = new Engine();
    llama_model_params mp = llama_model_default_params();
    mp.n_gpu_layers = 0; // CPU-only native build; no GPU backend is compiled in
    // Default load mode (LLAMA_LOAD_MODE_AUTO -> mmap when the file system
    // supports it) is kept on purpose: the verified GGUF is ~1 GiB, and
    // LLAMA_LOAD_MODE_NONE would require a full in-RAM copy of it on the
    // handset. mmap maps the file read-only and pages weight blocks in on
    // demand, so the shipped build loads with the default params. See
    // docs/results/qat-reader-staged.md for the qualification record.
    e->model = llama_model_load_from_file(path.c_str(), mp);
    if (!e->model) {
        LOGE("model load failed: %s", path.c_str());
        delete e;
        return 0;
    }
    llama_context_params cp = llama_context_default_params();
    cp.n_ctx = (uint32_t) nCtx;
    cp.n_batch = 512;
    cp.n_ubatch = 512;
    cp.n_seq_max = 1;
    cp.n_threads = nThreads;
    cp.n_threads_batch = nThreads;
    e->ctx = llama_init_from_model(e->model, cp);
    if (!e->ctx) {
        LOGE("context init failed for %s", path.c_str());
        llama_model_free(e->model);
        delete e;
        return 0;
    }
    e->n_ctx = (int) llama_n_ctx(e->ctx);
    e->n_threads = nThreads;
    LOGI("loaded %s (n_ctx=%d, threads=%d)", path.c_str(), e->n_ctx, nThreads);
    return (jlong) (intptr_t) e;
}

JNIEXPORT jstring JNICALL
Java_org_vestrum_desk_engine_LlamaCppEngine_nativeBackend(JNIEnv* env, jclass, jlong handle) {
    Engine* e = engineOf(handle);
    if (!e || !e->model) return env->NewStringUTF("none");
    char desc[256] = {0};
    llama_model_desc(e->model, desc, sizeof(desc));
    // Report the SIMD features this build was compiled with (the
    // __ARM_FEATURE_* macros come from -march=armv8.2-a+dotprod+fp16+i8mm),
    // so device-side evidence shows which kernels are actually in the .so.
    std::string simd = "armv8.2-a";
#if defined(__ARM_FEATURE_DOTPROD)
    simd += "+dotprod";
#endif
#if defined(__ARM_FEATURE_FP16_VECTOR_ARITHMETIC)
    simd += "+fp16";
#endif
#if defined(__ARM_FEATURE_MATMUL_INT8)
    simd += "+i8mm";
#endif
#if defined(__ARM_FEATURE_SVE)
    simd += "+sve";
#endif
    const std::string s = std::string("llamacpp-cpu-") + simd +
                          "-threads=" + std::to_string(e->n_threads) +
                          " n_ctx=" + std::to_string(e->n_ctx) + " model=" + desc;
    return env->NewStringUTF(s.c_str());
}

JNIEXPORT jstring JNICALL
Java_org_vestrum_desk_engine_LlamaCppEngine_nativeComplete(
        JNIEnv* env, jclass, jlong handle, jstring jsystem, jstring juser,
        jint maxTokens, jint seed, jboolean jsonObject, jobject sink) {
    Engine* e = engineOf(handle);
    if (!e || !e->ctx || !e->model) return env->NewStringUTF(errorJson("engine not loaded").c_str());
    const std::string system = jstr(env, jsystem);
    const std::string user = jstr(env, juser);

    // Render the prompt with the model's own chat template (jinja). Thinking
    // is disabled, matching the product's chat_template_kwargs; json_object
    // mode is enforced with the schema-derived GBNF grammar.
    std::string prompt;
    std::string grammar;
    {
        auto tmpls = common_chat_templates_init(e->model, "");
        common_chat_templates_inputs inputs;
        if (!system.empty()) inputs.messages.push_back(common_chat_msg{"system", system});
        inputs.messages.push_back(common_chat_msg{"user", user});
        inputs.add_generation_prompt = true;
        inputs.enable_thinking = false;
        inputs.chat_template_kwargs["enable_thinking"] = "false";
        if (jsonObject) inputs.grammar = kJsonObjectGrammar;
        const common_chat_params applied = common_chat_templates_apply(tmpls.get(), inputs);
        grammar = applied.grammar;
        prompt = applied.prompt.str();
    }

    const llama_vocab* vocab = llama_model_get_vocab(e->model);
    const std::vector<llama_token> promptTokens = common_tokenize(vocab, prompt, true, true);
    if (promptTokens.empty()) return env->NewStringUTF(errorJson("empty prompt").c_str());
    if ((int) promptTokens.size() + maxTokens > e->n_ctx) {
        return env->NewStringUTF(errorJson("prompt exceeds the bounded context").c_str());
    }

    // Fresh KV state per request: completions stay independent.
    llama_memory_clear(llama_get_memory(e->ctx), true);

    // Prompt processing in ubatch-sized chunks.
    const int32_t ubatch = (int32_t) llama_n_ubatch(e->ctx);
    for (size_t i = 0; i < promptTokens.size(); i += (size_t) ubatch) {
        const int32_t n = (int32_t) std::min((size_t) ubatch, promptTokens.size() - i);
        llama_batch b = llama_batch_init(n, 0, 1);
        for (int32_t j = 0; j < n; j++) {
            b.token[j] = promptTokens[i + j];
            b.pos[j] = (llama_pos) (i + j);
            b.n_seq_id[j] = 1;
            b.seq_id[j][0] = 0;
            b.logits[j] = (j == n - 1) ? 1 : 0;
        }
        b.n_tokens = n;
        const int32_t rc = llama_decode(e->ctx, b);
        llama_batch_free(b);
        if (rc != 0) {
            return env->NewStringUTF(errorJson("prompt decode failed").c_str());
        }
    }

    // Deterministic sampler: temperature 0 (argmax) + fixed seed; the JSON
    // grammar (when requested) constrains the logits before sampling.
    llama_sampler* smpl = llama_sampler_chain_init(llama_sampler_chain_default_params());
    if (!grammar.empty()) {
        llama_sampler_chain_add(smpl, llama_sampler_init_grammar(vocab, grammar.c_str(), "root"));
    }
    llama_sampler_chain_add(smpl, llama_sampler_init_temp(0.0f));
    llama_sampler_chain_add(smpl, llama_sampler_init_dist((uint32_t) seed));

    jmethodID onToken = nullptr;
    if (sink) {
        jclass sinkClass = env->GetObjectClass(sink);
        onToken = env->GetMethodID(sinkClass, "onToken", "(Ljava/lang/String;)V");
    }

    const llama_token eos = llama_vocab_eos(vocab);
    const llama_token eot = llama_vocab_eot(vocab);
    std::string content;
    int generated = 0;
    std::string finish = "length";
    bool decodeFailed = false;
    bool cancelled = false;
    while (generated < maxTokens) {
        const llama_token tok = llama_sampler_sample(smpl, e->ctx, -1);
        if (tok == eos || tok == eot) {
            finish = "stop";
            break;
        }
        const std::string piece = common_token_to_piece(vocab, tok, false);
        content += piece;
        generated++;
        if (sink && onToken) {
            jstring jp = env->NewStringUTF(piece.c_str());
            env->CallVoidMethod(sink, onToken, jp);
            env->DeleteLocalRef(jp);
            if (env->ExceptionCheck()) {
                // The Java sink threw (e.g. the client disconnected mid
                // stream): stop generating immediately and report the
                // cancellation instead of a partial "length" reply.
                env->ExceptionClear();
                cancelled = true;
                break;
            }
        }
        llama_batch b = llama_batch_init(1, 0, 1);
        b.token[0] = tok;
        b.pos[0] = (llama_pos) (promptTokens.size() + generated - 1);
        b.n_seq_id[0] = 1;
        b.seq_id[0][0] = 0;
        b.logits[0] = 1;
        b.n_tokens = 1;
        const int32_t rc = llama_decode(e->ctx, b);
        llama_batch_free(b);
        if (rc != 0) {
            decodeFailed = true;
            break;
        }
    }
    llama_sampler_free(smpl);
    if (cancelled) return env->NewStringUTF(errorJson("cancelled by caller").c_str());
    if (decodeFailed) return env->NewStringUTF(errorJson("decode failed").c_str());
    if (generated >= maxTokens) finish = "length";

    LOGI("complete: prompt=%zu completion=%d finish=%s grammar=%s",
         promptTokens.size(), generated, finish.c_str(), grammar.empty() ? "off" : "json");
    return env->NewStringUTF(resultJson(content, finish, (int) promptTokens.size(), generated).c_str());
}

JNIEXPORT void JNICALL
Java_org_vestrum_desk_engine_LlamaCppEngine_nativeClose(JNIEnv*, jclass, jlong handle) {
    Engine* e = engineOf(handle);
    if (!e) return;
    if (e->ctx) llama_free(e->ctx);
    if (e->model) llama_model_free(e->model);
    delete e;
}

} // extern "C"
