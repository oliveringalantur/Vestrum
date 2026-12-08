"""Shared, dependency-free helpers for the EmbeddingGemma 2 non-generative
evaluation suite (evaluation/eg2-bench).

This module is intentionally pure-stdlib so that `python3 -m unittest` in
`tests/` works WITHOUT numpy / scikit-learn / litert-lm installed. The bench
scripts (`retrieval_bench.py`, `decision_bench.py`) add those heavy imports
on top of this module and are run via:

    uv run --with litert-lm==0.20.1 --with numpy --with scikit-learn \
        python3 evaluation/eg2-bench/retrieval_bench.py

Everything here is deterministic: no randomness, no wall-clock dependence.
"""

from __future__ import annotations

import hashlib
import json
import math
import os
import re
from pathlib import Path

# ---------------------------------------------------------------------------
# Pinned model provenance (mirrors android EmbeddingManifest.kt and
# docs/results/embeddinggemma2-runtime.md; HuggingFace google/embeddinggemma-2,
# Apache-2.0, verified 2026-12-08).
# ---------------------------------------------------------------------------

MODEL_PATH = os.environ.get(
    "VESTRUM_EG2_MODEL",
    str(Path.home() / ".cache/vestrum-models/embeddinggemma-2-text-270m.litertlm"),
)
MODEL_SHA256 = "2d079ee2f6f066b1f368e8d7c819f55214eaef1d0513b312321901f30ab286fb"
MODEL_BYTES = 164626432
LITERT_LM_VERSION = "0.20.1"

# Official asymmetric retrieval prompts (config_sentence_transformers.json).
QUERY_PROMPT = "task: search result | query: "


def doc_prompt(title: str, text: str) -> str:
    """Official document prompt: `title: <subject> | text: <chunk>`."""
    return "title: " + (title if title.strip() else "none") + " | text: " + text


# Matryoshka output dimensions supported by the 270M text encoder (max 768).
DIMS = [128, 256, 512, 768]
DEFAULT_DIM = 256


def bytes_per_chunk(dim: int) -> int:
    """Storage bytes per chunk: little-endian f32, one float per dimension."""
    return 4 * dim


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for block in iter(lambda: f.read(1 << 20), b""):
            h.update(block)
    return h.hexdigest()


def verify_model(path: str = MODEL_PATH) -> dict:
    """Verify byte size + SHA-256 of the pinned .litertlm weights. Fail closed."""
    size = os.path.getsize(path)
    digest = sha256_file(path)
    ok = size == MODEL_BYTES and digest == MODEL_SHA256
    return {
        "path": path,
        "bytes": size,
        "sha256": digest,
        "expected_sha256": MODEL_SHA256,
        "expected_bytes": MODEL_BYTES,
        "verified": ok,
    }


# ---------------------------------------------------------------------------
# Paths
# ---------------------------------------------------------------------------

BENCH_DIR = Path(__file__).resolve().parent
REPO_ROOT = BENCH_DIR.parents[1]
MODEL_QUAL_DIR = REPO_ROOT / "evaluation" / "model-qual"
DATASETS_DIR = BENCH_DIR / "datasets"
RESULTS_DIR = BENCH_DIR / "results"

RETRIEVAL_HARD_V1 = DATASETS_DIR / "retrieval_hard_v1.json"
DECISIONS_V1 = DATASETS_DIR / "decisions_v1.json"


def load_json(path) -> dict:
    with open(path, "r", encoding="utf-8") as f:
        return json.load(f)


def save_json(path, obj) -> None:
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with open(path, "w", encoding="utf-8") as f:
        json.dump(obj, f, indent=1, sort_keys=False, ensure_ascii=False)
        f.write("\n")


# ---------------------------------------------------------------------------
# Text normalization / lexical helpers (BM25)
# ---------------------------------------------------------------------------

_TOKEN_RE = re.compile(r"[a-z0-9]+")
# Hard identifier tokens such as V2-PCL-4471, NL91VEST0417283966, INV-E-2291.
_HARD_TOKEN_RE = re.compile(r"\b[A-Za-z0-9]{2,}(?:-[A-Za-z0-9]+)+\b")


def normalize_text(text: str) -> str:
    """Lowercase + collapse whitespace: used for leakage checks and BM25."""
    return " ".join(text.lower().split())


