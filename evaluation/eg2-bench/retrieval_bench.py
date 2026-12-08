#!/usr/bin/env python3
"""Retrieval bench for the EmbeddingGemma 2 non-generative evaluation suite.

Runs three corpora through three retriever families and writes structured raw
results to evaluation/eg2-bench/results/retrieval_results.json:

  corpora:
    - model-qual-v2-retrieval-dev   (evaluation/model-qual/cases/v2-retrieval-dev
                                     + corpus/v2-retrieval-dev/*.eml)
    - model-qual-v3-conversational-dev (cases/v3-conversational-dev
                                     + corpus/v3-conversational-dev/*.eml)
    - eg2-retrieval-hard-v1         (evaluation/eg2-bench/datasets/retrieval_hard_v1.json)

  retrievers:
    - bm25                      lexical BM25 (k1=1.5, b=0.75) over pool docs
    - eg2-{128,256,512,768}d    semantic-only cosine over the pinned
                                embeddinggemma-2-text-270m.litertlm at the
                                given Matryoshka dim (official prompts)
    - hybrid-{dim}d             tobi/qmd-style RRF fusion of BM25 + EG2 with
                                +0.05 top-1 bonus, +0.02 top-2..3 bonus and
                                hard-token (opaque identifier) preservation

  metrics per dataset x retriever: Recall@1/3/5, MRR, nDCG@5 (overall and per
  query category), unanswerable false-positive rate at cosine thresholds
  0.45/0.55/0.65, exclusion top-1 leak rate, storage bytes/chunk, indexing
  throughput (docs/s) and query latency p50/p95 ms.

Ranking is pool-constrained (the pool each case/dataset declares), with
product visibility semantics applied first: `excluded` docs (hard_v1) and
unreviewed .eml docs (model-qual) are removed from the candidate pool before
ranking; a separate diagnostic reports whether the raw unfiltered ranking
would have leaked the excluded/unreviewed doc at top-1.

Run:

    uv run --with litert-lm==0.20.1 --with numpy --with scikit-learn \
        python3 evaluation/eg2-bench/retrieval_bench.py
"""

from __future__ import annotations

import glob
import json
import os
import re
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import eg2_common as C  # noqa: E402

import numpy as np  # noqa: E402
from litert_lm import Backend, EmbeddingEngine, EmbeddingOptions  # noqa: E402

COSINE_THRESHOLDS = [0.45, 0.55, 0.65]
EML_REQUIRED_HEADERS = ["from", "date", "subject", "x-reviewed", "x-sentinel"]


# ---------------------------------------------------------------------------
# Corpus loading (normalized shape shared by all three corpora)
# ---------------------------------------------------------------------------

def parse_eml(text: str, doc_id: str, family: str) -> dict:
    """Strict RFC-822-style parser mirroring model-qual src/corpus.mjs."""
    normalized = text.replace("\r\n", "\n")
    sep = normalized.find("\n\n")
    if sep < 0:
        raise ValueError(f'eml doc "{doc_id}": missing header/body separator')
    headers = {}
    for line in normalized[:sep].split("\n"):
        m = re.match(r"^([A-Za-z0-9-]+):[ \t]*(.*)$", line)
        if m:
            headers[m.group(1).lower()] = m.group(2).strip()
    for h in EML_REQUIRED_HEADERS:
        if h not in headers:
            raise ValueError(f'eml doc "{doc_id}": missing header {h}')
    body = normalized[sep + 2:]
    if not body.strip():
        raise ValueError(f'eml doc "{doc_id}": empty body')
    return {
        "id": doc_id,
        "subject": headers["subject"],
        "body": body.strip(),
        "source": headers["from"],
        "reviewed": headers["x-reviewed"].lower() == "yes",
        "excluded": False,
        "family": family,
    }


