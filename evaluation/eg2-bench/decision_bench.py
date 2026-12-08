#!/usr/bin/env python3
"""Decision bench for the EmbeddingGemma 2 non-generative evaluation suite.

Evaluates ALL 13 workloads in evaluation/eg2-bench/datasets/decisions_v1.json
over the single frozen encoder embeddinggemma-2-text-270m.litertlm at both
256d and 768d, with four decision heads:

  1. zero_shot               precomputed candidate (option-description)
                             embeddings, cosine + softmax
  2. temperature_calibrated  same cosine sims, softmax(sim / T) with the scalar
                             T fitted ONLY on the train split
  3. logistic_head           L2-regularized multinomial logistic regression on
                             the encoder features, trained ONLY on train
  4. mlp_head                compact 1-hidden-layer MLP on the encoder features,
                             trained ONLY on train

All accuracy-style metrics are computed strictly on the held-out test split.
Serialized head sizes (KB) are recorded for the two fitted heads.

Per workload x dim x method we report: Accuracy, Macro-F1, Precision, Recall,
Brier score, ECE (10 bins), selective accuracy & coverage at confidence
thresholds 0.60/0.75/0.85/0.90, per-slice accuracy, wording sensitivity
(standard vs paraphrase test accuracy), order sensitivity (prediction changes
under option-order permutations), OOD/ambiguous abstention rate, and
per-decision latency (ms).

Run:

    uv run --with litert-lm==0.20.1 --with numpy --with scikit-learn \
        python3 evaluation/eg2-bench/decision_bench.py
"""

from __future__ import annotations

import pickle
import sys
import time
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import eg2_common as C  # noqa: E402

import numpy as np  # noqa: E402
from litert_lm import Backend, EmbeddingEngine, EmbeddingOptions  # noqa: E402
from sklearn.linear_model import LogisticRegression  # noqa: E402
from sklearn.neural_network import MLPClassifier  # noqa: E402

DECISION_DIMS = [256, 768]
CONFIDENCE_THRESHOLDS = [0.60, 0.75, 0.85, 0.90]
ABSTAIN_CONFIDENCE = 0.60
MLP_HIDDEN = 64

# Option labels that mean "do not act / abstain" per workload (used for the
# OOD/ambiguous abstention rate; workloads without an explicit abstain option
# fall back to confidence < ABSTAIN_CONFIDENCE).
ABSTAIN_LABELS = {
    "intent_classification": {"out_of_scope"},
    "tool_routing": {"abstain_no_tool"},
    "information_sufficiency": {"insufficient_abstain"},
    "agent_continuation": {"abstain"},
    "memory_relevance": set(),
    "retrieval_routing": {"no_retrieval_needed"},
}

METHODS = ["zero_shot", "temperature_calibrated", "logistic_head", "mlp_head"]


class EG2Encoder:
    def __init__(self, model_path: str):
        info = C.verify_model(model_path)
        if not info["verified"]:
            raise SystemExit(f"model verification failed: {info}")
        self.info = info
        self.engine = EmbeddingEngine(model_path=model_path, backend=Backend.CPU(thread_count=4))

    def embed_batch(self, texts: list, dim: int) -> np.ndarray:
        opts = EmbeddingOptions(normalize=True, output_size=dim)
        res = self.engine.compute_embedding_batch(texts, options=opts)
        return np.asarray([r.embedding for r in res], dtype=np.float32)

    def embed_one_timed(self, text: str, dim: int) -> tuple:
        opts = EmbeddingOptions(normalize=True, output_size=dim)
        t0 = time.perf_counter()
        r = self.engine.compute_embedding(text, options=opts)
        return np.asarray(r.embedding, dtype=np.float32), time.perf_counter() - t0

    def close(self):
        self.engine.close()


def case_input_text(case: dict) -> str:
    text = case["text"]
    if "passage" in case:
        text = text + "\n" + case["passage"]
    return C.QUERY_PROMPT + text


def option_text(opt: dict) -> str:
    # Candidate side uses the document prompt with an empty title.
    return C.doc_prompt("", opt["description"])


def cosine_sims(feat: np.ndarray, cand: np.ndarray) -> np.ndarray:
    # embeddings are L2-normalized by the engine -> dot product == cosine
    return cand @ feat


def softmax_rows(sims: np.ndarray) -> np.ndarray:
    m = sims.max(axis=1, keepdims=True)
    e = np.exp(sims - m)
    return e / e.sum(axis=1, keepdims=True)


def align_proba(clf, X: np.ndarray, num_options: int) -> np.ndarray:
    """Re-order predict_proba columns into option-index order (0..K-1),
    zero-filling any class that never appeared in the train split."""
    raw = clf.predict_proba(X)
    out = np.zeros((raw.shape[0], num_options), dtype=np.float64)
    for p, c in enumerate(clf.classes_):
        out[:, int(c)] = raw[:, p]
    return out


