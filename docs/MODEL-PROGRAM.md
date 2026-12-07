# Project goal · Qualify the Vestrum on-device language model

Build and maintain a reproducible requirements and evaluation suite that can select a local open-weight model, identify its failures and measure the value of post-training. Initial reference hardware is the M1 Max with 64 GB and local Qwen via Splash. Qualification on each eventual target device, quantization and runtime is a separate milestone.

Measure retrieval recall before generation; answer correctness and coverage; unsupported assertions; citation entailment and exact resolution; conflict, temporal change and abstention; multilingual and paraphrased questions; handling of untrusted instructions in synthetic documents; protected and excluded evidence; malformed output and off-device traffic. Include unseen personal affairs, scarce context and realistic operational lookalikes. Measure time to first useful answer, completion latency, memory and cold/warm runs on identified hardware. Report counts and denominators by task, not just averages. Keep privacy and provenance invariants executable outside the model.

Compare deterministic retrieval, the unmodified model with fixed evidence, the full pipeline, and any post-trained checkpoint on the same splits. Preserve prompts, decoding configuration, model/quantization identity, corpus and scorer versions. Separate development/training families from sealed evaluation by affair and source family. Record run-to-run variation and errors independently. Never train on private user mail by default. Published failures become regressions and require new blinded cases for claims about generalization.

Promotion requires fewer consequential errors at useful coverage on independent cases, continued privacy and evidence integrity, and acceptable resource use on target hardware. Start with a synthetic benchmark and a model-swap protocol. Authorize a training experiment only after error attribution shows a repeatable model limitation and cheaper retrieval, prompting and validation improvements have been measured.

## Candidate selection and ranking

The future model should prioritize exact source spans given a natural question, retrieve a relevant passage with a single informative term among distractors, preserve identifiers without matching numeric fragments, and surface competing eligible originals. Rewrites may provide search terms only. The system must retain evidence needed for revision, conflict and abstention within a measured context budget. Rust enforces eligibility and validates locators independently of model scores.

Score retrieval before generation: required-span recall at the actual prompt cutoff, recall of *both* sides of disputes, excluded-source leakage, exact-ID false hits, and ranking under repeated boilerplate. Then measure stale or unsupported assertions, correct abstention, answer coverage and on-device latency. Include cross-language and zero-word-overlap cases to expose limits of lexical retrieval. A post-trained reranker must beat the deterministic ranker on independently held-out affairs while preserving exact anchors and safety gates.

### Three public sanity probes · 7 December 2026

Run `npm run core && node experiments/ask-sanity/run.mjs` with local Splash running. Six synthetic notices include similar parcel IDs, fees for different services on the same account, and a loaner-bike deadline. Each probe checks the gold passage's rank in the actual Ask prompt and whether the accepted answer cites its original. A separate local Qwen call selects one passage from all six to diagnose relevance recognition with the candidate pool supplied. The command exits nonzero on any missed criterion. These are development probes, unsuitable as held-out post-training evidence.

| Probe | Ask on M1 Max with the pinned Qwen | Qwen selecting from six supplied passages |
|---|---|---|
| Exact parcel ID and pickup counter | Rank 1, answered Amber with the correct citation | Selected no passage |
| Borrowed bike → loaner bicycles, bring back → returned | No candidate, no generation | Selected an unrelated badge fee |
| Exact account ID plus lost entry card → replacement badge | Correct fee ranked second, Ask abstained | Selected the correct account and fee |

For checkpoint comparisons, score candidate admission, passage selection and cited answer separately. Preserve the exact-ID win and check whether semantic retrieval brings the bicycle passage into context. In the mixed case, recovering the correct document alone cannot explain or resolve the abstention. Compare answer behavior with the relevant passage first and with the parking fee first before changing the reader.
