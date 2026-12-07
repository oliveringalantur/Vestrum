#!/usr/bin/env python3
"""Test suite for the independent multi-affair benchmark.

Covers: original-gold integrity, blinded generation determinism and
separation, scorer key-commitment enforcement, and an end-to-end pipeline run
(generate -> harness -> validate -> score) with expected outcomes for the
current desk as-is.

Run from the repo root:
    python3 -m unittest discover -s evaluation/affairs/tests -v
"""
from __future__ import annotations

import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
AFFAIRS = ROOT / "evaluation" / "affairs"


def run(cmd: list[str], **kw) -> subprocess.CompletedProcess:
    return subprocess.run(cmd, cwd=ROOT, capture_output=True, text=True, **kw)


def sha256(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()


class GoldIntegrity(unittest.TestCase):
    def test_original_gold_and_snapshots_untouched(self):
        r = run(["sha256sum", "-c", "evaluation/affairs/gold-baseline.sha256"])
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_no_tracked_file_modified(self):
        # the benchmark is strictly additive: no tracked file may be modified
        # relative to HEAD (untracked additions are fine before the commit)
        r = run(["git", "diff", "HEAD", "--stat"])
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(r.stdout.strip(), "", f"tracked file modified: {r.stdout}")
        r = run(["git", "status", "--porcelain"])
        allowed = {"?? evaluation/affairs/", "?? core/src/bin/evaluate_affairs.rs"}
        for line in r.stdout.splitlines():
            self.assertIn(line, allowed, f"unexpected change: {line}")
        self.assertTrue((AFFAIRS / "generate.py").is_file())
        self.assertTrue((ROOT / "core/src/bin/evaluate_affairs.rs").is_file())


class Blinding(unittest.TestCase):
    def test_generation_is_deterministic(self):
        with tempfile.TemporaryDirectory() as td:
            a, b = Path(td) / "a", Path(td) / "b"
            for out in (a, b):
                r = run([sys.executable, "evaluation/affairs/generate.py", "--out", str(out)])
                self.assertEqual(r.returncode, 0, r.stderr)
            files_a = sorted(p.relative_to(a).as_posix() for p in a.rglob("*") if p.is_file())
            files_b = sorted(p.relative_to(b).as_posix() for p in b.rglob("*") if p.is_file())
            self.assertEqual(files_a, files_b)
            for rel in files_a:
                self.assertEqual(sha256(a / rel), sha256(b / rel), rel)

    def test_public_artifact_carries_no_labels(self):
        public = json.loads((AFFAIRS / "corpus" / "public.json").read_text())

        def walk(o):
            if isinstance(o, dict):
                for k, v in o.items():
                    self.assertNotIn(k, {"expect", "spans", "key", "labels", "gold"}, f"label leaked into public.json: {k}")
                    walk(v)
            elif isinstance(o, list):
                for v in o:
                    walk(v)

        walk(public)
        self.assertGreaterEqual(len(public["items"]), 30)

    def test_separation_of_artifacts(self):
        # harness never references the sealed key; scorer never imports the generator
        harness = (ROOT / "core/src/bin/evaluate_affairs.rs").read_text()
        self.assertNotIn("key.sealed", harness)
        scorer = (AFFAIRS / "score.py").read_text()
        self.assertNotIn("import generate", scorer)
        self.assertNotIn("generate.py", scorer)
        manifest = json.loads((AFFAIRS / "corpus" / "manifest.json").read_text())
        self.assertEqual(manifest["files"]["key.sealed.json"], sha256(AFFAIRS / "corpus" / "key.sealed.json"))
        self.assertEqual(manifest["files"]["public.json"], sha256(AFFAIRS / "corpus" / "public.json"))

    def test_scorer_refuses_tampered_key(self):
        with tempfile.TemporaryDirectory() as td:
            corpus = Path(td) / "corpus"
            shutil.copytree(AFFAIRS / "corpus", corpus)
            key = json.loads((corpus / "key.sealed.json").read_text())
            key["items"]["A-amount"]["expect"]["active"] = ["EUR 0,00"]
            (corpus / "key.sealed.json").write_text(json.dumps(key))
            r = run([sys.executable, "evaluation/affairs/score.py",
                     "--corpus", str(corpus), "--predictions", str(AFFAIRS / "results" / "predictions.json"),
                     "--out", str(Path(td) / "s.json")])
            self.assertEqual(r.returncode, 1, "tampered key must fail integrity")
            self.assertIn("key_hash_mismatch", r.stdout + json.dumps(json.loads((Path(td) / "s.json").read_text())["integrity"]))


class Pipeline(unittest.TestCase):
    """End-to-end: generate -> harness -> validate -> score, twice for determinism."""

    @classmethod
    def setUpClass(cls):
        cls.td = tempfile.TemporaryDirectory()
        td = Path(cls.td.name)
        cls.corpus = td / "corpus"
        r = run([sys.executable, "evaluation/affairs/generate.py", "--out", str(cls.corpus)])
        assert r.returncode == 0, r.stderr
        cls.preds = []
        for i in range(2):
            out = td / f"predictions{i}.json"
            r = run(["cargo", "run", "-q", "--release", "-p", "vestrum-core", "--bin", "evaluate_affairs",
                     "--", str(cls.corpus), str(out), "test-commit"])
            assert r.returncode == 0, r.stderr
            cls.preds.append(json.loads(out.read_text()))
        cls.val = run([sys.executable, "evaluation/affairs/validate_labels.py",
                       "--corpus", str(cls.corpus), "--predictions", str(td / "predictions0.json"),
                       "--out", str(td / "validation.json")])
        cls.scores_path = td / "scores.json"
        cls.score = run([sys.executable, "evaluation/affairs/score.py",
                         "--corpus", str(cls.corpus), "--predictions", str(td / "predictions0.json"),
                         "--out", str(cls.scores_path)])
        cls.scores = json.loads(cls.scores_path.read_text())

    @classmethod
    def tearDownClass(cls):
        cls.td.cleanup()

    def test_predictions_deterministic(self):
        a, b = self.preds
        for d in (a, b):
            d.pop("runtime", None)
        self.assertEqual(a, b)

    def test_validation_passes(self):
        self.assertEqual(self.val.returncode, 0, self.val.stdout + self.val.stderr)
        v = json.loads((Path(self.td.name) / "validation.json").read_text())
        self.assertTrue(v["ok"], v["checks"])

    def test_scoring_passes_integrity(self):
        self.assertEqual(self.score.returncode, 0, self.score.stdout + self.score.stderr)
        self.assertTrue(self.scores["integrity"]["ok"], self.scores["integrity"])

    def test_expected_measurements_for_current_desk(self):
        items = {r["id"]: r for r in self.scores["items"]}
        self.assertEqual(len(items), 36)
        # controls that must pass on current main
        for iid in ["A-change", "A-amount", "A-status", "B-deadline", "C-amount",
                    "D-amount", "D-deadline", "E-status", "D-unanswerable-payment",
                    "X-unanswerable-meals", "X-unanswerable-airport", "X-unreviewed-only",
                    "R-A-amount", "R-B-deposit", "R-C-fr-fee", "R-C-nl-status", "R-D-due",
                    "R-A-unreviewed", "R-X-crossfact-1", "R-X-crossfact-2", "R-X-unreviewed"]:
            self.assertEqual(items[iid]["outcome"], "pass", f"{iid}: {items[iid]['errors']}")
        # measured misses of the current desk as-is
        self.assertEqual(items["B-amount-stale"]["outcome"], "stale_value")
        self.assertEqual(items["A-negation"]["outcome"], "negation_missed")
        self.assertEqual(items["C-negation-fr"]["outcome"], "negation_missed")
        self.assertEqual(items["B-dispute"]["outcome"], "authority_missed")
        self.assertEqual(items["B-unfiled"]["outcome"], "coverage_miss")
        self.assertEqual(items["C-status-uncertain"]["outcome"], "coverage_miss")
        self.assertEqual(items["E-dispute"]["outcome"], "authority_unresolved")
        # no unreviewed leak, no ungrounded span anywhere
        types = set(self.scores["summary"]["errors_by_type"])
        self.assertNotIn("unreviewed_leak", types)
        self.assertNotIn("ungrounded_span", types)
        self.assertNotIn("false_assertion", types)
        self.assertNotIn("retrieval_false_positive", types)


if __name__ == "__main__":
    unittest.main()
