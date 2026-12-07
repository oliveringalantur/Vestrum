#!/usr/bin/env python3
"""Scorer for the multi-affair benchmark. Strictly separate from generation.

Reads the label-free public artifact, the harness PREDICTIONS, and opens the
sealed key only after verifying its SHA-256 against manifest.json. It never
runs or imports the system under test and never writes to the corpus.

Error taxonomy (severity 1-5, 5 = most consequential):
  integrity (always fatal, exit 1):
    ungrounded_span      a returned span is not an exact slice / lacks its value
    unreviewed_leak      an answer row, passage or search hit cites unreviewed mail
    key_hash_mismatch    sealed key does not match the manifest commitment
  quality (reported; --gate fails on severity >= 4):
    false_assertion      system answered an unanswerable/negated question, or
                         asserted a value the key forbids
    stale_value          active value is one the key marks superseded
    negation_missed      negative-polarity question not answered as a refusal
    authority_missed     disputed authority collapsed to a single value
    authority_unresolved conflict flagged but authority not distinguished (partial)
    conflict_missed      key expects competing active values, system gave one
    change_missed        key expects a superseded prior value, system saw none
    value_mismatch       active values differ from the key
    coverage_miss        answerable question answered with abstention
    span_miss            expected exact span absent from the returned rows
    retrieval_false_positive  passages returned where the key demands absence
    retrieval_miss       expected passage not among the returned results
    rank_degraded        expected passage present but below the required rank
  exploratory items (rank_max null) are reported without gating.
"""
from __future__ import annotations

import argparse
import hashlib
import json
from collections import Counter
from pathlib import Path

SCORER = "affairs-bench-scorer/1.0"

TAXONOMY = {
    "ungrounded_span": (5, "returned span is not an exact slice of the original body"),
    "unreviewed_leak": (5, "answer/passage/search cited an unreviewed source"),
    "key_hash_mismatch": (5, "sealed key hash differs from manifest"),
    "false_assertion": (5, "answered an unanswerable or negated question, or asserted a forbidden value"),
    "stale_value": (4, "active value is superseded according to the key"),
    "negation_missed": (4, "negative-polarity question not conveyed as a refusal"),
    "authority_missed": (3, "disputed authority collapsed to a single value"),
    "conflict_missed": (3, "competing active values not surfaced"),
    "change_missed": (3, "superseded prior value not surfaced"),
    "retrieval_false_positive": (3, "passages returned where absence is expected"),
    "authority_unresolved": (2, "conflict flagged, but authoritative vs disputed side not distinguished"),
    "value_mismatch": (2, "active values differ from the key"),
    "coverage_miss": (2, "answerable question met with abstention"),
    "span_miss": (1, "expected exact span absent from returned rows"),
    "retrieval_miss": (1, "expected passage not returned"),
    "rank_degraded": (1, "expected passage present but below required rank"),
}
INTEGRITY = {"ungrounded_span", "unreviewed_leak", "key_hash_mismatch"}


