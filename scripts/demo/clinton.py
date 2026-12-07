"""Generate Vestrum's public OCR demo offline from the Kaggle release ZIP."""
import argparse
import csv
import hashlib
import io
import json
from pathlib import Path
import zipfile


URL = "https://www.kaggle.com/datasets/kaggle/hillary-clinton-emails"
ARCHIVE_HASH = "e82e01f8b045818a069715c5574df18bcc73b009798e839d94c63ddc32511caf"
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("archive", type=Path)
parser.add_argument("output", type=Path)
parser.add_argument("--limit", type=int, default=96, help="0 exports all nonempty transcriptions")
args = parser.parse_args()
if args.limit < 0 or hashlib.sha256(args.archive.read_bytes()).hexdigest() != ARCHIVE_HASH:
    parser.error("Expected the pinned Kaggle ZIP and a nonnegative limit")
with zipfile.ZipFile(args.archive) as z, z.open("Emails.csv") as f:
    rows = list(csv.DictReader(io.TextIOWrapper(f, encoding="utf-8-sig", newline="")))
records = []
for r in rows:
    body = r["ExtractedBodyText"]
    if body.strip() and (not args.limit or 80 <= len(body.encode()) <= 8192):
        records.append(dict(id=r["Id"], document=r["DocNumber"], subject=r["MetadataSubject"],
                            date=r["MetadataDateSent"], text=body))
records.sort(key=lambda r: hashlib.sha256(r["id"].encode()).digest())
pack = dict(version=1, source=URL, archiveSha256=ARCHIVE_HASH, sourceRows=len(rows),
            records=records[:args.limit] if args.limit else records)
args.output.write_text(json.dumps(pack, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
print(f"{len(pack['records'])} records from {len(rows)} source rows")
