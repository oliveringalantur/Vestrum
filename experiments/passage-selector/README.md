# Passage selector — measured local experiment

A small, fully local, measured experiment: can the already-present LFM3 GGUF,
run through the existing `experiments/local-reader` C ABI on CPU, pick the one
passage that answers a question from a bounded enumerated list (or `NONE`),
without being fooled by passages that are relevant but do not answer?

- **Predeclared design** (metrics, parse rule, baselines, promotion criteria,
  scope distinctions): [DESIGN.md](DESIGN.md), frozen before execution.
- **Reproducible inputs**: [cases.json](cases.json) — questions reference the
  read-only synthetic fixture `../../evaluation/passage-challenge.json`
  (passages are the fixture's reviewed messages; fixture queries plus
  independently written paraphrases and negatives).
- **Program**: [selector_probe.cpp](selector_probe.cpp) — one prompt per
  invocation, fixed system instruction, exact-token output. Built by
  [CMakeLists.txt](CMakeLists.txt) or [build.sh](build.sh) **only** against the
  existing ignored `artifacts/reader-build` reader object
  (`CMakeFiles/intent_probe.dir/reader_inference.cpp.o`) and prebuilt static
  libraries (`libllama.a`, `libggml*.a`). No llama.cpp rebuild, no network, no
  downloads.
- **Driver**: [run.py](run.py) — verifies the model SHA-256, runs every case in
  a fresh process, parses only an exact permitted selection (`NONE` or a
  numeral `1..k`), scores the fixed lexical and always-abstain baselines on the
  identical candidates, applies the predeclared metrics and promotion criteria,
  and writes compact actual results.
- **Actual results + promotion decision**: [results.json](results.json).

## Reproduce

```sh
# build the small probe against the existing reader artifacts (artifacts/ is git-ignored)
cmake -S experiments/passage-selector -B artifacts/passage-selector-build -DCMAKE_BUILD_TYPE=Release
cmake --build artifacts/passage-selector-build --target selector_probe -j 4
# or: sh experiments/passage-selector/build.sh

# run the experiment (local CPU inference only; model path is the external,
# hash-verified legacy artifact — nothing is downloaded or committed)
python3 experiments/passage-selector/run.py
```

Dependencies outside this checkout, and nothing else: the model file
`~/Projects/vestrum-app/models/lfm3-1.7b/LFM3-1.7B-Q4_K_M.gguf`
(SHA-256 `3793e1e6…c93c4`, verified by the driver) and the ignored
`artifacts/reader-build` tree produced by the documented local-reader build.

## Scope (also stated in DESIGN.md and results.json)

- **Oracle-candidate setting, not retrieval**: candidates are enumerated per
  case; retrieval recall/ranking is a separate, unmeasured stage.
- **Mini lab, not generalization**: nine synthetic messages from the fictional
  sample mailbox; no claim about real mail, other corpora or other models.
- **Privacy**: no network inference, no private data, no model weights in git;
  inference is local CPU only.

Outcome summary (actuals in `results.json`): the model parsed cleanly on all 22
calls and abstained correctly on all four unanswerable cases (zero false-positive
unsupported choices), but reached only 0.6875 base accuracy — a tie with the
fixed lexical baseline (which committed two false-positive unsupported choices
on `NONE` cases), not a strict win — and flipped to `NONE` on 3 of 6
order-shuffled reruns. Per the predeclared criteria the decision is
**no promotion** to a retrieval-coupled pilot.