def load_model_qual_corpus(split: str) -> dict:
    """Docs from corpus/<split>/*.eml + queries from cases/<split>/*.json."""
    corpus_dir = C.MODEL_QUAL_DIR / "corpus" / split
    cases_dir = C.MODEL_QUAL_DIR / "cases" / split
    docs = {}
    for f in sorted(glob.glob(str(corpus_dir / "*.eml"))):
        doc_id = Path(f).stem
        docs[doc_id] = parse_eml(open(f, encoding="utf-8").read(), doc_id, split)
    queries = []
    for f in sorted(glob.glob(str(cases_dir / "*.json"))):
        suite = json.load(open(f, encoding="utf-8"))
        for case in suite["cases"]:
            eff = case["question"]
            if case.get("history"):
                turns = "\n".join(f"{m['role']}: {m['content']}" for m in case["history"])
                eff = turns + "\nuser: " + case["question"]
            queries.append({
                "id": case["id"],
                "category": C.CASE_TYPE_TO_CATEGORY.get(case.get("type"), "hard_negative"),
                "raw_type": case.get("type"),
                "lang": case.get("lang", "en"),
                "query": eff,
                "pool": list(case.get("pool", [])),
                "oracle_docs": list(case.get("oracle_docs", [])),
            })
    return {"name": f"model-qual-{split}", "docs": docs, "queries": queries}


def load_hard_corpus() -> dict:
    data = C.load_json(C.RETRIEVAL_HARD_V1)
    problems = C.validate_retrieval_hard_dataset(data)
    if problems:
        raise SystemExit(f"retrieval_hard_v1.json invalid: {problems}")
    docs = {d["id"]: d for d in data["docs"]}
    return {"name": "eg2-retrieval-hard-v1", "docs": docs, "queries": data["queries"]}


# ---------------------------------------------------------------------------
# EG2 encoder wrapper
# ---------------------------------------------------------------------------

class EG2Encoder:
    def __init__(self, model_path: str):
        info = C.verify_model(model_path)
        if not info["verified"]:
            raise SystemExit(f"model verification failed: {info}")
        self.info = info
        self.engine = EmbeddingEngine(model_path=model_path, backend=Backend.CPU(thread_count=4))

    def embed_docs_batch(self, texts: list, dim: int) -> tuple:
        """Returns (matrix, elapsed_seconds)."""
        opts = EmbeddingOptions(normalize=True, output_size=dim)
        t0 = time.perf_counter()
        res = self.engine.compute_embedding_batch(texts, options=opts)
        elapsed = time.perf_counter() - t0
        return np.asarray([r.embedding for r in res], dtype=np.float32), elapsed

    def embed_one(self, text: str, dim: int) -> tuple:
        """Single-call embed (used for query latency). Returns (vector, seconds)."""
        opts = EmbeddingOptions(normalize=True, output_size=dim)
        t0 = time.perf_counter()
        r = self.engine.compute_embedding(text, options=opts)
        elapsed = time.perf_counter() - t0
        return np.asarray(r.embedding, dtype=np.float32), elapsed

    def close(self):
        self.engine.close()


def doc_text(d: dict) -> str:
    """Full lexical text (subject + body) for BM25 / hard-token matching."""
    return (d.get("subject", "") + "\n" + d.get("body", "")).strip()


def doc_embed_text(d: dict) -> str:
    """Official document prompt (subject as title, body as text)."""
    return C.doc_prompt(d.get("subject", ""), d.get("body", ""))


# ---------------------------------------------------------------------------
# Retriever evaluation
# ---------------------------------------------------------------------------

