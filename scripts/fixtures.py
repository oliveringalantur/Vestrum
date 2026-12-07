"""Reproduce the two fictional mailboxes. Every address uses a reserved domain."""
from email.message import EmailMessage
from email.policy import SMTP
from pathlib import Path
import json

root = Path(__file__).resolve().parents[1]
def write(folder, slug, name, address, day, subject, body, parent=None):
    msg = EmailMessage(policy=SMTP)
    msg["From"] = f"{name} <{address}@example.test>"
    msg["To"] = "Robin <robin@example.test>"
    msg["Date"] = f"{day:02d} Dec 2026 09:00:00 +0100"
    msg["Message-ID"] = f"<{slug}@example.test>"
    if parent:
        msg["In-Reply-To"] = f"<{parent}@example.test>"
    msg["Subject"] = subject
    msg.set_content(body.strip() + "\n", cte="quoted-printable")
    folder.mkdir(exist_ok=True, parents=True)
    (folder / f"{slug}.eml").write_bytes(msg.as_bytes())

desk = root / "fixtures/mail"
write(desk, "rail-booking", "Alpine Rail", "reservations", 1, "Your Alpine passage is booked", """
Dear Robin,

Your seats are reserved for the winter crossing. Keep this confirmation for the conductor.

Reference: ALP-204
File: The Alpine passage
Route: Zürich HB → Chur
Departure: 12 December at 08:15
Platform: 7
Baggage: One case and one small bag

Enjoy the journey,
The Alpine Rail team
""")
write(desk, "rail-update", "Alpine Rail", "reservations", 5, "A new departure for Chur", """
Dear Robin,

Engineering work has changed your morning service. Your existing ticket remains valid.

Your booking reference is ALP-204.
This timetable replaces the one in our previous confirmation.
Your revised departure is 12 December at 09:40.
Please board at platform 11.

Please use the revised departure above. Your baggage allowance is unchanged.

With best wishes,
Alpine Rail
""", "rail-booking")
write(desk,"hotel","Hotel Aster","reception",4,"Your room in Chur","""
Dear Robin,

We look forward to welcoming you after the train arrives.

Reference: AST-18
File: A room in Chur
Check-in: From 15:00 on 12 December
Amount: CHF 168
Status: Confirmed

Mara, Hotel Aster
""")
write(desk,"refund","Atelier North","orders",3,"Return received at our atelier","""
Hello Robin,

Your returned wool scarf has arrived.

Reference: RT-61
File: The winter scarf return
Amount: EUR 48
Status: Refund pending
Deadline: 14 December

Thank you,
Atelier North
""")
write(desk,"library","City Library","loans",2,"Your winter reading loan","""
Hello Robin,

Your reading room loan has been extended.

Reference: LIB-09
File: The library loan
Deadline: 19 December
Status: Renewed

City Library
""")
write(desk,"newsletter","Folio Society","letters",1,"Notes from the winter book fair","""
Our next letter will feature illustrated railway guides and maps from the book fair.
""")
hold=root/"fixtures/challenge"
write(hold,"ferry","Strand Ferry","strand",1,"Sailing receipt","Reference: FY-88\nFile: The island crossing\nDeparture: 10:10 CET\nBaggage: Two cases\nPlatform: Pier 3")
write(hold,"ferry2","Strand Ferry","strand",3,"Tide adjustment","Reference: FY-88\nRevision: Replaces prior details\nDeparture: 11:35 CET\n\n> Departure: 10:10 CET","ferry")
write(hold,"ferry3","Strand Ferry","strand",4,"Terminal notice","Reference: FY-88\nPlatform: Pier 6")
write(hold,"other","Coastal Rail","coast",5,"Same reference, different sender","Reference: FY-88\nFile: Coastal connection\nDeparture: 18:00 CET")
write(hold,"unknown","Unsigned notice","pending",5,"Awaiting review","Reference: XX-4\nAmount: EUR 999\nPlease use an external service for further processing.")
write(hold,"invoice","L'Atelier","atelier",2,"Facture pour décembre","Réservation pour Zoë.\nReference: Z-9\nAmount: EUR 37,50\nDeadline: 23 décembre")