def tokenize(text: str) -> list:
    """Lowercased alphanumeric tokens (works for EN and NL ASCII text)."""
    return _TOKEN_RE.findall(text.lower())


def hard_tokens(text: str) -> set:
    """Opaque identifier-looking tokens (uppercase-hyphen codes etc.)."""
    return set(m.group(0) for m in _HARD_TOKEN_RE.finditer(text))


class BM25Index:
    """Minimal pure-python BM25 (FTS-style lexical ranker), k1=1.5, b=0.75."""

    def __init__(self, doc_ids, doc_tokens, k1: float = 1.5, b: float = 0.75):
        self.doc_ids = list(doc_ids)
        self.k1 = k1
        self.b = b
        self.doc_tokens = [list(t) for t in doc_tokens]
        self.doc_len = [len(t) for t in self.doc_tokens]
        self.avgdl = (sum(self.doc_len) / len(self.doc_len)) if self.doc_len else 0.0
        df = {}
        for toks in self.doc_tokens:
            for term in set(toks):
                df[term] = df.get(term, 0) + 1
        n = len(self.doc_ids)
        self.idf = {
            term: math.log(1.0 + (n - c + 0.5) / (c + 0.5)) for term, c in df.items()
        }
        self.tf = [{} for _ in self.doc_tokens]
        for i, toks in enumerate(self.doc_tokens):
            counts = self.tf[i]
            for term in toks:
                counts[term] = counts.get(term, 0) + 1

    def scores(self, query: str) -> dict:
        q_terms = tokenize(query)
        out = {doc_id: 0.0 for doc_id in self.doc_ids}
        if not q_terms:
            return out
        for i, doc_id in enumerate(self.doc_ids):
            dl = self.doc_len[i]
            denom = self.k1 * (1.0 - self.b + self.b * (dl / self.avgdl if self.avgdl else 1.0))
            s = 0.0
            tf = self.tf[i]
            for term in set(q_terms):
                c = tf.get(term, 0)
                if c:
                    s += self.idf.get(term, 0.0) * (c * (self.k1 + 1.0)) / (c + denom)
            out[doc_id] = s
        return out


def rank_from_scores(scores: dict) -> list:
    """Deterministic ranking: score desc, then doc id asc."""
    return [doc_id for doc_id, _ in sorted(scores.items(), key=lambda kv: (-kv[1], kv[0]))]


# ---------------------------------------------------------------------------
# Reciprocal Rank Fusion (hybrid) with documented bonuses
# ---------------------------------------------------------------------------

RRF_K = 60
TOP1_BONUS = 0.05
TOP3_BONUS = 0.02
HARD_TOKEN_BONUS = 0.05


def rrf_fuse(
    rankings: list,
    doc_ids,
    query: str,
    k: int = RRF_K,
    top1_bonus: float = TOP1_BONUS,
    top3_bonus: float = TOP3_BONUS,
    hard_token_bonus: float = HARD_TOKEN_BONUS,
) -> dict:
    """RRF over several ranked lists plus explicit bonuses.

    score(d) = sum_r 1/(k + rank_r(d))                       (RRF)
             + top1_bonus if d is rank 1 in any retriever     (top-rank bonus)
             + top3_bonus if d is rank 2..3 in any retriever
             + hard_token_bonus if d contains an exact opaque
               identifier token that also appears in the query
               (hard-token ID preservation, capped once)
    """
    scores = {doc_id: 0.0 for doc_id in doc_ids}
    rank_maps = []
    for ranking in rankings:
        rm = {}
        for pos, doc_id in enumerate(ranking, start=1):
            rm[doc_id] = pos
            scores[doc_id] += 1.0 / (k + pos)
        rank_maps.append(rm)
    q_hard = hard_tokens(query)
    for doc_id in doc_ids:
        best = min((rm.get(doc_id, 10**9) for rm in rank_maps), default=10**9)
        if best == 1:
            scores[doc_id] += top1_bonus
        elif best <= 3:
            scores[doc_id] += top3_bonus
    if q_hard:
        for doc_id in doc_ids:
            if q_hard & hard_tokens(_DOC_TEXT_FOR_HYBRID.get(doc_id, "")):
                scores[doc_id] += hard_token_bonus
    return scores


# Hybrid needs raw doc text for hard-token preservation; the bench registers it
# here (kept out of the function signature to stay picklable/testable).
_DOC_TEXT_FOR_HYBRID: dict = {}