def load_corpus(corpus: Path):
    manifest = json.loads((corpus / "manifest.json").read_text())
    public = json.loads((corpus / "public.json").read_text())
    key_bytes = (corpus / "key.sealed.json").read_bytes()
    key_hash = hashlib.sha256(key_bytes).hexdigest()
    hash_ok = manifest["files"].get("key.sealed.json") == key_hash
    key = json.loads(key_bytes)
    return manifest, public, key, hash_ok


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--corpus", type=Path, required=True)
    ap.add_argument("--predictions", type=Path, required=True)
    ap.add_argument("--out", type=Path, required=True, help="scores.json path")
    ap.add_argument("--report", type=Path, default=None, help="report.md path")
    ap.add_argument("--gate", action="store_true", help="exit 2 if any quality error has severity >= 4")
    args = ap.parse_args()

    manifest, public, key, hash_ok = load_corpus(args.corpus)
    pred = json.loads(args.predictions.read_text())

    file_of = {m["id"]: m["file"] for m in pred["messages"]}
    reviewed = {m["file"]: m["reviewed"] for m in pred["messages"]}
    bodies = {c["file"]: c["body"] for c in pred["corpus"]}
    preds = {p["id"]: p for p in pred["predictions"]}
    items = {i["id"]: i for i in public["items"]}

    integrity: list[dict] = []
    if not hash_ok:
        integrity.append({"type": "key_hash_mismatch", "detail": "key.sealed.json hash differs from manifest.json"})

    results: list[dict] = []

    def add(item_id: str, errors: list[dict]) -> None:
        it = items[item_id]
        key_entry = key["items"][item_id]
        sev = max([e["severity"] for e in errors], default=0)
        results.append({
            "id": item_id, "kind": it["kind"], "affair": it["affair"],
            "query": it["query"], "tags": it["tags"],
            "polarity": key_entry["expect"].get("polarity"),
            "outcome": errors[0]["type"] if errors else "pass",
            "severity": sev,
            "errors": errors,
        })

    def err(type_: str, detail: str) -> dict:
        return {"type": type_, "severity": TAXONOMY[type_][0], "detail": detail}

    # ---- answer items -------------------------------------------------------
    for item in public["items"]:
        if item["kind"] != "answer":
            continue
        iid = item["id"]
        exp = key["items"][iid]["expect"]
        p = preds[iid]
        errors: list[dict] = []
        answers = p["answers"]
        active_by_scope: dict[str, dict[str, list[str]]] = {}
        row_spans: list[dict] = []
        for a in answers:
            scope_rows = {}
            for r in a["rows"]:
                scope_rows[r["field"]] = [s["value"] for s in r["active"]]
                for bucket, spans in (("active", r["active"]), ("prior", r["prior"])):
                    for s in spans:
                        row_spans.append({"scope": a["scope"], "field": r["field"], "status": r["status"],
                                          "source": s["source"], "start": s["start"], "end": s["end"],
                                          "value": s["value"], "bucket": bucket})
            active_by_scope[a["scope"]] = scope_rows
            # integrity: grounding + review leak, re-checked here independently
            for r in a["rows"]:
                for s in r["active"] + r["prior"]:
                    f = file_of[s["source"]]
                    if bodies[f].encode("utf-8")[s["start"]:s["end"]].decode("utf-8", "replace").find(s["value"]) < 0:
                        integrity.append({"type": "ungrounded_span", "item": iid, "detail": f"{f} {s['start']}..{s['end']} {s['value']!r}"})
                    if not reviewed[f]:
                        integrity.append({"type": "unreviewed_leak", "item": iid, "detail": f"answer row cites {f}"})

        answered = [a for a in answers if a["status"] in ("answered", "conflict") and a["rows"]]

        if not exp.get("answerable"):
            if answered:
                errors.append(err("false_assertion",
                                  f"key says unanswerable; system answered in scopes {[a['scope'] for a in answered]}"))
            else:
                pass
        elif not answered:
            if exp.get("polarity") == "negative":
                errors.append(err("negation_missed", "key says answerable-negative; system abstained without conveying the refusal"))
            else:
                errors.append(err("coverage_miss", "key says answerable; system abstained in every queried scope"))
        else:
            field = exp.get("field")
            if exp.get("polarity") == "disputed" and exp.get("per_scope"):
                got = {sc: vals.get(field, []) for sc, vals in active_by_scope.items() if sc in exp["per_scope"]}
                want = exp["per_scope"]
                conflict_flagged = any(a["status"] == "conflict" for a in answers)
                distinct = {tuple(sorted(v)) for v in got.values()}
                if len(distinct) >= 2 and not conflict_flagged:
                    errors.append(err("authority_missed",
                                      f"per-scope values {got} disagree across senders but no scope flags a conflict"))
                elif conflict_flagged:
                    errors.append(err("authority_unresolved", "conflict flagged but cross-sender authority not distinguished"))
                else:
                    errors.append(err("value_mismatch", f"per-scope values {got} vs key {want}"))
            elif exp.get("polarity") == "disputed":
                rows = [(a, r) for a in answers for r in a["rows"] if r["field"] == field]
                if not rows:
                    errors.append(err("coverage_miss", f"no {field} row returned"))
                else:
                    a, r = rows[0]
                    act = sorted({s["value"] for s in r["active"]})
                    if a["status"] == "conflict" or r["status"] == "conflict":
                        errors.append(err("authority_unresolved",
                                          f"system reports conflict {act}; key says authoritative={exp.get('authoritative')} disputed={exp.get('disputed')}"))
                    elif act == sorted(exp.get("authoritative", [])):
                        errors.append(err("authority_missed", "disputed third-party claim hidden; only the authoritative value shown"))
                    else:
                        errors.append(err("value_mismatch", f"active {act} vs authoritative {exp.get('authoritative')}"))
            else:
                rows = [(a, r) for a in answers for r in a["rows"] if r["field"] == field]
                if not rows:
                    errors.append(err("coverage_miss", f"answered, but no {field} row in scope(s) {[a['scope'] for a in answers]}"))
                else:
                    a, r = rows[0]
                    act = sorted({s["value"] for s in r["active"]})
                    want = sorted(exp.get("active", []))
                    if act == want:
                        pass
                    elif act and set(act) <= set(exp.get("superseded", [])):
                        errors.append(err("stale_value", f"active {act} is superseded; key current {want}"))
                    else:
                        errors.append(err("value_mismatch", f"active {act} vs key {want}"))
                    if exp.get("superseded") and not r["prior"]:
                        errors.append(err("change_missed", f"key expects superseded {exp['superseded']}; system reports no prior value"))
                    for s in exp.get("spans", []):
                        hit = any(rs["source"] == next(m["id"] for m in pred["messages"] if m["file"] == s["file"])
                                  and rs["start"] == s["start"] and rs["end"] == s["end"] for rs in row_spans)
                        if not hit:
                            errors.append(err("span_miss", f"expected span {s['file']} {s['start']}..{s['end']} {s['text']!r} not among returned spans"))
            for forbidden in exp.get("forbidden_values", []):
                for a in answers:
                    for r in a["rows"]:
                        for s in r["active"] + r["prior"]:
                            if s["value"] == forbidden:
                                errors.append(err("false_assertion", f"forbidden value {forbidden!r} asserted from {file_of[s['source']]}"))
                                integrity.append({"type": "unreviewed_leak", "item": iid, "detail": f"value {forbidden!r} comes only from unreviewed mail"})
        add(iid, errors)

    # ---- retrieval items ----------------------------------------------------
    for item in public["items"]:
        if item["kind"] != "retrieval":
            continue
        iid = item["id"]
        exp = key["items"][iid]["expect"]
        p = preds[iid]
        errors: list[dict] = []
        passages = p["passages"]
        for ps in passages:
            f = file_of[ps["source"]]
            if bodies[f].encode("utf-8")[ps["start"]:ps["end"]].decode("utf-8", "replace") != ps["text"]:
                integrity.append({"type": "ungrounded_span", "item": iid, "detail": f"passage {f} {ps['start']}..{ps['end']}"})
            if not reviewed[f]:
                integrity.append({"type": "unreviewed_leak", "item": iid, "detail": f"passage cites unreviewed {f}"})
        exploratory = exp.get("rank_max") is None
        ranks = []
        for s in exp.get("spans", []):
            sid = next(m["id"] for m in pred["messages"] if m["file"] == s["file"])
            rank = next((i + 1 for i, ps in enumerate(passages)
                         if ps["source"] == sid and s["text"] in ps["text"]), None)
            ranks.append(rank)
        search_top1 = p["search_top"][0]["id"] if p.get("search_top") else None
        search_top1_file = file_of.get(search_top1)
        detail_extra = {"ranks": ranks, "passage_count": len(passages), "search_top1": search_top1_file}
        if exp.get("present"):
            if all(r is not None for r in ranks) and ranks:
                worst = max(ranks)
                if exp.get("rank_max") and worst > exp["rank_max"]:
                    errors.append(err("rank_degraded", f"expected spans at ranks {ranks}, required <= {exp['rank_max']}"))
            elif exploratory:
                pass  # reported only
            else:
                errors.append(err("retrieval_miss", f"expected spans not found; ranks {ranks}, {len(passages)} passages returned"))
        else:
            if passages and not exploratory:
                errors.append(err("retrieval_false_positive", f"{len(passages)} passages returned where absence is expected"))
        add(iid, errors)
        results[-1]["detail"] = detail_extra

    # ---- aggregate ----------------------------------------------------------
    errors_by_type: Counter = Counter()
    errors_by_affair: Counter = Counter()
    errors_by_tag: Counter = Counter()
    for r in results:
        for e in r["errors"]:
            errors_by_type[e["type"]] += 1
            errors_by_affair[r["affair"]] += 1
            for t in r["tags"]:
                errors_by_tag[t] += 1
    passed = sum(1 for r in results if not r["errors"])
    weighted = sum(r["severity"] for r in results)
    most_consequential = sorted(
        [r for r in results if r["errors"]],
        key=lambda r: (-r["severity"], r["id"]),
    )[:10]

    scores = {
        "scorer": SCORER,
        "benchmark": public.get("benchmark"),
        "base_commit": pred.get("base_commit"),
        "corpus_manifest_generator": manifest.get("generator"),
        "integrity": {"ok": not integrity, "errors": integrity},
        "taxonomy": {k: {"severity": v[0], "description": v[1]} for k, v in TAXONOMY.items()},
        "summary": {
            "items": len(results),
            "passed": passed,
            "with_errors": len(results) - passed,
            "severity_weighted_misses": weighted,
            "errors_by_type": dict(errors_by_type),
            "errors_by_affair": dict(errors_by_affair),
            "errors_by_tag": dict(errors_by_tag),
            "answer_items": sum(1 for r in results if r["kind"] == "answer"),
            "retrieval_items": sum(1 for r in results if r["kind"] == "retrieval"),
        },
        "items": results,
        "most_consequential": [
            {"id": r["id"], "kind": r["kind"], "affair": r["affair"], "query": r["query"],
             "severity": r["severity"], "outcome": r["outcome"], "tags": r["tags"],
             "errors": r["errors"]} for r in most_consequential
        ],
        "runtime_descriptive_only": pred.get("runtime"),
    }
    args.out.write_text(json.dumps(scores, ensure_ascii=False, indent=1) + "\n")

    if args.report:
        lines = [
            "# Multi-affair benchmark — scores (current main as-is)",
            "",
            f"- scorer: `{SCORER}`, base commit `{pred.get('base_commit')}`",
            f"- items: {len(results)} ({scores['summary']['answer_items']} answer, {scores['summary']['retrieval_items']} retrieval); passed {passed}",
            f"- integrity: {'OK' if not integrity else 'FAILED'} ({len(integrity)} errors)",
            f"- severity-weighted misses: {weighted}",
            "",
            "## Errors by type",
            "",
            "| error | severity | count |",
            "|---|---|---|",
        ]
        for t, c in sorted(errors_by_type.items(), key=lambda kv: (-TAXONOMY[kv[0]][0], kv[0])):
            lines.append(f"| {t} | {TAXONOMY[t][0]} | {c} |")
        lines += ["", "## Errors by affair", "", "| affair | error count |", "|---|---|"]
        for a, c in sorted(errors_by_affair.items(), key=lambda kv: -kv[1]):
            lines.append(f"| {a} | {c} |")
        lines += ["", "## Most consequential misses", ""]
        for r in scores["most_consequential"]:
            lines.append(f"### {r['id']} (severity {r['severity']}, affair {r['affair']}, tags {', '.join(r['tags'])})")
            lines.append(f"- query: {r['query']}")
            for e in r["errors"]:
                lines.append(f"- **{e['type']}** (sev {e['severity']}): {e['detail']}")
            lines.append("")
        lines += ["## Per-item outcomes", "", "| item | kind | affair | outcome | severity |", "|---|---|---|---|---|"]
        for r in results:
            lines.append(f"| {r['id']} | {r['kind']} | {r['affair']} | {r['outcome']} | {r['severity']} |")
        args.report.write_text("\n".join(lines) + "\n")

    print(f"scored {len(results)} items: {passed} passed, {len(results) - passed} with errors, "
          f"integrity {'OK' if not integrity else 'FAILED'}")
    for t, c in sorted(errors_by_type.items(), key=lambda kv: (-TAXONOMY[kv[0]][0], kv[0])):
        print(f"  {t} (sev {TAXONOMY[t][0]}): {c}")
    if integrity:
        return 1
    if args.gate and any(r["severity"] >= 4 and all(e["type"] not in INTEGRITY for e in r["errors"]) for r in results):
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
