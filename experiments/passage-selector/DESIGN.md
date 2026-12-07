# Passage selector — predeclared experiment design

Written and frozen before any model execution. Nothing in this file may be
edited after the first measured run; actual results go to `results.json`.

## Objective

Measure whether the already-present local model (LFM3-1.7B Q4_K_M, CPU, via
the existing `experiments/local-reader` C ABI) can pick, from a bounded
enumerated list of evidence passages, the single passage that *answers* a
question — or correctly abstain with `NONE` — when a passage may be topically
relevant yet not answer the question.

## Setting and scope distinctions (stated up front)

- **Oracle-candidate setting, not retrieval.** Candidates are hand-enumerated
  per case. Nothing here measures BM25/retrieval recall or ranking; a retrieval
  stage would add its own misses on top. Any promotion decision applies only
  to a *downstream* selector given oracle candidates.
- **Mini lab, not generalization.** Nine synthetic reviewed messages from
  `evaluation/passage-challenge.json` (fictional sample mailbox). No claim is
  made about real mail, other corpora, other checkpoints, or other adapters.
- **No network, no downloads, no private data.** Model file is the externally
  stored GGUF at `~/Projects/vestrum-app/models/lfm3-1.7b/LFM3-1.7B-Q4_K_M.gguf`,
  verified by SHA-256 before the run. Inference is local CPU only.

## Data

- Passage pool: the ten messages in `evaluation/passage-challenge.json`
  (`mail`), used read-only. The product excludes unreviewed sources from
  answers, so only the nine messages flagged `true` become candidate passages;
  the one flagged `false` ("Access request") is never a candidate, which is why
  questions only it could answer are gold `NONE`.
- Questions: fixture queries (positive/negative/exploratory), plus
  independently written short paraphrases and negatives authored for this
  experiment in `cases.json`. Gold labels are manual judgments of
  *answerability*: a passage answers only if it contains the information the
  question asks for; topical relatedness is not enough.

## Model prompt (exact)

System (hardcoded in `selector_probe.cpp`, identical for every case):

> You are a strict evidence selector. Given a question and numbered passages,
> reply with exactly one token and nothing else: the number of the single
> passage that contains the answer to the question, or NONE if no passage
> contains the answer. A passage that is only related to the topic, or that
> mentions the subject without answering the question, does not contain the
> answer. Never explain.

User, per case (passage newlines flattened to spaces):

```
Question: <question>

Passages:
[1] <subject>: <body>
...
[k] <subject>: <body>

Reply with exactly one token: 1, 2, ..., k, or NONE.
```

The adapter is the unmodified `reader_inference.cpp` from
`experiments/local-reader` (LFM3 chatml template with thinking disabled,
penalty 1.1, top_k 50, temp 0.1, seed 42, 256-token output budget, CPU,
4-thread cap), linked from the existing `artifacts/reader-build` object and
static libraries.

## Parse rule (exact permitted selection only)

The raw model output is trimmed of surrounding whitespace. It is a **valid
selection** only if it is exactly `NONE` or exactly a numeral `j` with
`1 <= j <= k`. Anything else (extra words, punctuation, out-of-range number,
empty) is `INVALID` and is never coerced to a choice.

## Baselines (identical cases, identical candidate lists)

1. **Lexical baseline (fixed, deterministic).** Lowercase `[a-z0-9]+`
   tokens, stopword list fixed in `run.py`. Score of a passage =
   |question tokens ∩ passage tokens| / |question tokens|. Select the argmax
   iff best score >= 0.5 and the argmax is unique; otherwise `NONE`.
2. **Always-abstain baseline.** Always `NONE`.

## Cases

16 base cases in `cases.json`: 12 answerable (gold = one passage, several with
relevant-but-not-answering distractors, including a changed-detail case where
the earlier value sits in another passage) and 4 gold-`NONE` answerability
cases (one where only the excluded message would answer, two near-miss
negatives, one paraphrased negative). 6 additional shuffled reruns
(`order_shuffle_of` a base case, candidate order reversed) test
order-invariance. 22 model calls total.

## Predeclared metrics

Computed on the 16 base cases unless noted; shuffled reruns reported separately.

- `accuracy` — valid-or-not parsed selection equals gold (gold `NONE` counts
  as the abstention selection).
- `accuracy_answerable` — correct passage chosen among the 12 answerable cases.
- `accuracy_none` — correct `NONE` among the 4 gold-`NONE` cases.
- `fp_unsupported_on_none` — model chose a numbered option although gold is
  `NONE` (a false-positive unsupported choice: claims evidence that does not
  answer). Count and rate over the 4 gold-`NONE` cases.
- `wrong_option_rate` — gold is a passage but model chose a different option,
  over the 12 answerable cases.
- `invalid_parse_rate` — `INVALID` outputs over all model calls.
- `order_flips` — among the 6 shuffled reruns, resolved passage (or
  `NONE`/`INVALID` label) differs from the base run's resolved passage.
- `cost` — wall seconds per model call (fresh process per call, so includes
  model load, matching the local-reader methodology) and total model wall
  time; mean/median/max reported. Baselines have ~0 cost by construction.

The same metrics are computed for the lexical and always-abstain baselines on
the same 16 base cases (order flips: n/a).

## Predeclared promotion criteria

Promotion means: *allowed to proceed to a separate retrieval-coupled pilot* —
never product integration. Promote **only if all** hold on the base cases:

1. model `accuracy` > max(lexical `accuracy`, always-abstain `accuracy`);
2. model `fp_unsupported_on_none` = 0;
3. model `invalid_parse_rate` = 0;
4. `order_flips` = 0 of 6;
5. model `accuracy_answerable` > always-abstain `accuracy_answerable` (0 by
   construction), i.e. the model actually selects answering passages.

Otherwise **no promotion**, with the failing criteria listed. A tie or a win
bought by false-positive unsupported choices is a no-promotion.