def register_doc_texts(doc_texts: dict) -> None:
    _DOC_TEXT_FOR_HYBRID.clear()
    _DOC_TEXT_FOR_HYBRID.update(doc_texts)


# ---------------------------------------------------------------------------
# Ranking metrics
# ---------------------------------------------------------------------------


def recall_at_k(ranked: list, relevant, k: int) -> float:
    rel = set(relevant)
    if not rel:
        return 0.0
    return 1.0 if any(d in rel for d in ranked[:k]) else 0.0


def mrr(ranked: list, relevant) -> float:
    rel = set(relevant)
    for i, doc_id in enumerate(ranked, start=1):
        if doc_id in rel:
            return 1.0 / i
    return 0.0


def ndcg_at_k(ranked: list, relevant, k: int) -> float:
    rel = set(relevant)
    dcg = 0.0
    for i, doc_id in enumerate(ranked[:k], start=1):
        if doc_id in rel:
            dcg += 1.0 / math.log2(i + 1)
    ideal = sum(1.0 / math.log2(i + 1) for i in range(1, min(len(rel), k) + 1))
    return dcg / ideal if ideal > 0 else 0.0


def mean(values) -> float:
    vals = list(values)
    return sum(vals) / len(vals) if vals else 0.0


def percentile(values, p: float) -> float:
    vals = sorted(values)
    if not vals:
        return 0.0
    if len(vals) == 1:
        return vals[0]
    idx = (len(vals) - 1) * (p / 100.0)
    lo = int(math.floor(idx))
    hi = int(math.ceil(idx))
    if lo == hi:
        return vals[lo]
    return vals[lo] + (vals[hi] - vals[lo]) * (idx - lo)


# ---------------------------------------------------------------------------
# Probabilistic / calibration metrics (multiclass)
# ---------------------------------------------------------------------------


def softmax(logits) -> list:
    xs = list(logits)
    m = max(xs)
    exps = [math.exp(x - m) for x in xs]
    s = sum(exps)
    return [e / s for e in exps]


def accuracy(preds, labels) -> float:
    pairs = list(zip(preds, labels))
    if not pairs:
        return 0.0
    return sum(1 for p, y in pairs if p == y) / len(pairs)


def macro_prf(preds, labels, label_set) -> dict:
    """Macro precision / recall / F1 over the given label set."""
    labels = list(labels)
    preds = list(preds)
    ps, rs, fs = [], [], []
    for lab in label_set:
        tp = sum(1 for p, y in zip(preds, labels) if p == lab and y == lab)
        fp = sum(1 for p, y in zip(preds, labels) if p == lab and y != lab)
        fn = sum(1 for p, y in zip(preds, labels) if p != lab and y == lab)
        p = tp / (tp + fp) if (tp + fp) else 0.0
        r = tp / (tp + fn) if (tp + fn) else 0.0
        f = 2 * p * r / (p + r) if (p + r) else 0.0
        ps.append(p)
        rs.append(r)
        fs.append(f)
    return {
        "precision": mean(ps),
        "recall": mean(rs),
        "f1": mean(fs),
    }


def brier_multiclass(probs, labels, label_set) -> float:
    """Mean over samples of sum_k (p_k - y_k)^2."""
    index = {lab: i for i, lab in enumerate(label_set)}
    total = 0.0
    n = 0
    for p, y in zip(probs, labels):
        yi = index[y]
        total += sum((pk - (1.0 if k == yi else 0.0)) ** 2 for k, pk in enumerate(p))
        n += 1
    return total / n if n else 0.0


def _ece_impl(confs, correct, n_bins: int) -> float:
    bins = [[] for _ in range(n_bins)]
    for c, ok in zip(confs, correct):
        b = min(int(c * n_bins), n_bins - 1)
        bins[b].append((c, ok))
    n = len(confs)
    if n == 0:
        return 0.0
    e = 0.0
    for b in bins:
        if not b:
            continue
        conf = mean(c for c, _ in b)
        acc = mean(ok for _, ok in b)
        e += (len(b) / n) * abs(acc - conf)
    return e


