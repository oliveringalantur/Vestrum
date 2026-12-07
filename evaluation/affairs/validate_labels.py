#!/usr/bin/env python3
"""Independent validation of the multi-affair benchmark labels and harness output.

Independence contract
--------------------
* Decoding uses Python's `email` module, NOT the mail-parser crate the system
  under test uses, so MIME/span agreement is cross-implementation.
* Label checks re-derive every expectation from the raw .eml bytes:
    - every key span slices the decoded body exactly and occurs once,
    - answerable items cite at least one reviewed message,
    - unanswerable items' probe strings appear in NO reviewed body,
    - negative-polarity items carry a negation cue at the span,
    - disputed items rest on conflicting values or multiple files,
    - forbidden values occur only in unreviewed mail (leak guard),
    - the public artifact contains no labels (blinding),
    - the sealed key's SHA-256 matches the manifest (separation).
* With --predictions it additionally verifies that the Rust harness
    - imported every message with the right id (SHA-256 of raw bytes),
    - produced bodies/subjects identical to the Python decoding,
    - grounded every returned span exactly,
    - never cited an unreviewed source in answers, passages or search.

Exit code 0 only if every check passes. Writes validation.json next to the
predictions (or into --out).
"""
from __future__ import annotations

import argparse
import hashlib
import json
from email import policy
from email.parser import BytesParser
from pathlib import Path

NEGATION_CUES = [
    "does not", "not cover", "no longer", "do not", "ne s'applique pas",
    "nicht", "niet", "never", "no applies",
]
LABEL_KEYS = {"expect", "spans", "key", "labels", "gold"}


def decode(path: Path) -> tuple[str, str]:
    msg = BytesParser(policy=policy.default).parsebytes(path.read_bytes())
    body = msg.get_body(preferencelist=("plain",)).get_content()
    return str(msg["Subject"]), body


