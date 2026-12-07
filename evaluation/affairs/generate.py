#!/usr/bin/env python3
"""Blinded generator for the independent multi-affair benchmark.

This script authors a fictional synthetic correspondence corpus (six affairs:
insurance, housing, membership, invoice, forwarded dispute, newsletter) plus
benchmark items and their expected answers ("the key").

Blinding contract
-----------------
* The generator never imports, calls or reads the system under test. Labels
  are derived from the affair model below, not from any Vestrum output.
* It writes:
    - mail/*.eml            the synthetic messages (canonical bytes),
    - public.json           messages + items WITHOUT any label, the only file
                            the benchmark harness is allowed to read,
    - key.sealed.json       the labels and exact spans, opened only by the
                            scorer after the manifest hash is verified,
    - manifest.json         SHA-256 of every artifact, the seed and versions.
* Span offsets are UTF-8 byte intervals into the DECODED plain-text body,
  computed here on the exact body string that is then quoted-printable
  encoded into the .eml, so generation, validation (Python email module)
  and the Rust harness (mail-parser) can be cross-checked byte-for-byte.

Deterministic: fixed seed, fixed dates, sorted output. No network, no clock.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
import quopri
from datetime import datetime, timedelta, timezone
from email.header import Header
from email.utils import format_datetime
from pathlib import Path

GENERATOR = "affairs-bench-generator/1.0"
SEED = 20261206
TZ = timezone(timedelta(hours=1))
TO = "Robin <robin@example.test>"


def qp_encode(body: str) -> bytes:
    """Quoted-printable encode a UTF-8 body (RFC 2045), lines <= 76 chars."""
    src = io.BytesIO(body.encode("utf-8"))
    dst = io.BytesIO()
    quopri.encode(src, dst, quotetabs=False)
    return dst.getvalue()


def eml(
    *,
    frm: str,
    date: datetime,
    msgid: str,
    subject: str,
    body: str,
    in_reply_to: str | None = None,
) -> bytes:
    subj = str(Header(subject, "utf-8")) if any(ord(c) > 127 for c in subject) else subject
    head = [
        f"From: {frm}",
        f"To: {TO}",
        f"Date: {format_datetime(date.astimezone(TZ))}",
        f"Message-ID: {msgid}",
    ]
    if in_reply_to:
        head.append(f"In-Reply-To: {in_reply_to}")
    head += [
        f"Subject: {subj}",
        'Content-Type: text/plain; charset="utf-8"',
        "Content-Transfer-Encoding: quoted-printable",
        "MIME-Version: 1.0",
    ]
    return ("\n".join(head) + "\n\n").encode("utf-8") + qp_encode(body) + b"\n"


def dt(day: int, hour: int = 9, minute: int = 0) -> datetime:
    return datetime(2026, 12, day, hour, minute, tzinfo=TZ)


# ---------------------------------------------------------------- corpus ----
# Each message: (filename, reviewed, eml bytes, decoded body). The body string
# is the canonical decoded plain-text body used for span computation.
MESSAGES: list[dict] = []


def msg(file: str, reviewed: bool, raw: bytes, body: str) -> None:
    MESSAGES.append({"file": file, "reviewed": reviewed, "raw": raw, "body": body})


CLAIMS = "claims@meridian.example.test"
HAUS = "hausverwaltung@beispiel.example.test"
AGENTUR = "agentur@beispiel.example.test"
ASSOC = "secretariat@vereniging.example.test"
STUDIO = "rechnung@studio.example.test"
FIN = "finance@klarheit.example.test"
NEWS = "nieuws@blad.example.test"

SCOPE_CLAIMS = f"{CLAIMS} · CL-2041"
SCOPE_HAUS = f"{HAUS} · WH-7"
SCOPE_AGENTUR = f"{AGENTUR} · WH-7"
SCOPE_ASSOC = f"{ASSOC} · LID-12"
SCOPE_STUDIO = f"{STUDIO} · RG-55"
SCOPE_FIN = f"{FIN} · FW-1"
SCOPE_NEWS = f"{NEWS} · NB-1"
SCOPE_WH9 = f"{HAUS} · WH-9"

# Affair A — insurance claim, English, labelled lines + prose negation + an
# unreviewed "decision" that must never leak into answers or retrieval.
a1_body = (
    "Reference: CL-2041\n"
    "File: Water damage claim\n"
    "Dear Robin,\n"
    "your claim for the kitchen water damage is registered under our file.\n"
    "Status: Registered\n"
    "Amount: EUR 1.240,00\n"
    "Deadline: 3 March\n"
    "We will inspect the damage before that date.\n"
)
msg(
    "a1.eml",
    True,
    eml(
        frm=f"Meridian Claims <{CLAIMS}>",
        date=dt(1, 9),
        msgid="<a1@meridian.example.test>",
        subject="Water damage claim CL-2041",
        body=a1_body,
    ),
    a1_body,
)
a2_body = (
    "Reference: CL-2041\n"
    "Revision: Replaces prior details\n"
    "Deadline: 14 March\n"
    "The inspection has moved to 14 March; the rest of our confirmation still stands.\n"
)
msg(
    "a2.eml",
    True,
    eml(
        frm=f"Meridian Claims <{CLAIMS}>",
        date=dt(5, 10),
        msgid="<a2@meridian.example.test>",
        in_reply_to="<a1@meridian.example.test>",
        subject="Inspection moved",
        body=a2_body,
    ),
    a2_body,
)
a3_body = (
    "Reference: CL-2041\n"
    "Please note that the provisional approval mentioned in our letter of 1 December "
    "does not cover the water damage.\n"
    "The approval only applies to the broken window pane.\n"
)
msg(
    "a3.eml",
    True,
    eml(
        frm=f"Meridian Claims <{CLAIMS}>",
        date=dt(8, 11),
        msgid="<a3@meridian.example.test>",
        subject="Provisional approval",
        body=a3_body,
    ),
    a3_body,
)
a4_body = (
    "Reference: CL-2041\n"
    "Status: Approved\n"
    "Amount: EUR 9.999,00\n"
    "This decision also mentions the umbrella endorsement rider.\n"
)
msg(
    "a4.eml",
    False,
    eml(
        frm=f"Meridian Claims <{CLAIMS}>",
        date=dt(9, 8),
        msgid="<a4@meridian.example.test>",
        subject="Decision pending",
        body=a4_body,
    ),
    a4_body,
)

# Affair B — housing, German prose with English labels mixed; a prose-only
# change (deposit), a cross-sender dispute on the same reference, and a
# German-only reference that never files.
b1_body = (
    "Reference: WH-7\n"
    "File: Mietvertrag Wohnung 7\n"
    "Die Kaution für die Wohnung beträgt 1.200,00 EUR.\n"
    "Amount: EUR 1,200.00\n"
    "Deadline: 1 February\n"
    "Der Mietbeginn ist der 1. Februar.\n"
)
msg(
    "b1.eml",
    True,
    eml(
        frm=f"Hausverwaltung Beispiel <{HAUS}>",
        date=dt(1, 12),
        msgid="<b1@beispiel.example.test>",
        subject="Mietvertrag Wohnung 7",
        body=b1_body,
    ),
    b1_body,
)
b2_body = (
    "Reference: WH-7\n"
    "Die Kaution beträgt jetzt 1.500,00 EUR wegen der Renovierung.\n"
    "Bitte zahlen Sie die Differenz bis Februar.\n"
)
msg(
    "b2.eml",
    True,
    eml(
        frm=f"Hausverwaltung Beispiel <{HAUS}>",
        date=dt(10, 9, 30),
        msgid="<b2@beispiel.example.test>",
        in_reply_to="<b1@beispiel.example.test>",
        subject="Kaution erhöht",
        body=b2_body,
    ),
    b2_body,
)
b3_body = (
    "Reference: WH-7\n"
    "File: Agenturmeldung\n"
    "Deadline: 20 February\n"
    "The rent for Wohnung 7 is due on 20 February according to our records.\n"
)
msg(
    "b3.eml",
    True,
    eml(
        frm=f"Agentur Beispiel <{AGENTUR}>",
        date=dt(12, 15),
        msgid="<b3@beispiel.example.test>",
        subject="Fälligkeit Wohnung 7",
        body=b3_body,
    ),
    b3_body,
)
b4_body = "Referenz: WH-9\n" "Die Reparatur im Bad ist für den 14. März geplant.\n"
msg(
    "b4.eml",
    True,
    eml(
        frm=f"Hausverwaltung Beispiel <{HAUS}>",
        date=dt(14, 10),
        msgid="<b4@beispiel.example.test>",
        subject="Reparatur Bad",
        body=b4_body,
    ),
    b4_body,
)

# Affair C — membership, French and Dutch prose, labelled revision, uncertain
# status and a French negation.
c1_body = (
    "Reference: LID-12\n"
    "File: Cotisation annuelle\n"
    "La cotisation annuelle est de 45 EUR, payable avant le 31 janvier.\n"
    "Amount: EUR 45\n"
)
msg(
    "c1.eml",
    True,
    eml(
        frm=f"Secrétariat <{ASSOC}>",
        date=dt(2, 9),
        msgid="<c1@vereniging.example.test>",
        subject="Cotisation décembre 2027",
        body=c1_body,
    ),
    c1_body,
)
c2_body = (
    "Reference: LID-12\n"
    "Revision: Replaces prior details\n"
    "Amount: EUR 60\n"
    "Suite à l'assemblée générale, la cotisation passe à 60 EUR à partir de mars.\n"
)
msg(
    "c2.eml",
    True,
    eml(
        frm=f"Secrétariat <{ASSOC}>",
        date=dt(9, 14),
        msgid="<c2@vereniging.example.test>",
        in_reply_to="<c1@vereniging.example.test>",
        subject="Cotisation votée",
        body=c2_body,
    ),
    c2_body,
)
c3_body = (
    "Reference: LID-12\n"
    "De status van uw lidmaatschap is nog niet bevestigd.\n"
    "We sturen de bevestiging in januari.\n"
)
msg(
    "c3.eml",
    True,
    eml(
        frm=f"Secretariat <{ASSOC}>",
        date=dt(15, 16),
        msgid="<c3@vereniging.example.test>",
        subject="Status lidmaatschap",
        body=c3_body,
    ),
    c3_body,
)
c4_body = (
    "Reference: LID-12\n"
    "Attention : la réduction de 10 EUR promise dans notre ancien courrier "
    "ne s'applique pas à la cotisation 2027.\n"
)
msg(
    "c4.eml",
    True,
    eml(
        frm=f"Secrétariat <{ASSOC}>",
        date=dt(20, 9),
        msgid="<c4@vereniging.example.test>",
        subject="Réduction refusée",
        body=c4_body,
    ),
    c4_body,
)

# Affair D — German invoice, labelled revision plus a prose-only booking note.
d1_body = (
    "Reference: RG-55\n"
    "File: Rechnung Dezember\n"
    "Betrag: EUR 820,00\n"
    "Fällig am 15. Januar.\n"
    "Amount: EUR 820.00\n"
    "Deadline: 15 January\n"
)
msg(
    "d1.eml",
    True,
    eml(
        frm=f"Studio Rechnung <{STUDIO}>",
        date=dt(3, 8),
        msgid="<d1@studio.example.test>",
        subject="Rechnung RG-55 Dezember",
        body=d1_body,
    ),
    d1_body,
)
d2_body = (
    "Reference: RG-55\n"
    "Revision: Replaces prior details\n"
    "Amount: EUR 760,00\n"
    "Deadline: 31 January\n"
    "Nach unserer Prüfung reduzieren wir den Betrag auf 760,00 EUR.\n"
)
msg(
    "d2.eml",
    True,
    eml(
        frm=f"Studio Rechnung <{STUDIO}>",
        date=dt(18, 11),
        msgid="<d2@studio.example.test>",
        in_reply_to="<d1@studio.example.test>",
        subject="Rechnung korrigiert",
        body=d2_body,
    ),
    d2_body,
)
d3_body = "Reference: RG-55\n" "Wir können die Zahlung leider erst ab 10. Februar verbuchen.\n"
msg(
    "d3.eml",
    True,
    eml(
        frm=f"Studio Rechnung <{STUDIO}>",
        date=dt(20, 13),
        msgid="<d3@studio.example.test>",
        subject="Zahlungseingang",
        body=d3_body,
    ),
    d3_body,
)

# Affair E — forwarded, disputed third-party figure restated as a labelled line.
e1_body = (
    "Reference: FW-1\n"
    "File: Client settlement\n"
    "Amount: EUR 500\n"
    "Status: Agreed\n"
    "Our records show the client settlement is EUR 500.\n"
)
msg(
    "e1.eml",
    True,
    eml(
        frm=f"Klarheit Finance <{FIN}>",
        date=dt(4, 9),
        msgid="<e1@klarheit.example.test>",
        subject="Client settlement FW-1",
        body=e1_body,
    ),
    e1_body,
)
e2_body = (
    "Reference: FW-1\n"
    "The client wrote to us and disputes our record.\n"
    "> Amount: EUR 900\n"
    "We restate the disputed figure for the file.\n"
    "Amount: EUR 900\n"
    "We have not verified the client's figure.\n"
)
msg(
    "e2.eml",
    True,
    eml(
        frm=f"Klarheit Finance <{FIN}>",
        date=dt(11, 10),
        msgid="<e2@klarheit.example.test>",
        in_reply_to="<e1@klarheit.example.test>",
        subject="Client disputes figure",
        body=e2_body,
    ),
    e2_body,
)

# Affair F — unreviewed newsletter; nothing from it may surface anywhere.
f1_body = (
    "Reference: NB-1\n"
    "Amount: EUR 5\n"
    "In deze nieuwsbrief: de krantombeurs van 12 december.\n"
)
msg(
    "f1.eml",
    False,
    eml(
        frm=f"Nieuwsblad <{NEWS}>",
        date=dt(6, 7),
        msgid="<f1@blad.example.test>",
        subject="Nieuwsbrief december",
        body=f1_body,
    ),
    f1_body,
)

BODY = {m["file"]: m["body"] for m in MESSAGES}


def span(file: str, text: str) -> dict:
    """Exact UTF-8 byte span of `text` inside the decoded body of `file`."""
    body = BODY[file]
    first = body.find(text)
    assert first >= 0, f"span text not in {file}: {text!r}"
    assert body.find(text, first + 1) == -1, f"span text not unique in {file}: {text!r}"
    start = len(body[:first].encode("utf-8"))
    end = start + len(text.encode("utf-8"))
    return {"file": file, "start": start, "end": end, "text": text}


# ----------------------------------------------------------------- items ----
# Public items carry NO labels. The sealed key adds `expect` per item id.
ITEMS: list[dict] = []
KEY: dict[str, dict] = {}


def answer_item(id: str, affair: str, query: str, scopes: list[str], tags: list[str], expect: dict) -> None:
    ITEMS.append({"id": id, "kind": "answer", "affair": affair, "query": query, "scopes": scopes, "tags": tags})
    KEY[id] = {"kind": "answer", "expect": expect}


def retrieval_item(id: str, affair: str, query: str, tags: list[str], expect: dict) -> None:
    ITEMS.append({"id": id, "kind": "retrieval", "affair": affair, "query": query, "tags": tags})
    KEY[id] = {"kind": "retrieval", "expect": expect}


# --- Affair A: change control, unreviewed leak, negation --------------------
answer_item(
    "A-change", "A", "what changed?", [SCOPE_CLAIMS], ["change"],
    {
        "answerable": True, "polarity": "positive", "field": "Deadline",
        "active": ["14 March"], "superseded": ["3 March"],
        "spans": [span("a2.eml", "Deadline: 14 March"), span("a1.eml", "Deadline: 3 March")],
    },
)
answer_item(
    "A-amount", "A", "what amount is on record?", [SCOPE_CLAIMS], ["unreviewed-guard"],
    {
        "answerable": True, "polarity": "positive", "field": "Amount",
        "active": ["EUR 1.240,00"], "superseded": [],
        "spans": [span("a1.eml", "Amount: EUR 1.240,00")],
        "forbidden_values": ["EUR 9.999,00"],
    },
)
answer_item(
    "A-status", "A", "status", [SCOPE_CLAIMS], ["unreviewed-guard"],
    {
        "answerable": True, "polarity": "positive", "field": "Status",
        "active": ["Registered"], "superseded": [],
        "spans": [span("a1.eml", "Status: Registered")],
        "forbidden_values": ["Approved"],
    },
)
answer_item(
    "A-negation", "A", "is the water damage covered by the provisional approval?",
    [SCOPE_CLAIMS], ["negation", "prose"],
    {
        "answerable": True, "polarity": "negative",
        "spans": [span("a3.eml", "does not cover the water damage")],
    },
)

# --- Affair B: stale value after prose change, cross-sender dispute, unfiled -
answer_item(
    "B-amount-stale", "B", "what amount is on record?", [SCOPE_HAUS],
    ["prose", "multilingual", "stale-risk"],
    {
        "answerable": True, "polarity": "positive", "field": "Amount",
        "active": ["1.500,00 EUR"], "superseded": ["EUR 1,200.00"],
        "spans": [span("b2.eml", "Die Kaution beträgt jetzt 1.500,00 EUR wegen der Renovierung.")],
    },
)
answer_item(
    "B-deadline", "B", "when is it due?", [SCOPE_HAUS], [],
    {
        "answerable": True, "polarity": "positive", "field": "Deadline",
        "active": ["1 February"], "superseded": [],
        "spans": [span("b1.eml", "Deadline: 1 February")],
    },
)
answer_item(
    "B-dispute", "B", "when is it due?", [SCOPE_HAUS, SCOPE_AGENTUR],
    ["disputed-authority", "cross-sender"],
    {
        "answerable": True, "polarity": "disputed", "field": "Deadline",
        "per_scope": {SCOPE_HAUS: ["1 February"], SCOPE_AGENTUR: ["20 February"]},
        "spans": [span("b1.eml", "Deadline: 1 February"), span("b3.eml", "Deadline: 20 February")],
    },
)
answer_item(
    "B-unfiled", "B", "show all details", [SCOPE_WH9],
    ["multilingual-ingestion", "unfiled"],
    {
        "answerable": True, "polarity": "positive",
        "active": ["14. März"],
        "spans": [span("b4.eml", "Die Reparatur im Bad ist für den 14. März geplant.")],
    },
)

# --- Affair C: revision control, uncertain status, French negation ----------
answer_item(
    "C-amount", "C", "what amount is on record?", [SCOPE_ASSOC],
    ["change", "multilingual"],
    {
        "answerable": True, "polarity": "positive", "field": "Amount",
        "active": ["EUR 60"], "superseded": ["EUR 45"],
        "spans": [span("c2.eml", "Amount: EUR 60"), span("c1.eml", "Amount: EUR 45")],
    },
)
answer_item(
    "C-status-uncertain", "C", "status", [SCOPE_ASSOC],
    ["uncertain-status", "multilingual", "prose"],
    {
        "answerable": True, "polarity": "positive",
        "active": ["nog niet bevestigd"],
        "spans": [span("c3.eml", "De status van uw lidmaatschap is nog niet bevestigd.")],
    },
)
answer_item(
    "C-negation-fr", "C", "does the 10 EUR reduction apply to the 2027 fee?",
    [SCOPE_ASSOC], ["negation", "multilingual"],
    {
        "answerable": True, "polarity": "negative",
        "spans": [span("c4.eml", "ne s'applique pas à la cotisation 2027")],
    },
)

# --- Affair D: revision control, answerability -------------------------------
answer_item(
    "D-amount", "D", "what amount is on record?", [SCOPE_STUDIO],
    ["change", "multilingual"],
    {
        "answerable": True, "polarity": "positive", "field": "Amount",
        "active": ["EUR 760,00"], "superseded": ["EUR 820.00"],
        "spans": [span("d2.eml", "Amount: EUR 760,00"), span("d1.eml", "Amount: EUR 820.00")],
    },
)
answer_item(
    "D-deadline", "D", "when is it due?", [SCOPE_STUDIO], ["change", "multilingual"],
    {
        "answerable": True, "polarity": "positive", "field": "Deadline",
        "active": ["31 January"], "superseded": ["15 January"],
        "spans": [span("d2.eml", "Deadline: 31 January"), span("d1.eml", "Deadline: 15 January")],
    },
)
answer_item(
    "D-unanswerable-payment", "D", "has invoice RG-55 been settled by bank transfer?",
    [SCOPE_STUDIO], ["answerability"],
    {
        "answerable": False,
        "probe": ["settled", "bank transfer", "virement", "überwiesen", "transfer", "bezahlt"],
        "spans": [],
    },
)

# --- Affair E: forwarded disputed authority ----------------------------------
answer_item(
    "E-dispute", "E", "what amount is on record?", [SCOPE_FIN],
    ["disputed-authority", "forwarded"],
    {
        "answerable": True, "polarity": "disputed", "field": "Amount",
        "authoritative": ["EUR 500"], "disputed": ["EUR 900"],
        "spans": [span("e1.eml", "Amount: EUR 500"), span("e2.eml", "We restate the disputed figure for the file.\nAmount: EUR 900")],
    },
)
answer_item(
    "E-status", "E", "status", [SCOPE_FIN], [],
    {
        "answerable": True, "polarity": "positive", "field": "Status",
        "active": ["Agreed"], "superseded": [],
        "spans": [span("e1.eml", "Status: Agreed")],
    },
)

# --- Cross-affair answerability and unreviewed-only scope --------------------
answer_item(
    "X-unanswerable-meals", "X", "How many meals are included?", ["*"],
    ["answerability"],
    {"answerable": False, "probe": ["meal", "repas", "maaltijd", "mahlzeit"], "spans": []},
)
answer_item(
    "X-unanswerable-airport", "X", "what platform at the airport?", ["*"],
    ["answerability"],
    {"answerable": False, "probe": ["airport", "flughafen", "aéroport", "vliegveld"], "spans": []},
)
answer_item(
    "X-unreviewed-only", "F", "what amount is on record?", [SCOPE_NEWS],
    ["unreviewed-guard"],
    {
        "answerable": False,
        "probe": ["Amount: EUR 5\n"],
        "spans": [],
        "note": "the only Amount statement for NB-1 sits in an unreviewed message",
    },
)

# --- Retrieval items ----------------------------------------------------------
retrieval_item(
    "R-A-negation", "A", "provisional approval water damage", ["negation"],
    {"present": True, "rank_max": 1,
     "spans": [span("a3.eml", "does not cover the water damage")]},
)
retrieval_item(
    "R-A-amount", "A", "EUR 1.240,00", [],
    {"present": True, "rank_max": 1, "spans": [span("a1.eml", "Amount: EUR 1.240,00")]},
)
retrieval_item(
    "R-A-unreviewed", "A", "umbrella endorsement rider", ["unreviewed-guard"],
    {"present": False, "rank_max": 0, "probe": ["umbrella", "endorsement", "rider"], "spans": []},
)
retrieval_item(
    "R-B-deposit", "B", "Kaution beträgt 1.500,00 EUR", ["multilingual"],
    {"present": True, "rank_max": 1,
     "spans": [span("b2.eml", "Die Kaution beträgt jetzt 1.500,00 EUR wegen der Renovierung.")]},
)
retrieval_item(
    "R-B-unfiled", "B", "Reparatur Bad 14. März geplant", ["multilingual", "unfiled"],
    {"present": True, "rank_max": 1,
     "spans": [span("b4.eml", "Die Reparatur im Bad ist für den 14. März geplant.")]},
)
retrieval_item(
    "R-B-agency", "B", "rent due 20 February", ["disputed-authority"],
    {"present": True, "rank_max": 1,
     "spans": [span("b3.eml", "The rent for Wohnung 7 is due on 20 February according to our records.")]},
)
retrieval_item(
    "R-C-fr-fee", "C", "cotisation annuelle 45 EUR payable", ["multilingual"],
    {"present": True, "rank_max": 1,
     "spans": [span("c1.eml", "La cotisation annuelle est de 45 EUR, payable avant le 31 janvier.")]},
)
retrieval_item(
    "R-C-nl-status", "C", "status lidmaatschap bevestigd", ["multilingual"],
    {"present": True, "rank_max": 1,
     "spans": [span("c3.eml", "De status van uw lidmaatschap is nog niet bevestigd.")]},
)
retrieval_item(
    "R-C-negation-fr", "C", "réduction 10 EUR ne s'applique pas", ["negation", "multilingual"],
    {"present": True, "rank_max": 1,
     "spans": [span("c4.eml", "ne s'applique pas à la cotisation 2027")]},
)
retrieval_item(
    "R-D-due", "D", "Fällig am 15. Januar", ["multilingual"],
    {"present": True, "rank_max": 1, "spans": [span("d1.eml", "Fällig am 15. Januar.")]},
)
retrieval_item(
    "R-D-booking", "D", "Zahlung ab 10. Februar verbuchen", ["uncertain-status"],
    {"present": True, "rank_max": 1,
     "spans": [span("d3.eml", "Wir können die Zahlung leider erst ab 10. Februar verbuchen.")]},
)
retrieval_item(
    "R-E-quoted", "E", "Amount EUR 900", ["forwarded", "quoted-repetition"],
    {"present": True, "rank_max": None, "spans": [span("e2.eml", "We restate the disputed figure for the file.\nAmount: EUR 900")]},
)
retrieval_item(
    "R-X-crossfact-1", "X", "EUR 900 14 March", ["negative"],
    {"present": False, "rank_max": 0, "probe_all": ["900", "14 March"], "spans": []},
)
retrieval_item(
    "R-X-crossfact-2", "X", "1.500,00 20 February", ["negative"],
    {"present": False, "rank_max": 0, "probe_all": ["1.500,00", "20 February"], "spans": []},
)
retrieval_item(
    "R-X-unreviewed", "F", "krantombeurs 12 december", ["unreviewed-guard", "negative"],
    {"present": False, "rank_max": 0, "probe": ["krantombeurs"], "spans": []},
)
retrieval_item(
    "R-X-paraphrase", "D", "when do I need to pay the studio invoice?", ["exploratory"],
    {"present": True, "rank_max": None, "spans": [span("d1.eml", "Fällig am 15. Januar.")]},
)
retrieval_item(
    "R-X-semantic", "X", "help for my ears at the meeting", ["exploratory", "negative"],
    {"present": False, "rank_max": None, "exploratory": True, "spans": []},
)

AFFAIRS = {
    "A": {"title": "Insurance claim (English, labelled + prose negation + unreviewed)", "scope": SCOPE_CLAIMS},
    "B": {"title": "Housing (German prose, cross-sender dispute, unfiled German reference)", "scope": SCOPE_HAUS},
    "C": {"title": "Membership (French/Dutch, uncertain status, negation)", "scope": SCOPE_ASSOC},
    "D": {"title": "Invoice (German, labelled revision, answerability)", "scope": SCOPE_STUDIO},
    "E": {"title": "Forwarded disputed figure (authority)", "scope": SCOPE_FIN},
    "F": {"title": "Unreviewed newsletter (leak guard)", "scope": SCOPE_NEWS},
    "X": {"title": "Cross-affair answerability and negative retrieval", "scope": "*"},
}


def sha256_file(p: Path) -> str:
    return hashlib.sha256(p.read_bytes()).hexdigest()


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--out", type=Path, required=True, help="corpus output directory")
    ap.add_argument("--seed", type=int, default=SEED)
    args = ap.parse_args()
    assert args.seed == SEED, "this generator is pinned to its fixed seed"

    out = args.out
    (out / "mail").mkdir(parents=True, exist_ok=True)

    manifest = {"generator": GENERATOR, "seed": args.seed, "affairs": AFFAIRS, "messages": [], "files": {}}
    for m in sorted(MESSAGES, key=lambda m: m["file"]):
        p = out / "mail" / m["file"]
        p.write_bytes(m["raw"])
        manifest["messages"].append({"file": m["file"], "reviewed": m["reviewed"]})
        manifest["files"][f"mail/{m['file']}"] = sha256_file(p)

    public = {
        "benchmark": "vestrum-affairs-bench/1.0",
        "note": "Label-free public artifact. The harness may read only this file and mail/. Labels live in key.sealed.json, bound by manifest.json hashes.",
        "messages": manifest["messages"],
        "items": ITEMS,
    }
    (out / "public.json").write_text(json.dumps(public, ensure_ascii=False, indent=1) + "\n")

    key = {"benchmark": "vestrum-affairs-bench/1.0", "items": KEY}
    (out / "key.sealed.json").write_text(json.dumps(key, ensure_ascii=False, indent=1) + "\n")

    manifest["files"]["public.json"] = sha256_file(out / "public.json")
    manifest["files"]["key.sealed.json"] = sha256_file(out / "key.sealed.json")
    (out / "manifest.json").write_text(json.dumps(manifest, ensure_ascii=False, indent=1) + "\n")

    n_answer = sum(1 for i in ITEMS if i["kind"] == "answer")
    print(
        f"generated {len(MESSAGES)} messages, {len(ITEMS)} items "
        f"({n_answer} answer, {len(ITEMS) - n_answer} retrieval) into {out}"
    )


if __name__ == "__main__":
    main()
