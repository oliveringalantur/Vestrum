// JNI bridge between org.vestrum.desk.engine.LlamaCppEngine and llama.cpp.
//
// The native side loads a manifest-verified GGUF (never renamed or
// repackaged), renders each request with the model's own chat template
// (thinking honored per request, like the product's chat_template_kwargs),
// samples deterministically (temperature 0 + request seed), caps output
// tokens inside a context that grows on demand up to 16K (Think longer), and
// can stream each generated piece back to Java as soon as it is produced.
// CPU-only arm64-v8a build; one completion at a time is serialized by the
// Kotlin @Synchronized engine methods.
#include <jni.h>
#include <android/log.h>
#include <algorithm>
#include <chrono>
#include <cstdint>
#include <string>
#include <thread>
#include <vector>

#include "llama.h"
#include "common.h"
#include "chat.h"

#define TAG "vestrum-llamacpp"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, TAG, __VA_ARGS__)
#define LOGE(...) __android_log_print(ANDROID_LOG_ERROR, TAG, __VA_ARGS__)

namespace {

// Largest context this engine creates on demand (Think longer: 16K tokens).
constexpr uint32_t kMaxContext = 16384;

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

// Exact Vestrum reader reply grammar: enforces the strict discriminated union
// required by core/src/splash.rs commit() by construction, so a 1.7B model can
// never attach a non-null answer to "abstain"/"ambiguous" or cite indices on
// "abstain". Keys stay in canonical order ("status", "answer", "citations",
// "reason") so "answer" begins streaming immediately after prefill.
const char* kVestrumReplyBody =
    "reply     ::= answered | abstain | ambiguous\n"
    "answered  ::= \"{\" ws \"\\\"status\\\"\" ws \":\" ws \"\\\"answered\\\"\" ws \",\" ws \"\\\"answer\\\"\" ws \":\" ws string \",\" ws \"\\\"citations\\\"\" ws \":\" ws poslist \",\" ws \"\\\"reason\\\"\" ws \":\" ws string \"}\" ws\n"
    "abstain   ::= \"{\" ws \"\\\"status\\\"\" ws \":\" ws \"\\\"abstain\\\"\" ws \",\" ws \"\\\"answer\\\"\" ws \":\" ws \"null\" ws \",\" ws \"\\\"citations\\\"\" ws \":\" ws \"[]\" ws \",\" ws \"\\\"reason\\\"\" ws \":\" ws string \"}\" ws\n"
    "ambiguous ::= \"{\" ws \"\\\"status\\\"\" ws \":\" ws \"\\\"ambiguous\\\"\" ws \",\" ws \"\\\"answer\\\"\" ws \":\" ws \"null\" ws \",\" ws \"\\\"citations\\\"\" ws \":\" ws pairlist \",\" ws \"\\\"reason\\\"\" ws \":\" ws string \"}\" ws\n"
    "posint    ::= [1-9] [0-9]?\n"
    "poslist   ::= \"[\" ws posint ws (\",\" ws posint ws)* \"]\" ws\n"
    "pairlist  ::= \"[\" ws posint ws \",\" ws posint ws (\",\" ws posint ws)* \"]\" ws\n"
    "string    ::= \"\\\"\" ( [^\"\\\\\\x7F\\x00-\\x1F] | \"\\\\\" ([\"\\\\bfnrt] | \"u\" [0-9a-fA-F]{4}) )* \"\\\"\" ws\n"
    "ws        ::= | \" \" | \"\\n\" [ \\t]{0,8}\n";

const char* kVestrumReplyGrammar =
    "root      ::= reply\n";

const char* kVestrumReplyThinkGrammar =
    "root      ::= think? reply\n"
    "think     ::= \"<think>\" ( [^<] | \"<\" [^/] | \"<\" \"/\" [^t] )* \"</think>\" ws\n";

// Same clean JSON-object grammar, but with an OPTIONAL leading
// `<think>...</think>` reasoning block (allowed when the request enables
// thinking). The block's inner text may contain any character except a '<'
// that starts the closing tag, so `</think>` terminates it correctly. The
// block is also stripped from the returned content before JSON parsing.
const char* kJsonObjectThinkGrammar =
    "root   ::= think? object\n"
    "think  ::= \"<think>\" ( [^<] | \"<\" [^/] | \"<\" \"/\" [^t] )* \"</think>\" ws\n"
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
    int n_threads_batch = 0;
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

// (Re)create the llama_context at `n_ctx` tokens (bounded by kMaxContext).
bool recreateContext(Engine* e, uint32_t nCtx) {
    if (e->ctx) {
        llama_free(e->ctx);
        e->ctx = nullptr;
    }
    llama_context_params cp = llama_context_default_params();
    cp.n_ctx = nCtx;
    cp.n_batch = 512;
    cp.n_ubatch = 512;
    cp.n_seq_max = 1;
    cp.n_threads = e->n_threads;
    cp.n_threads_batch = e->n_threads_batch;
    e->ctx = llama_init_from_model(e->model, cp);
    if (!e->ctx) return false;
    e->n_ctx = (int) llama_n_ctx(e->ctx);
    return true;
}

// Strip an optional leading `<think>...</think>` reasoning block so only the
// strict JSON object remains for parsing.
std::string stripThinkPrefix(const std::string& content) {
    const std::string open = "<think>";
    const std::string close = "</think>";
    std::string s = content;
    // trim leading whitespace
    size_t p = s.find_first_not_of(" \t\r\n");
    if (p == std::string::npos) return s;
    s = s.substr(p);
    if (s.rfind(open, 0) == 0) {
        size_t end = s.find(close);
        if (end != std::string::npos) {
            s = s.substr(end + close.size());
            size_t q = s.find_first_not_of(" \t\r\n");
            s = (q == std::string::npos) ? std::string() : s.substr(q);
        }
    }
    return s;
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
    const int hw = std::max(1, (int) std::thread::hardware_concurrency());
    e->n_threads = std::clamp((int) nThreads, 1, hw);
    // Use up to all available big cores (capped at 8) for prompt prefill:
    // prefill is compute-bound, while decode stays at e->n_threads.
    e->n_threads_batch = std::clamp(hw, e->n_threads, 8);
    // Initial context at the small bound; nativeComplete grows it on demand
    // up to kMaxContext (16K) when a request needs it (Think longer).
    if (!recreateContext(e, (uint32_t) nCtx)) {
        LOGE("context init failed for %s", path.c_str());
        llama_model_free(e->model);
        delete e;
        return 0;
    }
    LOGI("loaded %s (n_ctx=%d, threads=%d, batch_threads=%d, hw=%d)",
         path.c_str(), e->n_ctx, e->n_threads, e->n_threads_batch, hw);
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
        jint maxTokens, jint seed, jboolean jsonObject, jboolean thinking, jobject sink) {
    Engine* e = engineOf(handle);
    if (!e || !e->ctx || !e->model) return env->NewStringUTF(errorJson("engine not loaded").c_str());
    const std::string system = jstr(env, jsystem);
    const std::string user = jstr(env, juser);
    const bool wantThinking = thinking == JNI_TRUE;

    // Render the prompt with the model's own chat template (jinja). Thinking
    // follows the request's chat_template_kwargs, exactly like the product's
    // prepared requests.
    std::string prompt;
    {
        auto tmpls = common_chat_templates_init(e->model, "");
        common_chat_templates_inputs inputs;
        if (!system.empty()) inputs.messages.push_back(common_chat_msg{"system", system});
        inputs.messages.push_back(common_chat_msg{"user", user});
        inputs.add_generation_prompt = true;
        inputs.enable_thinking = wantThinking;
        inputs.chat_template_kwargs["enable_thinking"] = wantThinking ? "true" : "false";
        const common_chat_params applied = common_chat_templates_apply(tmpls.get(), inputs);
        prompt = applied.prompt.str();
    }

    // response_format json_object applies the clean GBNF JSON grammar. The
    // template-applied params may carry a PEG parser instead of a grammar
    // string (grammar "off"); we always force our own GBNF here so the reply
    // is strict JSON by construction — with an optional <think>...</think>
    // prefix allowed when thinking is on (stripped before parsing below).
    std::string grammar;
    if (jsonObject == JNI_TRUE) {
        const bool isReaderReply = system.find("Vestrum's on-device evidence reader") != std::string::npos;
        if (isReaderReply) {
            grammar = std::string(wantThinking ? kVestrumReplyThinkGrammar : kVestrumReplyGrammar) + kVestrumReplyBody;
        } else {
            grammar = wantThinking ? kJsonObjectThinkGrammar : kJsonObjectGrammar;
        }
    }

    const llama_vocab* vocab = llama_model_get_vocab(e->model);
    const std::vector<llama_token> promptTokens = common_tokenize(vocab, prompt, true, true);
    if (promptTokens.empty()) return env->NewStringUTF(errorJson("empty prompt").c_str());
    // Grow the context on demand: Think longer runs a 16K context; any
    // request whose prompt + output budget exceeds the current context gets
    // a fresh, larger one (bounded by kMaxContext).
    {
        const int needed = (int) promptTokens.size() + (int) maxTokens;
        uint32_t want = (uint32_t) needed;
        if (wantThinking && want < kMaxContext) want = kMaxContext; // Think longer: full 16K
        if (want > kMaxContext) want = kMaxContext;
        if (needed > (int) want)
            return env->NewStringUTF(errorJson("prompt exceeds the bounded context").c_str());
        if (want > (uint32_t) e->n_ctx) {
            if (!recreateContext(e, want))
                return env->NewStringUTF(errorJson("context reconfigure failed").c_str());
            LOGI("context grown to n_ctx=%d for this request", e->n_ctx);
        }
    }

    const auto tStart = std::chrono::steady_clock::now();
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
    const auto tPrefillEnd = std::chrono::steady_clock::now();

    // Deterministic greedy sampler with mild repetition penalty; the JSON
    // grammar (when requested) constrains the logits before penalties/argmax.
    // The mild 1.12 repeat penalty over the last 64 tokens prevents 1.7B
    // multi-turn loops without disturbing JSON keys or exact identifiers.
    (void) seed;
    llama_sampler* smpl = llama_sampler_chain_init(llama_sampler_chain_default_params());
    if (!grammar.empty()) {
        llama_sampler_chain_add(smpl, llama_sampler_init_grammar(vocab, grammar.c_str(), "root"));
    }
    llama_sampler_chain_add(
        smpl,
        llama_sampler_init_penalties(llama_vocab_n_tokens(vocab), 64, 1.12f, 0.0f, 0.0f));
    llama_sampler_chain_add(smpl, llama_sampler_init_greedy());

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
    llama_batch stepBatch = llama_batch_init(1, 0, 1);
    stepBatch.n_seq_id[0] = 1;
    stepBatch.seq_id[0][0] = 0;
    stepBatch.logits[0] = 1;
    stepBatch.n_tokens = 1;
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
        stepBatch.token[0] = tok;
        stepBatch.pos[0] = (llama_pos) (promptTokens.size() + generated - 1);
        const int32_t rc = llama_decode(e->ctx, stepBatch);
        if (rc != 0) {
            decodeFailed = true;
            break;
        }
    }
    llama_batch_free(stepBatch);
    llama_sampler_free(smpl);
    const auto tEnd = std::chrono::steady_clock::now();
    const long long prefillMs = std::chrono::duration_cast<std::chrono::milliseconds>(tPrefillEnd - tStart).count();
    const long long decodeMs = std::chrono::duration_cast<std::chrono::milliseconds>(tEnd - tPrefillEnd).count();
    if (cancelled) return env->NewStringUTF(errorJson("cancelled by caller").c_str());
    if (decodeFailed) return env->NewStringUTF(errorJson("decode failed").c_str());
    if (generated >= maxTokens) finish = "length";
    // Strip an optional leading reasoning block so the caller (and Rust)
    // parses only the strict JSON object.
    if (wantThinking) content = stripThinkPrefix(content);

    const double prefillTps = prefillMs > 0 ? (1000.0 * promptTokens.size() / prefillMs) : 0.0;
    const double decodeTps = decodeMs > 0 ? (1000.0 * generated / decodeMs) : 0.0;
    LOGI("complete: prompt=%zu (prefill=%lldms %.1ft/s) completion=%d (decode=%lldms %.1ft/s) threads=%d/%d finish=%s grammar=%s thinking=%s",
         promptTokens.size(), prefillMs, prefillTps, generated, decodeMs, decodeTps,
         e->n_threads, e->n_threads_batch, finish.c_str(),
         grammar.empty() ? "off" : (wantThinking ? "think+json" : "json"),
         wantThinking ? "on" : "off");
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