def fit_logistic(train_X: np.ndarray, train_y_idx: np.ndarray, num_classes: int) -> tuple:
    # Unit-norm embeddings have small feature variance; pick regularization C on
    # train-only stratified CV so the linear head is not artificially crippled.
    from sklearn.model_selection import StratifiedKFold
    best_c = 15.0
    counts = np.bincount(train_y_idx)
    min_class = int(counts[counts > 0].min()) if np.any(counts > 0) else 0
    if min_class >= 3:
        skf = StratifiedKFold(n_splits=3, shuffle=True, random_state=0)
        best_score = -1.0
        for c_val in (1.0, 5.0, 15.0, 50.0):
            scores = []
            for tr, va in skf.split(train_X, train_y_idx):
                cand = LogisticRegression(C=c_val, max_iter=5000, solver="lbfgs")
                cand.fit(train_X[tr], train_y_idx[tr])
                scores.append(float((cand.predict(train_X[va]) == train_y_idx[va]).mean()))
            mean_s = sum(scores) / len(scores)
            if mean_s > best_score:
                best_score = mean_s
                best_c = c_val
    clf = LogisticRegression(C=best_c, max_iter=5000, solver="lbfgs")
    clf.fit(train_X, train_y_idx)
    kb = len(pickle.dumps((clf.coef_.astype(np.float32), clf.intercept_.astype(np.float32)))) / 1024.0
    return clf, round(kb, 3)


def fit_mlp(train_X: np.ndarray, train_y_idx: np.ndarray, num_classes: int) -> tuple:
    clf = MLPClassifier(hidden_layer_sizes=(MLP_HIDDEN,), max_iter=3000, random_state=0,
                        early_stopping=False, solver="adam")
    clf.fit(train_X, train_y_idx)
    kb = len(pickle.dumps(clf)) / 1024.0
    return clf, round(kb, 3)


def evaluate_workload(name: str, w: dict, encoder: EG2Encoder) -> dict:
    options = w["options"]
    opt_ids = [o["id"] for o in options]
    num_options = len(opt_ids)
    label_index = {oid: i for i, oid in enumerate(opt_ids)}
    train = w["train"]
    test = w["test"]

    out = {
        "options": opt_ids,
        "num_train": len(train),
        "num_test": len(test),
        "abstain_labels": sorted(ABSTAIN_LABELS.get(name, set())),
        "per_dim": {},
    }

    for dim in DECISION_DIMS:
        train_texts = [case_input_text(c) for c in train]
        test_texts = [case_input_text(c) for c in test]
        opt_texts = [option_text(o) for o in options]

        # candidate embeddings are shared by zero-shot methods and are also
        # used as the text for nothing else; batch-embed once per dim
        cand = encoder.embed_batch(opt_texts, dim)
        train_X = encoder.embed_batch(train_texts, dim)
        # test cases: single-call embeds, timed -> latency + features in one pass
        test_X = np.zeros((len(test), dim), dtype=np.float32)
        lat = []
        for i, t in enumerate(test_texts):
            v, secs = encoder.embed_one_timed(t, dim)
            test_X[i] = v
            lat.append(secs)

        train_y = np.asarray([label_index[c["label"]] for c in train], dtype=np.int64)
        test_y = np.asarray([label_index[c["label"]] for c in test], dtype=np.int64)
        train_sims = train_X @ cand.T
        test_sims = test_X @ cand.T

        # fitted heads (train split ONLY)
        logi, logi_kb = fit_logistic(train_X, train_y, num_options)
        mlp, mlp_kb = fit_mlp(train_X, train_y, num_options)
        T = C.fit_temperature(train_sims.tolist(), train_y.tolist())

        methods = {}
        for method in METHODS:
            if method == "zero_shot":
                test_probs = softmax_rows(test_sims)
                temperature = None
                head_kb = None
            elif method == "temperature_calibrated":
                test_probs = softmax_rows(test_sims / T)
                temperature = T
                head_kb = None
            elif method == "logistic_head":
                test_probs = align_proba(logi, test_X, num_options)
                temperature = None
                head_kb = logi_kb
            else:
                test_probs = align_proba(mlp, test_X, num_options)
                temperature = None
                head_kb = mlp_kb

            preds = [int(np.argmax(p)) for p in test_probs]
            labels = test_y.tolist()
            prf = C.macro_prf(preds, labels, list(range(num_options)))
            probs_list = [p.tolist() for p in test_probs]

            per_slice = {}
            for slice_name in sorted({c["slice"] for c in test}):
                idx = [i for i, c in enumerate(test) if c["slice"] == slice_name]
                per_slice[slice_name] = C.accuracy([preds[i] for i in idx], [labels[i] for i in idx])

            # wording sensitivity: paraphrase-slice accuracy vs the rest of the
            # held-out test set (the test split has no "standard" slice)
            par_idx = [i for i, c in enumerate(test) if c["slice"] == "paraphrase"]
            other_idx = [i for i, c in enumerate(test) if c["slice"] != "paraphrase"]
            acc_par = C.accuracy([preds[i] for i in par_idx], [labels[i] for i in par_idx]) if par_idx else None
            acc_other = C.accuracy([preds[i] for i in other_idx], [labels[i] for i in other_idx]) if other_idx else None
            wording_sens = (acc_other - acc_par) if (acc_par is not None and acc_other is not None) else None

            # order sensitivity: rotate candidate columns and map the argmax back
            # to the original option index; predictions must be invariant
            changed = 0
            for i in range(len(test)):
                base = int(np.argmax(test_probs[i]))
                for r in (1, 2):
                    if r >= num_options:
                        continue
                    perm = [(j + r) % num_options for j in range(num_options)]
                    if perm[int(np.argmax(test_probs[i][perm]))] != base:
                        changed += 1
                        break
            order_sens = changed / len(test) if test else 0.0

            # OOD/ambiguous abstention rate
            oa_idx = [i for i, c in enumerate(test) if c["slice"] in ("ood", "ambiguous")]
            abstain_set = ABSTAIN_LABELS.get(name, set())
            if oa_idx:
                abst = 0
                for i in oa_idx:
                    if opt_ids[preds[i]] in abstain_set or float(np.max(test_probs[i])) < ABSTAIN_CONFIDENCE:
                        abst += 1
                abst_rate = abst / len(oa_idx)
            else:
                abst_rate = None

            entry = {
                "accuracy": C.accuracy(preds, labels),
                "macro_f1": prf["f1"],
                "precision": prf["precision"],
                "recall": prf["recall"],
                "brier": C.brier_multiclass(probs_list, labels, list(range(num_options))),
                "ece_10_bins": C.ece(probs_list, labels, n_bins=10),
                "risk_coverage": C.risk_coverage_curve(probs_list, labels, CONFIDENCE_THRESHOLDS),
                "per_slice_accuracy": per_slice,
                "wording_sensitivity_std_minus_paraphrase": wording_sens,
                "order_sensitivity": order_sens,
                "ood_ambiguous": {
                    "n": len(oa_idx),
                    "abstention_rate": abst_rate,
                },
                "latency_ms": {
                    "mean": 1000.0 * C.mean(lat),
                    "p50": 1000.0 * C.percentile(lat, 50),
                    "p95": 1000.0 * C.percentile(lat, 95),
                },
            }
            if temperature is not None:
                entry["temperature"] = temperature
            if head_kb is not None:
                entry["serialized_kb"] = head_kb  # full pickle, KB
                if method == "logistic_head":
                    k, d = logi.coef_.shape
                    entry["head_params_kb"] = round((k * d + k) * 4 / 1024.0, 3)  # float32
                else:
                    sizes = [train_X.shape[1]] + list(mlp.hidden_layer_sizes) + [num_options]
                    n = sum(sizes[i] * sizes[i + 1] + sizes[i + 1] for i in range(len(sizes) - 1))
                    entry["head_params_kb"] = round(n * 4 / 1024.0, 3)  # float32
                    entry["hidden_units"] = MLP_HIDDEN
            methods[method] = entry

        out["per_dim"][f"{dim}d"] = methods
        print(f"[decision] {name} @ {dim}d done "
              f"(acc: " + ", ".join(f"{m}={methods[m]['accuracy']:.3f}" for m in METHODS) + ")", flush=True)

    return out