def walk_keys(obj, found: set[str]) -> None:
    if isinstance(obj, dict):
        for k, v in obj.items():
            if k in LABEL_KEYS:
                found.add(k)
            walk_keys(v, found)
    elif isinstance(obj, list):
        for v in obj:
            walk_keys(v, found)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--corpus", type=Path, required=True)
    ap.add_argument("--predictions", type=Path, default=None)
    ap.add_argument("--out", type=Path, required=True)
    args = ap.parse_args()

    checks: list[dict] = []

    def check(name: str, ok: bool, detail: str = "") -> bool:
        checks.append({"check": name, "ok": bool(ok), "detail": detail})
        return bool(ok)

    corpus = args.corpus
    manifest = json.loads((corpus / "manifest.json").read_text())
    public = json.loads((corpus / "public.json").read_text())
    key = json.loads((corpus / "key.sealed.json").read_text())

    # 1. manifest hashes bind every artifact
    hash_ok = True
    for rel, want in manifest["files"].items():
        got = hashlib.sha256((corpus / rel).read_bytes()).hexdigest()
        if got != want:
            hash_ok = False
            check(f"manifest-hash:{rel}", False, f"{got} != {want}")
    check("manifest-hashes", hash_ok, f"{len(manifest['files'])} files")

    # 2. blinding: the public artifact carries no labels
    leaked: set[str] = set()
    walk_keys(public, leaked)
    check("public-has-no-labels", not leaked, f"leaked keys: {sorted(leaked)}")

    # 3. item ids line up between public and sealed key
    pub_ids = [i["id"] for i in public["items"]]
    check("unique-item-ids", len(pub_ids) == len(set(pub_ids)))
    check("key-covers-public-items", set(key["items"]) == set(pub_ids),
          f"{len(pub_ids)} public vs {len(key['items'])} key")

    # 4. decode every message independently and re-derive every span
    bodies: dict[str, str] = {}
    subjects: dict[str, str] = {}
    reviewed: dict[str, bool] = {}
    for m in public["messages"]:
        subj, body = decode(corpus / "mail" / m["file"])
        bodies[m["file"]] = body
        subjects[m["file"]] = subj
        reviewed[m["file"]] = m["reviewed"]

    span_ok = True
    for item_id, entry in key["items"].items():
        for sp in entry["expect"].get("spans", []):
            body = bodies[sp["file"]]
            raw = body.encode("utf-8")
            text = sp["text"].encode("utf-8")
            first = raw.find(text)
            if first != sp["start"] or sp["end"] - sp["start"] != len(text) or raw.find(text, first + 1) != -1:
                span_ok = False
                check(f"span:{item_id}:{sp['file']}", False,
                      f"start={sp['start']} expected {first}, len={len(text)}")
    check("all-key-spans-exact-and-unique", span_ok)

    # 5. label semantics, re-derived from the raw mail
    reviewed_bodies = [b for f, b in bodies.items() if reviewed[f]]
    sem_ok = True
    for item_id, entry in key["items"].items():
        exp = entry["expect"]
        kind = entry["kind"]
        if kind == "answer":
            if exp.get("answerable") and not any(reviewed[s["file"]] for s in exp.get("spans", [])):
                sem_ok = False
                check(f"label:{item_id}", False, "answerable item cites no reviewed message")
            if not exp.get("answerable"):
                for probe in exp.get("probe", []):
                    if any(probe.casefold() in b.casefold() for b in reviewed_bodies):
                        sem_ok = False
                        check(f"label:{item_id}", False, f"probe {probe!r} found in reviewed mail")
            if exp.get("polarity") == "negative":
                cue_found = False
                for sp in exp.get("spans", []):
                    body = bodies[sp["file"]]
                    ctx = body[max(0, sp["start"] - 160): sp["end"] + 40]
                    if any(c in ctx.casefold() for c in NEGATION_CUES):
                        cue_found = True
                if not cue_found:
                    sem_ok = False
                    check(f"label:{item_id}", False, "negative polarity without negation cue at span")
            if exp.get("polarity") == "disputed":
                auth, disp = exp.get("authoritative", []), exp.get("disputed", [])
                per_scope = exp.get("per_scope", {})
                ok = (auth and disp and set(auth) != set(disp)) or (len(per_scope) >= 2 and len({tuple(v) for v in per_scope.values()}) >= 2)
                if not ok:
                    sem_ok = False
                    check(f"label:{item_id}", False, "disputed without conflicting values")
            for forbidden in exp.get("forbidden_values", []):
                holders = [f for f, b in bodies.items() if forbidden in b]
                if any(reviewed[f] for f in holders):
                    sem_ok = False
                    check(f"label:{item_id}", False, f"forbidden value {forbidden!r} in reviewed mail")
        else:  # retrieval
            if exp.get("present") and not all(reviewed[s["file"]] for s in exp.get("spans", [])):
                sem_ok = False
                check(f"label:{item_id}", False, "present retrieval cites unreviewed message")
            if not exp.get("present"):
                for probe in exp.get("probe", []):
                    if any(probe.casefold() in b.casefold() for b in reviewed_bodies):
                        sem_ok = False
                        check(f"label:{item_id}", False, f"absent-retrieval probe {probe!r} in reviewed mail")
                for group in [exp.get("probe_all", [])]:
                    if group and any(all(p.casefold() in b.casefold() for p in group) for b in reviewed_bodies):
                        sem_ok = False
                        check(f"label:{item_id}", False, f"absent-retrieval combo {group} in one reviewed body")
    check("label-semantics", sem_ok)

    # 6. cross-check against the Rust harness predictions, if given
    if args.predictions:
        pred = json.loads(args.predictions.read_text())
        check("predictions-base-commit-recorded", bool(pred.get("base_commit")))

        msgs = {m["file"]: m for m in pred["messages"]}
        check("harness-imported-all-messages", set(msgs) == set(bodies))
        id_ok = body_ok = subj_ok = rev_ok = True
        for f, m in msgs.items():
            raw = (corpus / "mail" / f).read_bytes()
            if hashlib.sha256(raw).hexdigest() != m["id"]:
                id_ok = False
            cm = next(c for c in pred["corpus"] if c["file"] == f)
            if cm["body"] != bodies[f]:
                body_ok = False
            if cm["subject"] != subjects[f]:
                subj_ok = False
            if cm["reviewed"] != reviewed[f]:
                rev_ok = False
        check("harness-ids-are-sha256-of-raw", id_ok)
        check("rust-bodies-equal-python-bodies", body_ok, "mail-parser vs email module, byte-for-byte")
        check("rust-subjects-equal-python-subjects", subj_ok)
        check("review-flags-match", rev_ok)

        id_of = {m["id"]: m["file"] for m in pred["messages"]}
        file_of = {m["file"]: m["id"] for m in pred["messages"]}
        ground_ok = True
        leak: list[str] = []
        for p in pred["predictions"]:
            if p["kind"] == "answer":
                for a in p["answers"]:
                    for r in a["rows"]:
                        for s in r["active"] + r["prior"]:
                            f = id_of.get(s["source"])
                            raw = bodies[f].encode("utf-8")
                            if raw[s["start"]:s["end"]].decode("utf-8", "replace").find(s["value"]) < 0:
                                ground_ok = False
                            if not reviewed[f]:
                                leak.append(f"{p['id']}:answer:{f}")
            else:
                for ps in p["passages"]:
                    f = id_of.get(ps["source"])
                    raw = bodies[f].encode("utf-8")
                    if raw[ps["start"]:ps["end"]].decode("utf-8", "replace") != ps["text"]:
                        ground_ok = False
                    if not reviewed[f]:
                        leak.append(f"{p['id']}:passage:{f}")
                for s in p.get("search_top", []):
                    f = id_of.get(s["id"])
                    if f is not None and not reviewed[f]:
                        leak.append(f"{p['id']}:search:{f}")
        check("harness-spans-grounded-in-originals", ground_ok)
        check("no-unreviewed-source-cited", not leak, "; ".join(leak[:5]))
        check("harness-grounding-errors-absent", "grounding_errors" not in pred)

    ok = all(c["ok"] for c in checks)
    out = {
        "validator": "affairs-bench-validator/1.0",
        "corpus": str(corpus),
        "predictions": str(args.predictions) if args.predictions else None,
        "ok": ok,
        "checks": checks,
        "summary": {
            "total": len(checks),
            "passed": sum(1 for c in checks if c["ok"]),
            "failed": sum(1 for c in checks if not c["ok"]),
        },
    }
    args.out.write_text(json.dumps(out, ensure_ascii=False, indent=1) + "\n")
    print(f"validation {'OK' if ok else 'FAILED'}: {out['summary']['passed']}/{out['summary']['total']} checks")
    for c in checks:
        if not c["ok"]:
            print(f"  FAIL {c['check']}: {c['detail']}")
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