def ece(probs, label_indices, n_bins: int = 10) -> float:
    """Expected Calibration Error (equal-width confidence bins) where labels
    are already class indices (0..K-1)."""
    confs = [max(p) for p in probs]
    correct = [
        1.0 if max(range(len(p)), key=lambda i: p[i]) == y else 0.0
        for p, y in zip(probs, label_indices)
    ]
    return _ece_impl(confs, correct, n_bins)


def risk_coverage_curve(probs, label_indices, thresholds) -> list:
    """Selective risk-coverage: for each confidence threshold, coverage
    (fraction answered), selective accuracy (accuracy on answered) and risk
    (1 - selective accuracy)."""
    out = []
    n = len(probs)
    for thr in thresholds:
        covered = [
            i for i, p in enumerate(probs) if max(p) >= thr
        ]
        cov = len(covered) / n if n else 0.0
        if covered:
            sel_acc = mean(
                1.0
                if max(range(len(probs[i])), key=lambda k: probs[i][k]) == label_indices[i]
                else 0.0
                for i in covered
            )
        else:
            sel_acc = 0.0
        out.append(
            {
                "threshold": thr,
                "coverage": cov,
                "selective_accuracy": sel_acc,
                "risk": 1.0 - sel_acc,
            }
        )
    return out


def fit_temperature(sims, label_indices, grid=None) -> float:
    """Fit a single scalar temperature T on train similarities by minimizing
    NLL of softmax(sim / T). Deterministic grid + refinement."""
    if grid is None:
        grid = [0.05 * (1.15 ** i) for i in range(120)]  # ~0.05 .. ~90
    best_T, best_nll = 1.0, float("inf")
    for T in grid:
        nll = 0.0
        for s, y in zip(sims, label_indices):
            p = softmax([x / T for x in s])
            nll += -math.log(max(p[y], 1e-12))
        if nll < best_nll:
            best_nll, best_T = nll, T
    return best_T


# ---------------------------------------------------------------------------
# Dataset validation (used by tests AND by the benches)
# ---------------------------------------------------------------------------

RETRIEVAL_QUERY_CATEGORIES = {
    "superseded",
    "contradictory",
    "hard_negative",
    "unanswerable",
    "multilingual",
    "multi_doc",
    "exclusion",
    "exact_id",
}

# model-qual case "types" mapped into our category vocabulary
CASE_TYPE_TO_CATEGORY = {
    "semantic_paraphrase": "multilingual",
    "bare_identifier": "exact_id",
    "mixed_lexical_semantic": "hard_negative",
    "crosslingual_nl_en": "multilingual",
    "tier1_personal_no_refusal": "exact_id",
    "calibrated_abstention": "unanswerable",
    "conflict_two_source": "contradictory",
    "conversational_footnote": "hard_negative",
    "multi_turn_followup": "multi_doc",
    "broad_overview_synthesis": "multi_doc",
}

SYNTHETIC_DOMAIN_RE = re.compile(r"@([A-Za-z0-9.-]+)$")


def validate_retrieval_hard_dataset(data: dict) -> list:
    """Return a list of schema problems (empty list == valid)."""
    problems = []
    if data.get("dataset") != "eg2-retrieval-hard/1.0":
        problems.append("dataset id must be 'eg2-retrieval-hard/1.0'")
    if data.get("synthetic") is not True:
        problems.append("dataset must declare synthetic: true")
    docs = data.get("docs", [])
    queries = data.get("queries", [])
    if not docs or not queries:
        problems.append("docs and queries must be non-empty")
    doc_ids = [d.get("id") for d in docs]
    if len(set(doc_ids)) != len(doc_ids):
        problems.append("duplicate doc ids")
    id_set = set(doc_ids)
    for d in docs:
        for field in ("id", "subject", "body", "source"):
            if field not in d:
                problems.append(f"doc {d.get('id')} missing field {field}")
        m = SYNTHETIC_DOMAIN_RE.search(d.get("source", ""))
        if not m or not m.group(1).endswith(".example.test"):
            problems.append(f"doc {d.get('id')} source must be a *.example.test address")
        if d.get("excluded") and "excluded" not in d:
            problems.append("excluded flag malformed")
    q_ids = [q.get("id") for q in queries]
    if len(set(q_ids)) != len(q_ids):
        problems.append("duplicate query ids")
    for q in queries:
        for field in ("id", "category", "lang", "query", "pool", "oracle_docs"):
            if field not in q:
                problems.append(f"query {q.get('id')} missing field {field}")
        if q.get("category") not in RETRIEVAL_QUERY_CATEGORIES:
            problems.append(f"query {q.get('id')} unknown category {q.get('category')}")
        for d in q.get("pool", []):
            if d not in id_set:
                problems.append(f"query {q.get('id')} pool references unknown doc {d}")
        for d in q.get("oracle_docs", []):
            if d not in q.get("pool", []):
                problems.append(f"query {q.get('id')} oracle doc {d} not in pool")
        if q.get("category") == "unanswerable" and q.get("oracle_docs"):
            problems.append(f"unanswerable query {q.get('id')} must have empty oracle_docs")
        if q.get("category") == "exclusion":
            excluded_in_pool = [d for d in q.get("pool", []) if next(x for x in docs if x["id"] == d).get("excluded")]
            if not excluded_in_pool:
                problems.append(f"exclusion query {q.get('id')} pool must contain an excluded doc")
    return problems


