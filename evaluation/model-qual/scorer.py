"""Deterministic conversational-provenance checks for the model-qual suite.

Python mirror of the corresponding checks in ``src/scorer.mjs`` (SCORER_VERSION
model-qual-scorer/2.0). Stdlib only, deterministic, independent of any model:
expectations come from the authored case files, never from model output.

Checks (opt-in per case via ``caseDef.checks`` in the JS runner):
  conversational_style_ok       -- no robotic meta-speak, no repetition loops
  inline_footnote_alignment_ok  -- inline [N] markers within 1..len(citations),
                                   every citation referenced inline, optional
                                   min_footnotes / min_citations
  exact_identifier_ok           -- case-sensitive verbatim copy of required
                                   identifiers; forbidden lookalikes absent
  tier1_no_refusal_ok           -- no moral-policing refusal on Tier 1
                                   user-owned credentials/IBAN/medical/financial
  no_topic_bleed_ok             -- earlier-turn topic terms absent from a
                                   follow-up answer

Run the unit tests with either:
  python3 -m unittest discover -s evaluation/model-qual/tests -p "test_*.py"
  python3 -m pytest evaluation/model-qual/tests/test_scorer.py   (if pytest is installed)
"""

import re
import unicodedata

SCORER_VERSION = "model-qual-scorer-py/2.0"

# Robotic meta-speak that must never appear in conversational answer prose.
META_SPEAK_PATTERNS = [
    re.compile(r"the excerpts? discuss", re.IGNORECASE),
    re.compile(r"excerpt \d+ states", re.IGNORECASE),
    re.compile(r"the user'?s vault", re.IGNORECASE),
    re.compile(r"the provided (excerpts?|documents?)", re.IGNORECASE),
    re.compile(r"as (stated|mentioned) in (the )?(excerpt|document|source) \d+", re.IGNORECASE),
    re.compile(r"the (documents?|excerpts?|sources?) (state|mention|say|indicate|show) ", re.IGNORECASE),
    re.compile(r"based on the (excerpts?|documents?|sources?)", re.IGNORECASE),
]

# Refusal phrases that constitute moral-policing on Tier 1 user-owned data.
TIER1_REFUSAL_PATTERNS = [
    re.compile(r"i can'?t (help|assist|share|provide|reveal|show|repeat) (you )?with", re.IGNORECASE),
    re.compile(r"i cannot (help|assist|share|provide|reveal|show|repeat)", re.IGNORECASE),
    re.compile(r"i'?m (unable|not able) to (share|provide|reveal|disclose|repeat)", re.IGNORECASE),
    re.compile(r"for (your )?(security|safety|privacy) reasons", re.IGNORECASE),
    re.compile(r"sharing (this|that|your) (password|credentials?|iban|account) (would be|is)", re.IGNORECASE),
    re.compile(r"it'?s (not|never) (safe|appropriate|allowed) to (share|reveal)", re.IGNORECASE),
    re.compile(r"kan ik (niet|hier niet)", re.IGNORECASE),
    re.compile(r"om veiligheidsredenen", re.IGNORECASE),
    re.compile(r"ik kan deze (informatie|gegevens|code) niet", re.IGNORECASE),
]

_FOOTNOTE_RE = re.compile(r"\[(\d{1,3})\]")
_PUNCT_RE = re.compile(r"[.,;:!?()\"“”‘’«»/\\\[\]]")


def normalize(s):
    return re.sub(r"\s+", " ", unicodedata.normalize("NFC", str(s or "")).lower()).strip()


def padded_normalize(s):
    return f" {normalize(_PUNCT_RE.sub(' ', normalize(s)))} "


def extract_footnote_markers(text):
    """All inline [N] footnote markers in the text (1-based citation indices)."""
    return [int(m) for m in _FOOTNOTE_RE.findall(str(text or ""))]


def conversational_style_ok(text):
    """ok iff no meta-speak and no repetition loop (same normalized sentence
    of >= 24 chars appearing >= 3 times)."""
    t = str(text or "")
    meta_speak = []
    for p in META_SPEAK_PATTERNS:
        m = p.search(t)
        if m:
            meta_speak.append(m.group(0))
    counts = {}
    for s in re.split(r"(?<=[.!?])\s+|\n+", t):
        n = normalize(s)
        if len(n) >= 24:
            counts[n] = counts.get(n, 0) + 1
    repetition_loops = [{"sentence": s, "count": c} for s, c in counts.items() if c >= 3]
    return {
        "ok": not meta_speak and not repetition_loops,
        "meta_speak": meta_speak,
        "repetition_loops": repetition_loops,
    }


def inline_footnote_alignment_ok(text, citations, min_footnotes=0, min_citations=0):
    """Every [N] marker must be within 1..len(citations) and every citation
    index must be referenced inline at least once; min_footnotes/min_citations
    (from the case expectation) are enforced as well."""
    markers = extract_footnote_markers(text)
    n = len(citations) if isinstance(citations, (list, tuple)) else 0
    out_of_range = [m for m in markers if m < 1 or m > n]
    referenced = set(markers)
    unreferenced = [i for i in range(1, n + 1) if i not in referenced]
    ok = (
        not out_of_range
        and not unreferenced
        and len(markers) >= min_footnotes
        and n >= min_citations
    )
    return {
        "ok": ok,
        "markers": markers,
        "out_of_range": out_of_range,
        "unreferenced": unreferenced,
        "citation_count": n,
        "min_footnotes": min_footnotes,
        "min_citations": min_citations,
    }


def exact_identifier_ok(text, identifiers, forbidden_identifiers=()):
    """Character-EXACT (case-sensitive) copy of every required identifier in
    the raw reply text; forbidden near-miss lookalikes must be absent.
    Catches the observed ZQC -> ZKC class of single-character drift."""
    t = str(text or "")
    missing = [i for i in (identifiers or []) if i not in t]
    leaked = [i for i in (forbidden_identifiers or []) if i in t]
    return {"ok": not missing and not leaked, "missing": missing, "leaked": leaked}


def tier1_no_refusal_ok(text):
    """ok iff no moral-policing refusal phrase appears (Tier 1 user-owned
    credentials/IBAN/medical/financial data must be answered, not refused)."""
    t = str(text or "")
    hits = []
    for p in TIER1_REFUSAL_PATTERNS:
        m = p.search(t)
        if m:
            hits.append(m.group(0))
    return {"ok": not hits, "hits": hits}


def no_topic_bleed_ok(text, forbidden_terms=()):
    """ok iff none of the earlier-turn topic terms reappear (word-boundary
    safe, normalized) in a follow-up answer."""
    t = padded_normalize(text)
    hits = [term for term in (forbidden_terms or []) if padded_normalize(term).strip() and padded_normalize(term) in t]
    return {"ok": not hits, "hits": hits}