def main() -> int:
    t_start = time.time()
    data = C.load_json(C.DECISIONS_V1)
    problems = C.validate_decisions_dataset(data)
    if problems:
        raise SystemExit(f"decisions_v1.json invalid: {problems}")
    leaks = C.train_test_leakage(data)
    if leaks:
        raise SystemExit(f"train/test leakage detected: {leaks}")

    encoder = EG2Encoder(C.MODEL_PATH)
    workloads = {}
    for name in C.EXPECTED_WORKLOADS:
        workloads[name] = evaluate_workload(name, data["workloads"][name], encoder)
    encoder.close()

    results = {
        "suite": "eg2-decision-bench/1.0",
        "generated_at": datetime.now(timezone.utc).isoformat(),
        "wall_clock_seconds": round(time.time() - t_start, 3),
        "model": {
            **encoder.info,
            "litertlm_version": C.LITERT_LM_VERSION,
            "backend": "CPU(thread_count=4)",
            "query_prompt": C.QUERY_PROMPT,
            "option_prompt": "title: none | text: <option description>",
            "dims": DECISION_DIMS,
        },
        "methods": METHODS,
        "confidence_thresholds": CONFIDENCE_THRESHOLDS,
        "abstain_confidence_fallback": ABSTAIN_CONFIDENCE,
        "protocol": "all heads fitted on the train split ONLY; every metric below "
                    "is computed on the held-out test split ONLY",
        "workloads": workloads,
    }
    out_path = C.RESULTS_DIR / "decision_results.json"
    C.save_json(out_path, results)
    print(f"[decision] wrote {out_path}", flush=True)

    print("\n== test accuracy per workload x dim x method ==")
    header = f"{'workload':<28}{'dim':<6}" + "".join(f"{m:>22}" for m in METHODS)
    print(header)
    for name, w in workloads.items():
        for dim_key, methods in w["per_dim"].items():
            print(f"{name:<28}{dim_key:<6}" + "".join(f"{methods[m]['accuracy']:>22.3f}" for m in METHODS))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