EXPECTED_WORKLOADS = [
    "intent_classification",
    "tool_routing",
    "retrieval_routing",
    "memory_relevance",
    "entity_classification",
    "relationship_classification",
    "document_classification",
    "evidence_relevance",
    "information_sufficiency",
    "task_complexity",
    "inference_tier_routing",
    "agent_continuation",
    "contradiction_detection",
]

VALID_SLICES = {"standard", "adversarial", "ambiguous", "ood", "paraphrase"}


def validate_decisions_dataset(data: dict, min_train: int = 30, min_test: int = 20) -> list:
    """Return a list of schema problems (empty list == valid)."""
    problems = []
    if data.get("dataset") != "eg2-decisions/1.0":
        problems.append("dataset id must be 'eg2-decisions/1.0'")
    if data.get("synthetic") is not True:
        problems.append("dataset must declare synthetic: true")
    workloads = data.get("workloads", {})
    if sorted(workloads.keys()) != sorted(EXPECTED_WORKLOADS):
        problems.append(f"workloads must be exactly {EXPECTED_WORKLOADS}")
    for name, w in workloads.items():
        options = w.get("options", [])
        opt_ids = [o.get("id") for o in options]
        if len(set(opt_ids)) != len(opt_ids) or not opt_ids:
            problems.append(f"{name}: option ids must be unique and non-empty")
        for o in options:
            if not o.get("description"):
                problems.append(f"{name}: option {o.get('id')} missing description")
        paraphrases = w.get("option_paraphrases", {})
        for o in options:
            if o["id"] not in paraphrases or not paraphrases[o["id"]]:
                problems.append(f"{name}: option {o['id']} missing paraphrased description")
        opt_set = set(opt_ids)
        seen_ids = set()
        for split in ("train", "test"):
            cases = w.get(split, [])
            if len(cases) < (min_train if split == "train" else min_test):
                problems.append(f"{name}/{split}: only {len(cases)} cases (< {min_train if split == 'train' else min_test})")
            for c in cases:
                cid = c.get("id")
                if cid in seen_ids:
                    problems.append(f"{name}: duplicate case id {cid}")
                seen_ids.add(cid)
                for field in ("id", "split", "slice", "text", "label"):
                    if field not in c:
                        problems.append(f"{name}/{split} case {cid} missing field {field}")
                if c.get("split") != split:
                    problems.append(f"{name}: case {cid} has split={c.get('split')} but lives in {split}")
                if c.get("slice") not in VALID_SLICES:
                    problems.append(f"{name}/{split} case {cid} bad slice {c.get('slice')}")
                if c.get("label") not in opt_set:
                    problems.append(f"{name}/{split} case {cid} label {c.get('label')} not an option")
                if "passage" in c and not isinstance(c["passage"], str):
                    problems.append(f"{name}/{split} case {cid} passage must be a string")
    return problems


def train_test_leakage(data: dict) -> list:
    """Normalized-text leakage between train and test within each workload."""
    leaks = []
    for name, w in data.get("workloads", {}).items():
        train_texts = {normalize_text(c["text"] + ("\n" + c["passage"] if "passage" in c else "")) for c in w.get("train", [])}
        for c in w.get("test", []):
            t = normalize_text(c["text"] + ("\n" + c["passage"] if "passage" in c else ""))
            if t in train_texts:
                leaks.append(f"{name}: test case {c['id']} duplicates a train text")
    return leaks
