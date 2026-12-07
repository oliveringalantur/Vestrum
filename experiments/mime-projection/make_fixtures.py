#!/usr/bin/env python3
"""Deterministic generator for the synthetic MIME fixtures used by
core/examples/probe_projection.rs. Writes original MIME bytes (CRLF line
endings) into ./fixtures. No external messages; all content is fictional
and uses the reserved .invalid TLD (RFC 2606).

Run:  python3 experiments/mime-projection/make_fixtures.py
"""
import base64
import os
import quopri

HERE = os.path.dirname(os.path.abspath(__file__))
FIX = os.path.join(HERE, "fixtures")

CRLF = "\r\n"


def qp(text: str) -> str:
    """Quoted-printable encode exactly like a mail client would (soft breaks)."""
    return quopri.encodestring(text.encode("utf-8")).decode("ascii").replace("\n", CRLF)


FIXTURES = {}

# 1. HTML-only message, quoted-printable UTF-8. The human-visible receipt
#    lines are interleaved with style/script/head/comment/preheader content.
HTML_ONLY_BODY = """<html>
<head>
<title>Hidden title text</title>
<style>body { color: red; } .secret-style { display: none; }</style>
<script>var tracker = "SCRIPT_MARKER_7f3a";</script>
</head>
<body>
<!-- COMMENT_MARKER_51bc do not show -->
<div style="display:none;font-size:1px;color:#ffffff">PREHEADER_MARKER_90e2 hidden preview text</div>
<p>Your booking reference is HT-4421.</p>
<p>Your revised departure is 08:45 CET &amp; on time.</p>
<p>Please board at platform 9 &#8212; pier side.</p>
<div>Amount: 129,00&nbsp;&euro;</div>
</body>
</html>
"""
FIXTURES["01-html-only-qp.eml"] = (
    "From: Harbour Desk <harbour@example.invalid>" + CRLF
    + "To: Robin <robin@example.invalid>" + CRLF
    + "Date: Wed, 03 Dec 2026 10:00:00 +0100" + CRLF
    + "Message-ID: <html-only@example.invalid>" + CRLF
    + "Subject: Harbour receipt" + CRLF
    + "MIME-Version: 1.0" + CRLF
    + 'Content-Type: text/html; charset="utf-8"' + CRLF
    + "Content-Transfer-Encoding: quoted-printable" + CRLF
    + CRLF
    + qp(HTML_ONLY_BODY)
)

# 2. multipart/alternative: canonical text/plain plus a text/html rendering
#    that carries extra marketing/preheader/script text.
ALT_TEXT = (
    "Your booking reference is AL-7788." + CRLF
    + "Your revised departure is 11:20 CET." + CRLF
    + "Please board at platform 2." + CRLF
)
ALT_HTML = """<html><head><style>.x{display:none}</style>
<script>var altScript = "ALT_SCRIPT_MARKER_c41d";</script></head>
<body>
<div style="display:none">ALT_PREHEADER_MARKER_1b0f marketing blurb</div>
<p>Your booking reference is AL-7788.</p>
<p>Your revised departure is 11:20 CET.</p>
<p>Please board at platform 2.</p>
<p>Upgrade your cabin today! ALT_MARKETING_MARKER_66aa</p>
</body></html>
"""
FIXTURES["02-alternative-text-html.eml"] = (
    "From: City Line <booking@example.invalid>" + CRLF
    + "To: Robin <robin@example.invalid>" + CRLF
    + "Date: Wed, 03 Dec 2026 11:00:00 +0100" + CRLF
    + "Message-ID: <alt@example.invalid>" + CRLF
    + "Subject: City line receipt" + CRLF
    + "MIME-Version: 1.0" + CRLF
    + 'Content-Type: multipart/alternative; boundary="alt-boundary-1"' + CRLF
    + CRLF
    + "--alt-boundary-1" + CRLF
    + 'Content-Type: text/plain; charset="utf-8"' + CRLF
    + "Content-Transfer-Encoding: 7bit" + CRLF
    + CRLF
    + ALT_TEXT
    + "--alt-boundary-1" + CRLF
    + 'Content-Type: text/html; charset="utf-8"' + CRLF
    + "Content-Transfer-Encoding: 7bit" + CRLF
    + CRLF
    + ALT_HTML.replace("\n", CRLF)
    + "--alt-boundary-1--" + CRLF
)

# 3. multipart/alternative containing ONLY text/html (fallback path pushes
#    the html part id into text_body inside mail-parser).
FIXTURES["03-alternative-html-only.eml"] = (
    "From: Solo Desk <solo@example.invalid>" + CRLF
    + "To: Robin <robin@example.invalid>" + CRLF
    + "Date: Wed, 03 Dec 2026 12:00:00 +0100" + CRLF
    + "Message-ID: <alt-html-only@example.invalid>" + CRLF
    + "Subject: Solo receipt" + CRLF
    + "MIME-Version: 1.0" + CRLF
    + 'Content-Type: multipart/alternative; boundary="alt-boundary-2"' + CRLF
    + CRLF
    + "--alt-boundary-2" + CRLF
    + 'Content-Type: text/html; charset="utf-8"' + CRLF
    + "Content-Transfer-Encoding: 7bit" + CRLF
    + CRLF
    + "<p>Your booking reference is SO-3310.</p><p>Departure: 06:05 CET.</p>" + CRLF
    + "--alt-boundary-2--" + CRLF
)

