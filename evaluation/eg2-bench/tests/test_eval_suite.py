#!/usr/bin/env python3
"""Unit tests for the EmbeddingGemma 2 non-generative evaluation suite.

Pure stdlib: runs WITHOUT numpy / scikit-learn / litert-lm via

    uv run --with numpy --with scikit-learn \
        python3 -m unittest discover -s evaluation/eg2-bench/tests -p "test_*.py" -v

Covers: dataset integrity, zero train/test text leakage, metric math
(MRR, nDCG, ECE, Brier, risk-coverage, temperature fitting, BM25, RRF) and
the schema completeness of results/*.json when the benches have been run.
"""

from __future__ import annotations

import math
import os
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import eg2_common as C  # noqa: E402


class TestRetrievalDatasetIntegrity(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.data = C.load_json(C.RETRIEVAL_HARD_V1)

    def test_schema_valid(self):
        self.assertEqual(C.validate_retrieval_hard_dataset(self.data), [])

    def test_synthetic_and_counts(self):
        self.assertTrue(self.data["synthetic"])
        self.assertEqual(len(self.data["docs"]), 28)
        self.assertEqual(len(self.data["queries"]), 35)

    def test_categories_covered(self):
        cats = {q["category"] for q in self.data["queries"]}
        for expected in ("superseded", "contradictory", "hard_negative",
                         "unanswerable", "multilingual", "multi_doc", "exclusion"):
            self.assertIn(expected, cats)

    def test_multilingual_present(self):
        langs = {q["lang"] for q in self.data["queries"]}
        self.assertIn("nl", langs)
        self.assertIn("en", langs)

    def test_unanswerable_have_empty_oracle(self):
        for q in self.data["queries"]:
            if q["category"] == "unanswerable":
                self.assertEqual(q["oracle_docs"], [])

    def test_exclusion_pool_contains_excluded_doc(self):
        docs = {d["id"]: d for d in self.data["docs"]}
        for q in self.data["queries"]:
            if q["category"] == "exclusion":
                self.assertTrue(any(docs[d].get("excluded") for d in q["pool"]))


class TestDecisionsDatasetIntegrity(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.data = C.load_json(C.DECISIONS_V1)

    def test_schema_valid(self):
        self.assertEqual(C.validate_decisions_dataset(self.data), [])

    def test_exactly_13_workloads(self):
        self.assertEqual(sorted(self.data["workloads"].keys()), sorted(C.EXPECTED_WORKLOADS))
        self.assertEqual(len(self.data["workloads"]), 13)

    def test_case_counts(self):
        total = 0
        for name, w in self.data["workloads"].items():
            self.assertGreaterEqual(len(w["train"]), 30, name)
            self.assertGreaterEqual(len(w["test"]), 20, name)
            total += len(w["train"]) + len(w["test"])
        self.assertEqual(total, 754)

    def test_slices_present(self):
        for w in self.data["workloads"].values():
            slices = {c["slice"] for c in w["train"] + w["test"]}
            self.assertTrue(slices <= C.VALID_SLICES)
            self.assertIn("standard", slices)
        # test splits carry the held-out stress slices
        all_test_slices = set()
        for w in self.data["workloads"].values():
            all_test_slices |= {c["slice"] for c in w["test"]}
        self.assertIn("paraphrase", all_test_slices)
        self.assertIn("ood", all_test_slices)


class TestLeakage(unittest.TestCase):
    def test_zero_train_test_text_leakage(self):
        data = C.load_json(C.DECISIONS_V1)
        self.assertEqual(C.train_test_leakage(data), [])

    def test_normalize_text(self):
        self.assertEqual(C.normalize_text("  Hello   WORLD\nFoo "), "hello world foo")


class TestRankingMetrics(unittest.TestCase):
    def test_recall_at_k(self):
        self.assertEqual(C.recall_at_k(["a", "b", "c"], {"c"}, 3), 1.0)
        self.assertEqual(C.recall_at_k(["a", "b", "c"], {"c"}, 2), 0.0)
        self.assertEqual(C.recall_at_k(["a"], set(), 5), 0.0)

    def test_mrr(self):
        self.assertAlmostEqual(C.mrr(["a", "b", "c"], {"c"}), 1.0 / 3.0)
        self.assertAlmostEqual(C.mrr(["x", "a"], {"a"}), 0.5)
        self.assertEqual(C.mrr(["x", "y"], {"a"}), 0.0)

    def test_ndcg_at_k(self):
        # both relevant at top -> 1.0
        self.assertAlmostEqual(C.ndcg_at_k(["a", "b"], {"a", "b"}, 2), 1.0)
        # single relevant at rank 2: dcg = 1/log2(3), ideal = 1
        self.assertAlmostEqual(C.ndcg_at_k(["x", "a"], {"a"}, 2), 1.0 / math.log2(3.0))
        # relevant beyond k
        self.assertEqual(C.ndcg_at_k(["x", "y", "a"], {"a"}, 2), 0.0)

    def test_percentile(self):
        self.assertEqual(C.percentile([1.0, 2.0, 3.0, 4.0], 50), 2.5)
        self.assertEqual(C.percentile([5.0], 95), 5.0)
        self.assertEqual(C.percentile([], 50), 0.0)


class TestProbabilisticMetrics(unittest.TestCase):
    def test_brier_multiclass(self):
        # one sample, probs [0.7, 0.3], true class 0 -> (0.7-1)^2 + 0.3^2 = 0.18
        self.assertAlmostEqual(C.brier_multiclass([[0.7, 0.3]], [0], [0, 1]), 0.18)
        # perfect prediction -> 0
        self.assertAlmostEqual(C.brier_multiclass([[1.0, 0.0]], [0], [0, 1]), 0.0)

    def test_ece_known_value(self):
        # two samples: conf 0.6 correct (bin 6), conf 1.0 wrong (bin 9)
        # ece = 0.5*|1-0.6| + 0.5*|0-1.0| = 0.7
        probs = [[0.6, 0.4], [1.0, 0.0]]
        labels = [0, 1]
        self.assertAlmostEqual(C.ece(probs, labels, n_bins=10), 0.7)

    def test_ece_perfect_calibration_zero(self):
        # fully confident AND always correct -> zero calibration error
        probs = [[1.0, 0.0]] * 10
        labels = [0] * 10
        self.assertAlmostEqual(C.ece(probs, labels, n_bins=10), 0.0)
        # conf 0.8 but always correct -> ece = |1 - 0.8| = 0.2
        probs2 = [[0.8, 0.2]] * 10
        self.assertAlmostEqual(C.ece(probs2, labels, n_bins=10), 0.2)

    def test_risk_coverage_curve(self):
        probs = [[0.9, 0.1], [0.5, 0.5]]
        labels = [0, 1]
        curve = C.risk_coverage_curve(probs, labels, [0.6, 0.4])
        self.assertAlmostEqual(curve[0]["coverage"], 0.5)
        self.assertAlmostEqual(curve[0]["selective_accuracy"], 1.0)
        self.assertAlmostEqual(curve[0]["risk"], 0.0)
        self.assertAlmostEqual(curve[1]["coverage"], 1.0)
        self.assertAlmostEqual(curve[1]["selective_accuracy"], 0.5)
        self.assertAlmostEqual(curve[1]["risk"], 0.5)

    def test_softmax(self):
        p = C.softmax([1.0, 2.0, 3.0])
        self.assertAlmostEqual(sum(p), 1.0)
        self.assertTrue(p[2] > p[1] > p[0])

    def test_macro_prf(self):
        preds = [0, 0, 1, 1]
        labels = [0, 1, 1, 1]
        prf = C.macro_prf(preds, labels, [0, 1])
        # class 0: tp=1 fp=1 fn=0 -> p=0.5 r=1.0 f1=2/3
        # class 1: tp=2 fp=0 fn=1 -> p=1.0 r=2/3 f1=0.8
        self.assertAlmostEqual(prf["precision"], (0.5 + 1.0) / 2.0)
        self.assertAlmostEqual(prf["recall"], (1.0 + 2.0 / 3.0) / 2.0)
        self.assertAlmostEqual(prf["f1"], (2.0 / 3.0 + 0.8) / 2.0)

    def test_fit_temperature_reduces_nll(self):
        # well-separated sims: small T should lower NLL vs T=1
        sims = [[3.0, 0.0, 0.0], [0.0, 3.0, 0.0], [0.0, 0.0, 3.0], [2.9, 0.1, 0.0]]
        labels = [0, 1, 2, 0]
        T = C.fit_temperature(sims, labels)
        self.assertGreater(T, 0.0)
        nll_T = sum(-math.log(max(C.softmax([x / T for x in s])[y], 1e-12))
                    for s, y in zip(sims, labels))
        nll_1 = sum(-math.log(max(C.softmax(s)[y], 1e-12)) for s, y in zip(sims, labels))
        self.assertLessEqual(nll_T, nll_1 + 1e-9)


class TestLexicalAndFusion(unittest.TestCase):
    def test_bm25_ranks_matching_doc_first(self):
        idx = C.BM25Index(["d1", "d2"], [["parcel", "pin"], ["weather", "rain"]])
        ranked = C.rank_from_scores(idx.scores("parcel pin"))
        self.assertEqual(ranked[0], "d1")
        ranked2 = C.rank_from_scores(idx.scores("weather"))
        self.assertEqual(ranked2[0], "d2")

    def test_rank_from_scores_deterministic_tiebreak(self):
        ranked = C.rank_from_scores({"b": 1.0, "a": 1.0, "c": 2.0})
        self.assertEqual(ranked, ["c", "a", "b"])

    def test_rrf_fuse_bonuses(self):
        C.register_doc_texts({
            "d1": "code V2-PCL-4471 here",
            "d2": "unrelated text",
            "d3": "other text",
        })
        rankings = [["d1", "d2", "d3"], ["d3", "d2", "d1"]]
        scores = C.rrf_fuse(rankings, ["d1", "d2", "d3"], "where is V2-PCL-4471")
        # d1: rank 1 in list 1, rank 3 in list 2 -> best rank 1: rrf + top1 bonus
        #      + hard-token bonus (query and doc share V2-PCL-4471)
        self.assertAlmostEqual(
            scores["d1"],
            1.0 / 61 + 1.0 / 63 + C.TOP1_BONUS + C.HARD_TOKEN_BONUS)
        # d2: rank 2 in both lists -> best rank 2: rrf + top3 bonus only
        self.assertAlmostEqual(scores["d2"], 1.0 / 62 + 1.0 / 62 + C.TOP3_BONUS)
        # d3: rank 3 in list 1, rank 1 in list 2 -> best rank 1: rrf + top1 bonus
        self.assertAlmostEqual(scores["d3"], 1.0 / 63 + 1.0 / 61 + C.TOP1_BONUS)
        C.register_doc_texts({})

    def test_hard_tokens(self):
        self.assertIn("V2-PCL-4471", C.hard_tokens("see V2-PCL-4471 now"))
        self.assertIn("INV-E-2291", C.hard_tokens("invoice INV-E-2291 due"))
        # plain words and unhyphenated strings are not hard tokens
        self.assertEqual(C.hard_tokens("no codes here NL91VEST0417283966"), set())


class TestModelProvenance(unittest.TestCase):
    def test_bytes_per_chunk(self):
        self.assertEqual(C.bytes_per_chunk(128), 512)
        self.assertEqual(C.bytes_per_chunk(768), 3072)

    def test_model_file_verifies(self):
        if not os.path.exists(C.MODEL_PATH):
            self.skipTest(f"model not present at {C.MODEL_PATH}")
        info = C.verify_model()
        self.assertTrue(info["verified"], info)
        self.assertEqual(info["sha256"], C.MODEL_SHA256)


RETRIEVAL_RESULTS_REQUIRED = {
    "suite": str, "model": dict, "datasets": dict, "retrievers": list,
    "cosine_thresholds": list,
}
DECISION_RESULTS_REQUIRED = {
    "suite": str, "model": dict, "workloads": dict, "methods": list,
    "confidence_thresholds": list,
}
RETRIEVER_ENTRY_KEYS = [
    "recall@1", "recall@3", "recall@5", "mrr", "ndcg@5", "per_category",
    "unanswerable", "exclusion", "query_latency_ms",
]
METHOD_ENTRY_KEYS = [
    "accuracy", "macro_f1", "precision", "recall", "brier", "ece_10_bins",
    "risk_coverage", "per_slice_accuracy", "wording_sensitivity_std_minus_paraphrase",
    "order_sensitivity", "ood_ambiguous", "latency_ms",
]


class TestResultsSchema(unittest.TestCase):
    def _check_results(self, path: Path, required: dict) -> None:
        data = C.load_json(path)
        for key, typ in required.items():
            self.assertIn(key, data, f"{path.name} missing {key}")
            self.assertIsInstance(data[key], typ, f"{path.name}:{key} wrong type")

    def test_retrieval_results_schema(self):
        path = C.RESULTS_DIR / "retrieval_results.json"
        if not path.exists():
            self.skipTest("run retrieval_bench.py first")
        self._check_results(path, RETRIEVAL_RESULTS_REQUIRED)
        data = C.load_json(path)
        self.assertEqual(data["suite"], "eg2-retrieval-bench/1.0")
        self.assertTrue(data["model"]["verified"])
        for ds_name, ds in data["datasets"].items():
            self.assertIn("retrievers", ds)
            self.assertIn("storage_bytes_per_chunk", ds)
            self.assertIn("indexing_docs_per_s", ds)
            for rname, entry in ds["retrievers"].items():
                for k in RETRIEVER_ENTRY_KEYS:
                    self.assertIn(k, entry, f"{ds_name}/{rname} missing {k}")
                for m in ("recall@1", "recall@3", "recall@5", "mrr", "ndcg@5"):
                    self.assertGreaterEqual(entry[m], 0.0)
                    self.assertLessEqual(entry[m], 1.0)
                for t in ("0.45", "0.55", "0.65"):
                    fpr = entry["unanswerable"]["fpr_at_cosine_threshold"][t]
                    if fpr is not None:
                        self.assertGreaterEqual(fpr, 0.0)
                        self.assertLessEqual(fpr, 1.0)

    def test_decision_results_schema(self):
        path = C.RESULTS_DIR / "decision_results.json"
        if not path.exists():
            self.skipTest("run decision_bench.py first")
        self._check_results(path, DECISION_RESULTS_REQUIRED)
        data = C.load_json(path)
        self.assertEqual(data["suite"], "eg2-decision-bench/1.0")
        self.assertTrue(data["model"]["verified"])
        self.assertEqual(sorted(data["workloads"].keys()), sorted(C.EXPECTED_WORKLOADS))
        for wname, w in data["workloads"].items():
            self.assertIn("per_dim", w)
            self.assertEqual(sorted(w["per_dim"].keys()), ["256d", "768d"])
            for dim_key, methods in w["per_dim"].items():
                self.assertEqual(sorted(methods.keys()), sorted(data["methods"]))
                for mname, entry in methods.items():
                    for k in METHOD_ENTRY_KEYS:
                        self.assertIn(k, entry, f"{wname}/{dim_key}/{mname} missing {k}")
                    for m in ("accuracy", "macro_f1", "precision", "recall"):
                        self.assertGreaterEqual(entry[m], 0.0, f"{wname}/{dim_key}/{mname}/{m}")
                        self.assertLessEqual(entry[m], 1.0, f"{wname}/{dim_key}/{mname}/{m}")
                    self.assertEqual(len(entry["risk_coverage"]), 4)
                    for point in entry["risk_coverage"]:
                        self.assertIn(point["threshold"], data["confidence_thresholds"])
                    if mname in ("logistic_head", "mlp_head"):
                        self.assertIn("serialized_kb", entry)
                        self.assertGreater(entry["serialized_kb"], 0.0)
                    if mname == "temperature_calibrated":
                        self.assertIn("temperature", entry)
                        self.assertGreater(entry["temperature"], 0.0)


if __name__ == "__main__":
    unittest.main()