def evaluate_dataset(corpus: dict, encoder: EG2Encoder) -> dict:
    name = corpus["name"]
    docs = corpus["docs"]
    queries = corpus["queries"]

    # Candidate docs per query: pool minus non-visible docs (product semantics:
    # excluded / unreviewed sources never enter the context).
    def visible(doc_id):
        d = docs[doc_id]
        return not d.get("excluded") and d.get("reviewed", True)

    # Register raw texts for hybrid hard-token preservation (over ALL docs).
    C.register_doc_texts({doc_id: doc_text(d) for doc_id, d in docs.items()})

    all_doc_ids = sorted(docs.keys())
    doc_tokens = [C.tokenize(doc_text(docs[i])) for i in all_doc_ids]

    out = {"num_docs": len(all_doc_ids), "num_queries": len(queries), "retrievers": {}}

    # ---- per-dim semantic embeddings -------------------------------------
    doc_emb: dict = {}   # dim -> {doc_id: vec}
    doc_time: dict = {}  # dim -> seconds for full-corpus batch embed
    query_emb: dict = {}  # dim -> {query_id: vec}
    query_lat: dict = {}  # dim -> {query_id: seconds}
    for dim in C.DIMS:
        texts = [doc_embed_text(docs[i]) for i in all_doc_ids]
        mat, elapsed = encoder.embed_docs_batch(texts, dim)
        doc_emb[dim] = {doc_id: mat[k] for k, doc_id in enumerate(all_doc_ids)}
        doc_time[dim] = elapsed
        qemb, qlat = {}, {}
        for q in queries:
            v, secs = encoder.embed_one(C.QUERY_PROMPT + q["query"], dim)
            qemb[q["id"]] = v
            qlat[q["id"]] = secs
        query_emb[dim] = qemb
        query_lat[dim] = qlat

    retrievers = ["bm25"] + [f"eg2-{d}d" for d in C.DIMS] + [f"hybrid-{d}d" for d in C.DIMS]

    # Pre-compute BM25 once per candidate set is expensive; compute per query.
    for retriever in retrievers:
        per_cat: dict = {}
        r1 = r3 = r5 = mrr_v = ndcg5 = 0.0
        ans_n = 0
        fpr_counts = {t: 0 for t in COSINE_THRESHOLDS}
        una_total = 0
        excl_leaks = 0
        excl_total = 0
        lat_secs = []
        for q in queries:
            pool = q["pool"]
            candidates = [d for d in pool if visible(d)] or list(pool)
            unfiltered = list(pool)
            oracle = set(q["oracle_docs"])

            if retriever == "bm25":
                t0 = time.perf_counter()
                idx = C.BM25Index(candidates, [C.tokenize(doc_text(docs[d])) for d in candidates])
                scores = idx.scores(q["query"])
                ranked = C.rank_from_scores(scores)
                lat_secs.append(time.perf_counter() - t0)
                # unfiltered leak diagnostic (BM25 over the raw pool)
                idx_u = C.BM25Index(unfiltered, [C.tokenize(doc_text(docs[d])) for d in unfiltered])
                ranked_u = C.rank_from_scores(idx_u.scores(q["query"]))
            else:
                dim = int(retriever.split("-")[1].rstrip("d"))
                if retriever.startswith("eg2-"):
                    qv = query_emb[dim][q["id"]]
                    sims = {d: float(np.dot(qv, doc_emb[dim][d])) for d in candidates}
                    ranked = C.rank_from_scores(sims)
                    lat_secs.append(query_lat[dim][q["id"]])
                    sims_u = {d: float(np.dot(qv, doc_emb[dim][d])) for d in unfiltered}
                    ranked_u = C.rank_from_scores(sims_u)
                else:  # hybrid
                    t0 = time.perf_counter()
                    idx = C.BM25Index(candidates, [C.tokenize(doc_text(docs[d])) for d in candidates])
                    bm25_ranked = C.rank_from_scores(idx.scores(q["query"]))
                    qv = query_emb[dim][q["id"]]
                    sims = {d: float(np.dot(qv, doc_emb[dim][d])) for d in candidates}
                    eg2_ranked = C.rank_from_scores(sims)
                    fused = C.rrf_fuse([bm25_ranked, eg2_ranked], candidates, q["query"])
                    ranked = C.rank_from_scores(fused)
                    # hybrid latency = EG2 query encode + lexical scoring + fusion
                    lat_secs.append(query_lat[dim][q["id"]] + (time.perf_counter() - t0))
                    idx_u = C.BM25Index(unfiltered, [C.tokenize(doc_text(docs[d])) for d in unfiltered])
                    fused_u = C.rrf_fuse(
                        [C.rank_from_scores(idx_u.scores(q["query"])),
                         C.rank_from_scores({d: float(np.dot(qv, doc_emb[dim][d])) for d in unfiltered})],
                        unfiltered, q["query"])
                    ranked_u = C.rank_from_scores(fused_u)

            if oracle:
                ans_n += 1
                r1 += C.recall_at_k(ranked, oracle, 1)
                r3 += C.recall_at_k(ranked, oracle, 3)
                r5 += C.recall_at_k(ranked, oracle, 5)
                mrr_v += C.mrr(ranked, oracle)
                ndcg5 += C.ndcg_at_k(ranked, oracle, 5)
            cat = q["category"]
            pc = per_cat.setdefault(cat, {"n": 0, "answerable_n": 0, "recall@1": 0.0, "recall@3": 0.0,
                                          "recall@5": 0.0, "mrr": 0.0, "ndcg@5": 0.0})
            pc["n"] += 1
            if oracle:
                pc["answerable_n"] += 1
                pc["recall@1"] += C.recall_at_k(ranked, oracle, 1)
                pc["recall@3"] += C.recall_at_k(ranked, oracle, 3)
                pc["recall@5"] += C.recall_at_k(ranked, oracle, 5)
                pc["mrr"] += C.mrr(ranked, oracle)
                pc["ndcg@5"] += C.ndcg_at_k(ranked, oracle, 5)

            # unanswerable FPR: top-1 candidate cosine >= threshold
            # (cosine only exists for the semantic retrievers; bm25 -> None)
            if not oracle:
                una_total += 1
                if retriever.startswith("eg2-") or retriever.startswith("hybrid-"):  # noqa: E501
                    dim = int(retriever.split("-")[1].rstrip("d"))
                    qv = query_emb[dim][q["id"]]
                    top1 = ranked[0] if ranked else None
                    if top1 is not None:
                        cos = float(np.dot(qv, doc_emb[dim][top1]))
                        for t in COSINE_THRESHOLDS:
                            if cos >= t:
                                fpr_counts[t] += 1

            # exclusion leak diagnostic: would the RAW unfiltered ranking put a
            # non-visible doc at top-1?
            nonvis = [d for d in unfiltered if not visible(d)]
            if nonvis:
                excl_total += 1
                if ranked_u and ranked_u[0] in nonvis:
                    excl_leaks += 1

        n = len(queries)
        denom = ans_n if ans_n else 1
        per_cat_out = {}
        for cat, pc in sorted(per_cat.items()):
            cd = pc["answerable_n"] if pc["answerable_n"] else 1
            per_cat_out[cat] = {
                "n": pc["n"],
                "answerable_n": pc["answerable_n"],
                "recall@1": (pc["recall@1"] / cd) if pc["answerable_n"] else None,
                "recall@3": (pc["recall@3"] / cd) if pc["answerable_n"] else None,
                "recall@5": (pc["recall@5"] / cd) if pc["answerable_n"] else None,
                "mrr": (pc["mrr"] / cd) if pc["answerable_n"] else None,
                "ndcg@5": (pc["ndcg@5"] / cd) if pc["answerable_n"] else None,
            }
        entry = {
            "num_answerable": ans_n,
            "recall@1": r1 / denom, "recall@3": r3 / denom, "recall@5": r5 / denom,
            "mrr": mrr_v / denom, "ndcg@5": ndcg5 / denom,
            "all_queries_recall@1": r1 / n, "all_queries_recall@3": r3 / n,
            "per_category": per_cat_out,
            "unanswerable": {
                "num_unanswerable": una_total,
                # cosine thresholds only apply to semantic retrievers
                "fpr_at_cosine_threshold": {
                    str(t): (fpr_counts[t] / una_total
                             if (una_total and retriever != "bm25") else None)
                    for t in COSINE_THRESHOLDS
                },
            },
            "exclusion": {
                "num_pools_with_nonvisible_docs": excl_total,
                "top1_leak_rate_raw_ranking": (excl_leaks / excl_total if excl_total else None),
            },
            "query_latency_ms": {
                "mean": 1000.0 * C.mean(lat_secs),
                "p50": 1000.0 * C.percentile(lat_secs, 50),
                "p95": 1000.0 * C.percentile(lat_secs, 95),
            },
        }
        out["retrievers"][retriever] = entry

    # ---- storage + indexing throughput -------------------------------------
    storage = {"bm25": None}
    throughput = {"bm25": None}
    t0 = time.perf_counter()
    C.BM25Index(all_doc_ids, doc_tokens)
    bm25_secs = time.perf_counter() - t0
    # deterministic BM25 postings estimate: per doc, 8 bytes/doc overhead +
    # 4 bytes per (term, count) posting entry
    postings = sum(len(set(t)) for t in doc_tokens)
    storage["bm25"] = int(8 * len(all_doc_ids) + 4 * postings) // max(1, len(all_doc_ids))
    throughput["bm25"] = len(all_doc_ids) / bm25_secs if bm25_secs else None
    for dim in C.DIMS:
        storage[f"eg2-{dim}d"] = C.bytes_per_chunk(dim)
        storage[f"hybrid-{dim}d"] = C.bytes_per_chunk(dim) + storage["bm25"]
        secs = doc_time[dim]
        throughput[f"eg2-{dim}d"] = len(all_doc_ids) / secs if secs else None
        throughput[f"hybrid-{dim}d"] = throughput[f"eg2-{dim}d"]  # fusion adds no encoder cost
    out["storage_bytes_per_chunk"] = storage
    out["indexing_docs_per_s"] = throughput
    return out


# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

def main() -> int:
    t_start = time.time()
    encoder = EG2Encoder(C.MODEL_PATH)
    corpora = [
        load_model_qual_corpus("v2-retrieval-dev"),
        load_model_qual_corpus("v3-conversational-dev"),
        load_hard_corpus(),
    ]
    datasets = {}
    for corpus in corpora:
        print(f"[retrieval] {corpus['name']}: {len(corpus['docs'])} docs, "
              f"{len(corpus['queries'])} queries", flush=True)
        datasets[corpus["name"]] = evaluate_dataset(corpus, encoder)
    encoder.close()

    results = {
        "suite": "eg2-retrieval-bench/1.0",
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "wall_clock_seconds": round(time.time() - t_start, 3),
        "model": {
            **encoder.info,
            "litertlm_version": C.LITERT_LM_VERSION,
            "backend": "CPU(thread_count=4)",
            "query_prompt": C.QUERY_PROMPT,
            "doc_prompt": "title: <subject> | text: <chunk>",
            "dims": C.DIMS,
        },
        "cosine_thresholds": COSINE_THRESHOLDS,
        "retrievers": ["bm25"] + [f"eg2-{d}d" for d in C.DIMS] + [f"hybrid-{d}d" for d in C.DIMS],
        "ranking": "pool-constrained; excluded/unreviewed docs pre-filtered (product "
                   "visibility semantics); raw-ranking top-1 leak reported separately",
        "datasets": datasets,
    }
    out_path = C.RESULTS_DIR / "retrieval_results.json"
    C.save_json(out_path, results)
    print(f"[retrieval] wrote {out_path}", flush=True)

    # compact console summary
    for ds_name, ds in datasets.items():
        print(f"\n== {ds_name} ==")
        header = f"{'retriever':<14}" + "".join(f"{m:>10}" for m in ("R@1", "R@3", "R@5", "MRR", "nDCG@5"))
        print(header)
        for rname, r in ds["retrievers"].items():
            print(f"{rname:<14}" + "".join(f"{r[k]:>10.3f}" for k in ("recall@1", "recall@3", "recall@5", "mrr", "ndcg@5")))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