# 4. multipart/alternative with TWO text/plain parts (duplicate alternative):
#    the second carries a conflicting claim.
FIXTURES["04-alternative-duplicate-text.eml"] = (
    "From: Twin Desk <twin@example.invalid>" + CRLF
    + "To: Robin <robin@example.invalid>" + CRLF
    + "Date: Wed, 03 Dec 2026 13:00:00 +0100" + CRLF
    + "Message-ID: <dup@example.invalid>" + CRLF
    + "Subject: Duplicate alternative" + CRLF
    + "MIME-Version: 1.0" + CRLF
    + 'Content-Type: multipart/alternative; boundary="alt-boundary-3"' + CRLF
    + CRLF
    + "--alt-boundary-3" + CRLF
    + 'Content-Type: text/plain; charset="utf-8"' + CRLF
    + CRLF
    + "Your booking reference is DU-5501." + CRLF
    + "Departure: 09:00 CET." + CRLF
    + "--alt-boundary-3" + CRLF
    + 'Content-Type: text/plain; charset="utf-8"' + CRLF
    + CRLF
    + "Departure: 23:55 CET. DUP_ALT_MARKER_ff01" + CRLF
    + "--alt-boundary-3--" + CRLF
)

# 5. multipart/mixed: text/plain body plus a text/plain ATTACHMENT that
#    contains claim-like text (must not enter the body projection).
ATTACHMENT = (
    "ATTACHMENT_MARKER_2c9d notes" + CRLF
    + "Departure: 00:01 CET (attachment forgery)" + CRLF
)
FIXTURES["05-mixed-with-attachment.eml"] = (
    "From: Mixed Desk <mixed@example.invalid>" + CRLF
    + "To: Robin <robin@example.invalid>" + CRLF
    + "Date: Wed, 03 Dec 2026 14:00:00 +0100" + CRLF
    + "Message-ID: <mixed@example.invalid>" + CRLF
    + "Subject: Mixed with attachment" + CRLF
    + "MIME-Version: 1.0" + CRLF
    + 'Content-Type: multipart/mixed; boundary="mix-boundary-1"' + CRLF
    + CRLF
    + "--mix-boundary-1" + CRLF
    + 'Content-Type: text/plain; charset="utf-8"' + CRLF
    + CRLF
    + "Your booking reference is MX-6602." + CRLF
    + "Departure: 07:30 CET." + CRLF
    + "--mix-boundary-1" + CRLF
    + 'Content-Type: text/plain; charset="utf-8"; name="notes.txt"' + CRLF
    + 'Content-Disposition: attachment; filename="notes.txt"' + CRLF
    + CRLF
    + ATTACHMENT
    + "--mix-boundary-1--" + CRLF
)

# 6. text/plain body sent base64 (decoded text offsets differ from raw MIME
#    byte offsets -- the span/provenance case).
B64_BODY = (
    "Your booking reference is B64-1173.\r\n"
    "Your revised departure is 22:40 CET — Ümlaut ß.\r\n"
).encode("utf-8")
FIXTURES["06-base64-text.eml"] = (
    "From: Coded Desk <coded@example.invalid>" + CRLF
    + "To: Robin <robin@example.invalid>" + CRLF
    + "Date: Wed, 03 Dec 2026 15:00:00 +0100" + CRLF
    + "Message-ID: <b64@example.invalid>" + CRLF
    + "Subject: Base64 receipt" + CRLF
    + "MIME-Version: 1.0" + CRLF
    + 'Content-Type: text/plain; charset="utf-8"' + CRLF
    + "Content-Transfer-Encoding: base64" + CRLF
    + CRLF
    + base64.encodebytes(B64_BODY).decode("ascii").replace("\n", CRLF)
)

# 7. multipart/related: text/html body plus an inline image (cid reference).
#    The inline binary must not enter the text projection.
FIXTURES["07-related-inline-image.eml"] = (
    "From: Pic Desk <pic@example.invalid>" + CRLF
    + "To: Robin <robin@example.invalid>" + CRLF
    + "Date: Wed, 03 Dec 2026 16:00:00 +0100" + CRLF
    + "Message-ID: <related@example.invalid>" + CRLF
    + "Subject: Related inline" + CRLF
    + "MIME-Version: 1.0" + CRLF
    + 'Content-Type: multipart/related; boundary="rel-boundary-1"' + CRLF
    + CRLF
    + "--rel-boundary-1" + CRLF
    + 'Content-Type: text/html; charset="utf-8"' + CRLF
    + CRLF
    + '<p>Your booking reference is RL-8864.</p><img src="cid:logo1" alt="Logo">' + CRLF
    + "--rel-boundary-1" + CRLF
    + "Content-Type: image/png" + CRLF
    + "Content-Transfer-Encoding: base64" + CRLF
    + "Content-ID: <logo1>" + CRLF
    + 'Content-Disposition: inline; filename="logo.png"' + CRLF
    + CRLF
    + base64.encodebytes(b"\x89PNG\r\n\x1a\nfakepngbytes").decode("ascii").replace("\n", CRLF)
    + "--rel-boundary-1--" + CRLF
)


def main() -> None:
    os.makedirs(FIX, exist_ok=True)
    for name, text in sorted(FIXTURES.items()):
        path = os.path.join(FIX, name)
        with open(path, "wb") as fh:
            fh.write(text.encode("utf-8"))
        print(f"wrote {path} ({len(text.encode('utf-8'))} bytes)")


if __name__ == "__main__":
    main()
