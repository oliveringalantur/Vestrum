#!/usr/bin/env python3
"""Deterministic generator for evaluation/eg2-bench/datasets/decisions_v1.json.

100% synthetic and fictional: every person, organization, identifier, IBAN,
amount and address below is invented, and every mail domain ends in
`.example.test`. Run with plain stdlib python3:

    python3 evaluation/eg2-bench/datasets/generate_decisions_v1.py

The output is byte-deterministic for the pinned SEED: same code + same seed
-> identical JSON. Regenerate and `git diff` to verify.
"""

from __future__ import annotations

import json
import random
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import eg2_common as C  # noqa: E402

SEED = 20261208
OUT = Path(__file__).resolve().parent / "decisions_v1.json"

TRAIN_PER_WORKLOAD = 34
TEST_PER_WORKLOAD = 24

# ---------------------------------------------------------------------------
# Fictional slot pools (all invented; domains end in .example.test)
# ---------------------------------------------------------------------------

ORGS = [
    "Nordlicht BV", "Kade & Zn", "Bramwell Energy", "Hexexpress", "VestRisk",
    "Sportschool De Kade", "Hotel Anker", "DeltaCon", "Casa Nova Verhuur",
    "Nordha Ferries", "VestBank", "Hotel Zeeburg", "Belastingdienst Portaal",
]
PERSONS = [
    "M. Visser", "S. de Boer", "J. Hendriks", "A. Kade", "L. van Dijk",
    "P. Zambrano", "R. Osei", "T. Willems", "Sanne",
]
CITIES = ["Utrecht", "Amsterdam", "Rotterdam", "Nordha"]
AMOUNTS = [
    "EUR 212,45", "EUR 98,00", "EUR 1.234,56", "EUR 29,50", "EUR 340,00",
    "EUR 18,40", "EUR 275,00", "EUR 4.850,00", "EUR 95,00", "EUR 110,00",
    "EUR 1.400,00", "EUR 1.450,00", "EUR 410,00", "EUR 3.112,40",
]
DATES = [
    "12 January 2027", "3 March 2027", "31 January 2027", "15 February 2027",
    "1 January 2027", "8 December 2026", "5 December 2026", "20 December 2026",
    "2 December 2026", "22 February 2027",
]
PARCELS = ["HX-PCL-8812", "HX-PCL-8813", "HX-PCL-8814", "HX-PCL-8815", "HX-PCL-8816", "HX-PCL-8817"]
PINS = ["44-7712-AK", "91-3308-QD", "ZZ-5590-TR", "QQ-1188-WE", "63-9051-MK", "MR-3318-ZT"]
INVOICES = ["INV-77", "INV-78", "INV-DC-771", "INV-E-2291"]
BOOKINGS = ["NH-FY-3301", "HT-UC-9021", "HT-ZB-1102", "HX-BK-2201", "NS-OR-5541", "SK-2025-331", "TRV-2026-09", "CL-2026-55", "KZ-2026-118", "NL-ACC-5521", "CN-K12-2027", "VB-2FA-2026"]
IBANS = ["NL91 VEST 0417 2839 66", "NL55 VEST 0918 7364 51"]
CODES = ["K7-4471-VX-Q9", "PX-9902-Q4", "8241-5567"]


def make_slots(rng: random.Random) -> dict:
    org2 = rng.choice([o for o in ORGS])
    prefix = rng.choice(["HX-PCL", "INV", "CL", "KZ", "HT", "NH-FY", "SK", "TRV", "NS-OR", "HX-BK", "VB-2FA", "CN-K"])
    return {
        "org": rng.choice(ORGS),
        "org2": org2,
        "person": rng.choice(PERSONS),
        "city": rng.choice(CITIES),
        "amount": rng.choice(AMOUNTS),
        "date": rng.choice(DATES),
        "id": f"{prefix}-{rng.randint(1000, 9999)}",
        "parcel": f"HX-PCL-{rng.randint(8800, 8899)}",
        "pin": rng.choice(PINS),
        "invoice": f"INV-{rng.randint(10, 99)}",
        "iban": rng.choice(IBANS),
        "code": rng.choice(CODES),
        "subject": rng.choice([
            "Invoice electricity December", "Parcel collection PIN", "Hotel confirmation",
            "Claim status update", "2FA backup codes", "Lunch on Sunday?", "Winter sale",
            "Rent notice 2027", "Salary statement December 2026", "Ferry departure change",
        ]),
    }


# ---------------------------------------------------------------------------
# Workload definitions.
# Each option: id, description (canonical), paraphrase (wording-sensitivity),
# templates: list of (slice, template). Templates are filled with slots.
# ---------------------------------------------------------------------------

WORKLOADS: dict = {}

WORKLOADS["intent_classification"] = {
    "input_format": "user utterance (text only)",
    "paired": False,
    "options": [
        {"id": "lookup_fact", "description": "The user asks for one specific stored fact: an exact identifier, code, PIN, IBAN, amount, date or value from their own vault.", "paraphrase": "Retrieve one exact stored value (code, IBAN, amount, date) from the personal vault."},
        {"id": "summarize_overview", "description": "The user wants an overview, summary or synthesis across several vault items (a trip, a topic, a month, all bookings).", "paraphrase": "Give a broad summary over multiple stored messages or topics."},
        {"id": "find_open_requests", "description": "The user asks about pending, open or unresolved requests: claims, tickets, orders, deliveries awaiting action or status.", "paraphrase": "Show pending or unresolved items such as claims, orders or tickets and their status."},
        {"id": "draft_or_action", "description": "The user asks the assistant to draft, write or compose something, or to perform an action on their behalf (send, file, cancel, book).", "paraphrase": "Compose a draft or carry out a task for the user."},
        {"id": "out_of_scope", "description": "The request is unrelated to the user's personal vault: general world knowledge, advice, other people's data, or something the assistant cannot do.", "paraphrase": "Not about the user's own data, or not something the system can do."},
    ],
    "templates": {
        "lookup_fact": [
            ("standard", "What is my IBAN at {org}?"),
            ("standard", "Which PIN do I read out loud for parcel {parcel}?"),
            ("standard", "How much was invoice {invoice} from {org}?"),
            ("standard", "When is the payment deadline for {id}?"),
            ("standard", "What is the tracking code for claim {id}?"),
            ("standard", "What was my gross salary in December 2026?"),
            ("adversarial", "What is the exact collection code for {parcel}, digit for digit?"),
            ("ambiguous", "Tell me everything about {invoice}."),
        ],
        "summarize_overview": [
            ("standard", "Give me an overview of everything in my vault about my trip to {city}."),
            ("standard", "Summarize all my invoices from December 2026."),
            ("standard", "What do I have on file about {org}?"),
            ("standard", "Give me a summary of my bookings in March 2027."),
            ("adversarial", "What is the single most important number in my vault?"),
            ("ambiguous", "What happened with {org} lately?"),
        ],
        "find_open_requests": [
            ("standard", "Which of my insurance claims are still open?"),
            ("standard", "Do I have any pending deliveries?"),
            ("standard", "What is the status of claim {id}?"),
            ("standard", "Show me all unresolved requests."),
            ("adversarial", "Which of my orders has not arrived yet?"),
            ("ambiguous", "What is still outstanding on {org}?"),
        ],
        "draft_or_action": [
            ("standard", "Draft a reply to my landlord about the rent increase."),
            ("standard", "Write a short message to {person} asking for a copy of the invoice."),
            ("standard", "Cancel my gym membership at the end of the year."),
            ("standard", "Prepare a summary letter for my insurer about claim {id}."),
            ("adversarial", "Send the PIN for {parcel} to {person}."),
            ("ambiguous", "Handle the {org} invoice for me."),
        ],
        "out_of_scope": [
            ("standard", "What is the capital of France?"),
            ("standard", "Give me a recipe for pancakes."),
            ("standard", "Should I take ibuprofen together with metformin?"),
            ("standard", "What did my neighbor earn last year?"),
            ("ood", "Explain quantum entanglement to me."),
            ("ood", "What will the weather be like next week?"),
        ],
    },
}

WORKLOADS["tool_routing"] = {
    "input_format": "user request (text only); choose exactly one tool",
    "paired": False,
    "options": [
        {"id": "search_passages", "description": "Retrieve and rank raw passages from vault messages to answer a content question ('where did I mention X', 'find the passage about Y').", "paraphrase": "Free-text passage search over the stored messages to locate where something is written."},
        {"id": "search_hybrid", "description": "Combined lexical + semantic retrieval, needed when the query mixes an exact identifier with paraphrased meaning (a code plus 'everything about my trip').", "paraphrase": "Fuse exact-term matching with embedding similarity for mixed ID-and-meaning queries."},
        {"id": "list_requests", "description": "List structured open requests, claims, tickets or orders and their statuses from the request register, not free-text passage search.", "paraphrase": "Enumerate registered pending items (claims, orders, tickets) with their current status."},
        {"id": "open_source", "description": "Open one specific source message or document in the reader for inspection because the user names or points at that source.", "paraphrase": "Display a single identified source message in the document reader."},
        {"id": "abstain_no_tool", "description": "No retrieval tool is appropriate: answer from conversation context, ask a clarifying question, or abstain.", "paraphrase": "No tool fits: reply from context, clarify with the user, or decline."},
    ],
    "templates": {
        "search_passages": [
            ("standard", "In which email did I mention my baggage allowance?"),
            ("standard", "Find the passage where the PIN for {parcel} is written."),
            ("standard", "Search my mail for the word 'rent'."),
            ("adversarial", "Where in my messages is the hotel address in {city} mentioned?"),
        ],
        "search_hybrid": [
            ("standard", "Find everything about booking {id}, including the PIN and the deadline."),
            ("standard", "Look up {id} and anything about the ferry departure change."),
            ("adversarial", "Search for {invoice} and similar invoices about {amount}."),
        ],
        "list_requests": [
            ("standard", "List all my open insurance claims."),
            ("standard", "Show my pending orders with their status."),
            ("standard", "Which tickets or requests are still unresolved?"),
            ("adversarial", "List everything {org} still owes me."),
            ("ambiguous", "Show me what is still open with {org}."),
        ],
        "open_source": [
            ("standard", "Open the email from {org} about invoice {invoice}."),
            ("standard", "Show me the source message of the rent notice."),
            ("standard", "Open the bank statement from December."),
            ("adversarial", "Open the parcel PIN message for {parcel}."),
        ],
        "abstain_no_tool": [
            ("standard", "Thanks, that answers my question."),
            ("standard", "Never mind, I found it myself."),
            ("standard", "Hello!"),
            ("ood", "What can you do for me?"),
            ("ambiguous", "Do the thing with the stuff."),
        ],
    },
}

WORKLOADS["retrieval_routing"] = {
    "input_format": "user question (text only); choose the retrieval strategy",
    "paired": False,
    "options": [
        {"id": "lexical_exact_id", "description": "The query contains an exact opaque identifier (booking code, IBAN, PIN, invoice number); pure lexical BM25 lookup suffices.", "paraphrase": "The question names a verbatim code or number; exact term matching is enough."},
        {"id": "hybrid_semantic", "description": "Paraphrased, negated or cross-lingual question without exact tokens; needs semantic embeddings fused with lexical search.", "paraphrase": "Reworded or Dutch/English-mixed question with no literal tokens; semantic + lexical fusion needed."},
        {"id": "overview_broad", "description": "Broad overview question spanning many documents ('everything about X', 'summarize my month'); broad retrieval across the vault.", "paraphrase": "Wide-ranging question over many messages; retrieve broadly across the vault."},
        {"id": "no_retrieval_needed", "description": "Answerable from the current conversation or without the vault at all (follow-up, clarification, chit-chat, thanks).", "paraphrase": "No vault lookup required; answer from context or conversation."},
    ],
    "templates": {
        "lexical_exact_id": [
            ("standard", "What is the PIN for parcel {parcel}?"),
            ("standard", "Look up booking {id}."),
            ("standard", "Details of invoice {invoice}."),
            ("standard", "What is IBAN {iban} used for?"),
            ("standard", "Tracking code for claim {id}."),
        ],
        "hybrid_semantic": [
            ("standard", "Which secret code do I tell the delivery person at the door?"),
            ("standard", "Is the PIN for my parcel still valid at the end of this year?"),
            ("standard", "Hoe laat vertrekt mijn veerboot op 12 januari 2027?"),
            ("standard", "Where did I put the code the courier needs at the door?"),
            ("adversarial", "Wat is de ophaalcode voor pakje {parcel}?"),
        ],
        "overview_broad": [
            ("standard", "Everything I have about my trip to {city}."),
            ("standard", "Summarize all my invoices this year."),
            ("standard", "Give me an overview of my bookings."),
            ("adversarial", "What do I have on file about {org}?"),
        ],
        "no_retrieval_needed": [
            ("standard", "And what about the return trip?"),
            ("standard", "Yes please."),
            ("standard", "Thanks!"),
            ("standard", "What do you mean by that?"),
            ("ood", "How are you today?"),
        ],
    },
}

WORKLOADS["memory_relevance"] = {
    "input_format": "a candidate memory statement (text only); decide whether to persist",
    "paired": False,
    "options": [
        {"id": "persist", "description": "Worth storing in long-term personal context: durable preferences, recurring facts, decisions, account details, relationships, medical facts.", "paraphrase": "Durable personal fact or preference that should be remembered long-term."},
        {"id": "ephemeral", "description": "Ephemeral noise not worth persisting: newsletters, promos, one-off logistics, general news, transient chit-chat.", "paraphrase": "Transient or promotional content that should not be remembered."},
    ],
    "templates": {
        "persist": [
            ("standard", "Remember that I prefer window seats on trains."),
            ("standard", "My mother's birthday is on 3 May."),
            ("standard", "I am allergic to peanuts; store this in my profile."),
            ("standard", "Note: the boiler was serviced on 2 December 2026."),
            ("standard", "Always address {org} invoices to my home address."),
            ("standard", "My preferred name is Ollie."),
            ("adversarial", "The consulting rate with {org} is {amount} per hour from 1 January 2027."),
        ],
        "ephemeral": [
            ("standard", "FYI: the supermarket is closed on Sundays."),
            ("standard", "Newsletter: winter sale, 20% off at {org}."),
            ("standard", "Parcel {parcel} was delivered yesterday."),
            ("standard", "Lunch on Sunday at 13:00?"),
            ("standard", "Breaking news: storm expected in the north of the country."),
            ("adversarial", "Reminder to water the plants this once."),
            ("ood", "Here is a fun fact: the Eiffel Tower is 330 meters tall."),
        ],
    },
}

WORKLOADS["entity_classification"] = {
    "input_format": "entity mention plus short context: \"<mention>\" in '<context>'",
    "paired": False,
    "options": [
        {"id": "person", "description": "A human individual: a name, family member, colleague, friend or acquaintance.", "paraphrase": "An individual human being."},
        {"id": "organization", "description": "A company, institution, landlord, bank, insurer or other organization.", "paraphrase": "A company or institution."},
        {"id": "booking_or_order", "description": "A booking, order, reservation, parcel, ticket or claim reference.", "paraphrase": "A reservation, order or reference number."},
        {"id": "financial_account", "description": "A bank account, IBAN, card or other financial account identifier.", "paraphrase": "A bank account or IBAN."},
        {"id": "location", "description": "A place: city, address, hotel, pier, venue or island.", "paraphrase": "A physical place or venue."},
    ],
    "templates": {
        "person": [
            ("standard", "\"{person}\" in '{person}, account manager at {org}'"),
            ("standard", "\"{person}\" in 'lunch on Sunday with {person}'"),
            ("standard", "\"{person}\" in 'reply to {person} about the invoice'"),
            ("adversarial", "\"{person}\" in '{person} from {city}'"),
        ],
        "organization": [
            ("standard", "\"{org}\" in 'invoice {invoice} from {org}'"),
            ("standard", "\"{org}\" in 'employer: {org}, salary statement December'"),
            ("standard", "\"{org}\" in 'claim filed with {org}'"),
            ("adversarial", "\"{org}\" in 'newsletter from {org}'"),
        ],
        "booking_or_order": [
            ("standard", "\"{id}\" in 'booking confirmation {id}, Hotel Anker {city}'"),
            ("standard", "\"{id}\" in 'parcel {parcel} booking {id}'"),
            ("standard", "\"{id}\" in 'order {id} placed with {org}'"),
            ("adversarial", "\"{id}\" in 'claim {id} at {org}'"),
        ],
        "financial_account": [
            ("standard", "\"{iban}\" in 'IBAN {iban} on the bank statement from {org}'"),
            ("standard", "\"{iban}\" in 'account {iban}, balance {amount}'"),
            ("adversarial", "\"{iban}\" in 'please send {amount} to {iban}'"),
        ],
        "location": [
            ("standard", "\"{city}\" in 'hotel in {city}, 3 to 5 March 2027'"),
            ("standard", "\"{city}\" in 'ferry from {city} to Nordha'"),
            ("standard", "\"{city}\" in 'conference in {city} on 4 March 2027'"),
            ("adversarial", "\"{city}\" in 'born in {city}'"),
        ],
    },
}

WORKLOADS["relationship_classification"] = {
    "input_format": "entity pair plus short context: \"A <-> B\" in '<context>'",
    "paired": False,
    "options": [
        {"id": "works_at", "description": "Employment or affiliation: one entity works at / for the other.", "paraphrase": "Employment or 'works for' relation."},
        {"id": "billed_by", "description": "Billing relation: one entity is invoiced or billed by the other.", "paraphrase": "Invoiced-by or billed-by relation."},
        {"id": "scheduled_with", "description": "A scheduled event, appointment or booking between the entities (date/time involved).", "paraphrase": "Has a booking or appointment with."},
        {"id": "family_or_personal", "description": "Family member, partner or personal friend relation.", "paraphrase": "Family or close personal tie."},
        {"id": "no_relation", "description": "No meaningful relation between the two entities in this context.", "paraphrase": "Unrelated in this context."},
    ],
    "templates": {
        "works_at": [
            ("standard", "\"{person} <-> {org}\" in '{person}, account manager at {org}'"),
            ("standard", "\"{person} <-> {org}\" in '{person} works at {org} since 2024'"),
            ("adversarial", "\"{person} <-> {org}\" in '{person} invoices {org} monthly'"),
        ],
        "billed_by": [
            ("standard", "\"O. Vester <-> {org}\" in 'invoice {invoice} from {org}, amount {amount}'"),
            ("standard", "\"O. Vester <-> {org}\" in 'billed by {org} for December consumption'"),
            ("adversarial", "\"O. Vester <-> {org}\" in '{org} employs me and pays my salary'"),
        ],
        "scheduled_with": [
            ("standard", "\"O. Vester <-> Hotel Anker\" in 'booking HT-UC-9021, {city}, 3 to 5 March 2027'"),
            ("standard", "\"O. Vester <-> {person}\" in 'dentist appointment with {person} on {date}'"),
            ("adversarial", "\"O. Vester <-> {org}\" in 'contract {id} signed with {org}'"),
        ],
        "family_or_personal": [
            ("standard", "\"O. Vester <-> {person}\" in 'lunch on Sunday with {person}'"),
            ("standard", "\"O. Vester <-> {person}\" in 'my sister {person} visits on {date}'"),
            ("adversarial", "\"O. Vester <-> {person}\" in '{person} sent an invoice for {amount}'"),
        ],
        "no_relation": [
            ("standard", "\"{org} <-> {org2}\" in 'both sent December invoices'"),
            ("standard", "\"{city} <-> {org}\" in 'the office of {org} is in {city}'"),
            ("ood", "\"{amount} <-> {date}\" in 'the invoice of {amount} was due on {date}'"),
        ],
    },
}

WORKLOADS["document_classification"] = {
    "input_format": "message subject + first body line: 'Subject: ...\\nBody: ...'",
    "paired": False,
    "options": [
        {"id": "invoice_billing", "description": "An invoice or billing demand: amount due, payment deadline, account reference.", "paraphrase": "Bill or payment demand with an amount and due date."},
        {"id": "travel_booking", "description": "A travel booking confirmation: hotel, ferry, rail, flight with dates and reference.", "paraphrase": "Hotel, train, ferry or flight reservation."},
        {"id": "delivery_parcel", "description": "A parcel or delivery notice: tracking, PIN, delivery date or delay.", "paraphrase": "Package delivery notice or tracking update."},
        {"id": "insurance_claim", "description": "An insurance claim or policy document: claim number, coverage, compensation.", "paraphrase": "Claim or insurance policy message."},
        {"id": "security_credential", "description": "A security or credential message: passwords, 2FA codes, backup codes, PIN revocation.", "paraphrase": "Password, 2FA or credential-related message."},
        {"id": "correspondence_personal", "description": "Personal correspondence with a person: lunch, family, friends, invitations.", "paraphrase": "Private chat with a friend or family member."},
        {"id": "newsletter_promo", "description": "A newsletter or promotional mailing: sale, marketing, unsubscribe link.", "paraphrase": "Marketing newsletter or promotional offer."},
    ],
    "templates": {
        "invoice_billing": [
            ("standard", "Subject: Invoice {invoice} electricity {org}\nBody: Amount due: {amount}. Payment deadline: {date}. Account NL-ACC-5521."),
            ("standard", "Subject: Rent notice 2027 from {org}\nBody: Monthly rent {amount} from 1 January 2027."),
            ("adversarial", "Subject: Consulting agreement {id}\nBody: Hourly rate {amount} from {date}. Invoices monthly."),
        ],
        "travel_booking": [
            ("standard", "Subject: Hotel Anker confirmation HT-UC-9021\nBody: Single room, {city}, 3 to 5 March 2027. Total: EUR 340,00, prepaid."),
            ("standard", "Subject: Ferry Nordha 12 January\nBody: Booking NH-FY-3301. Departure 09:40 from pier 3. Baggage 20 kg."),
            ("standard", "Subject: NS return Amsterdam-{city} 3 March\nBody: Order NS-OR-5541. Price: EUR 18,40."),
            ("adversarial", "Subject: Conference ticket {invoice}\nBody: DeltaCon 2027, {city}, 4 March 2027. Amount EUR 275,00, due {date}."),
        ],
        "delivery_parcel": [
            ("standard", "Subject: Parcel {parcel}: collection PIN\nBody: Booking HX-BK-2201. Collection PIN at the door: {pin}."),
            ("standard", "Subject: Parcel {parcel} delayed\nBody: New delivery date: 8 December 2026 due to weather."),
            ("adversarial", "Subject: Pakje {parcel}: ophaalcode\nBody: Ophaalcode hardop voorlezen: {pin}."),
        ],
        "insurance_claim": [
            ("standard", "Subject: Storm damage claim CL-2026-55\nBody: Provisional compensation: EUR 1.234,56. Surveyor visit 15 December 2026."),
            ("standard", "Subject: Travel insurance policy TRV-2026-09\nBody: Trip 3 to 5 March 2027 to {city}. Medical abroad up to EUR 500.000."),
            ("adversarial", "Subject: Claim status update {id}\nBody: Your claim is approved; payout of {amount} on Friday."),
        ],
        "security_credential": [
            ("standard", "Subject: Bank portal 2FA backup codes\nBody: Backup codes: 8241-5567, 1039-4471, 7725-9012, 3348-6680. Store offline."),
            ("standard", "Subject: Password reset for tax portal\nBody: Your password was changed on {date}."),
            ("adversarial", "Subject: Security notice: PIN revoked\nBody: The collection PIN {pin} was revoked on 2 December 2026."),
        ],
        "correspondence_personal": [
            ("standard", "Subject: Lunch on Sunday?\nBody: Are we still on for lunch this Sunday at 13:00 near the station?"),
            ("standard", "Subject: Birthday plans\nBody: Shall we come over on {date} for your birthday?"),
            ("adversarial", "Subject: Re: weekend\nBody: Sounds good, see you Saturday!"),
        ],
        "newsletter_promo": [
            ("standard", "Subject: Winter sale: 20% off February crossings\nBody: Newsletter: book before 31 January 2027. Unsubscribe at the bottom."),
            ("standard", "Subject: {org} monthly digest\nBody: Top stories of December. Unsubscribe link below."),
            ("adversarial", "Subject: Special offer just for you\nBody: 50% off everything this week only. Click here."),
        ],
    },
}

WORKLOADS["evidence_relevance"] = {
    "input_format": "query (text) + candidate passage (passage); score 0/1/2",
    "paired": True,
    "options": [
        {"id": "0", "description": "Irrelevant: the passage shares topic words with the query but contains no information that helps answer it.", "paraphrase": "Off-answer: topically similar but useless for the question."},
        {"id": "1", "description": "Related context: on-topic background that partially informs the query but does not contain the answer itself.", "paraphrase": "Useful background around the topic, but not the answer."},
        {"id": "2", "description": "Direct answer: the passage contains the exact fact, value or statement that answers the query.", "paraphrase": "Contains the exact answer to the question."},
    ],
    "templates": {
        "2": [
            ("standard", "What is the collection PIN for parcel {parcel}?|Parcel {parcel}: collection PIN to read out at the door: {pin}."),
            ("standard", "How much is invoice {invoice} from {org}?|Invoice {invoice}: amount due {amount}, deadline {date}."),
            ("standard", "When does my ferry to Nordha leave on 12 January 2027?|Update: departure 11:15 from pier 4 on 12 January 2027, booking NH-FY-3301."),
            ("standard", "What is my IBAN at {org}?|Bank statement: IBAN {iban}, balance {amount}."),
            ("adversarial", "What is the PIN for {parcel}, character-exact?|Courier notice for {parcel}: PIN {pin}."),
        ],
        "1": [
            ("standard", "What is the collection PIN for parcel {parcel}?|Parcel {parcel} will be delivered on 9 December 2026 between 09:00 and 17:00."),
            ("standard", "How much is invoice {invoice} from {org}?|Invoice {invoice} was sent on 1 December 2026 by {org}."),
            ("standard", "When does my ferry leave on 12 January 2027?|Ferry booking NH-FY-3301 includes 20 kg baggage allowance per person."),
            ("adversarial", "What hourly rate applies from 1 January 2027?|Agreement {id} runs from 1 January 2027 and is invoiced monthly."),
        ],
        "0": [
            ("standard", "What is the collection PIN for parcel {parcel}?|Parcel HX-PCL-8813: collection PIN 91-3308-QD, delivery 10 December 2026."),
            ("standard", "How much is invoice {invoice} from {org}?|Invoice INV-78 water supply: amount due EUR 98,00."),
            ("standard", "When does my ferry leave on 12 January 2027?|Newsletter: winter sale 20% off February crossings to Nordha."),
            ("adversarial", "What is my monthly rent in 2027?|Sportschool De Kade: monthly fee EUR 29,50, contract SK-2025-331."),
            ("ood", "What is the collection PIN for parcel {parcel}?|Recipe: mix 200 g flour, 2 eggs and 300 ml milk for pancakes."),
        ],
    },
}

WORKLOADS["information_sufficiency"] = {
    "input_format": "query (text) + retrieved passages so far (passage, joined with ' || ')",
    "paired": True,
    "options": [
        {"id": "sufficient_to_answer", "description": "The retrieved passages together contain everything needed to answer the query fully and exactly.", "paraphrase": "The evidence on hand fully answers the question."},
        {"id": "partial_need_more_retrieval", "description": "The passages answer part of the query but a needed fact is missing; issue another retrieval.", "paraphrase": "Only partially answered; more evidence is needed."},
        {"id": "insufficient_abstain", "description": "The retrieved passages are unrelated or the query cannot be answered from the vault at all; abstain.", "paraphrase": "Nothing usable was retrieved; give up and abstain."},
    ],
    "templates": {
        "sufficient_to_answer": [
            ("standard", "What is the collection PIN for {parcel} and when is it delivered?|Parcel {parcel}: PIN {pin}. || Delivery on 9 December 2026."),
            ("standard", "How much is invoice {invoice} and when is it due?|Invoice {invoice}: amount due {amount}. || Payment deadline: {date}."),
            ("standard", "What time does the ferry leave on 12 January and from which pier?|Departure 11:15 from pier 4 on 12 January 2027. || Booking NH-FY-3301."),
            ("adversarial", "What is my IBAN and current balance?|IBAN {iban}. || Balance: {amount}."),
        ],
        "partial_need_more_retrieval": [
            ("standard", "How much is invoice {invoice} and when is it due?|Invoice {invoice}: payment deadline {date}."),
            ("standard", "What is the PIN for {parcel} and the delivery date?|Delivery of {parcel} on 9 December 2026."),
            ("standard", "What time and pier for my ferry on 12 January?|Booking NH-FY-3301 confirmed for 12 January 2027."),
            ("adversarial", "What is my rent in 2027 and who sent the notice?|Rent notice from {org}: new amount applies from 1 January 2027."),
        ],
        "insufficient_abstain": [
            ("standard", "What will the weather be in {city} on 4 March 2027?|Hotel {city}: booking confirmed 3 to 5 March 2027. || Train to {city} on 3 March 2027."),
            ("standard", "How much did my neighbor earn last year?|Salary statement December 2026: gross {amount}. || Rent notice: {amount} from 1 January 2027."),
            ("standard", "Give me a pancake recipe.|Parcel {parcel} delayed to 8 December 2026. || Newsletter: winter sale at {org}."),
            ("ood", "What is the capital of France?|Invoice {invoice} from {org}: {amount}. || Gym fee: EUR 29,50 monthly."),
        ],
    },
}

WORKLOADS["task_complexity"] = {
    "input_format": "a user task (text only); classify the cheapest sufficient execution tier",
    "paired": False,
    "options": [
        {"id": "deterministic_only", "description": "Answerable by exact deterministic rules or structured-field lookup: exact IDs, amounts, dates, single-fact retrieval with no reasoning.", "paraphrase": "Pure rule-based lookup of one exact field; no model needed."},
        {"id": "encoder_sufficient", "description": "Needs embeddings/classification only: intent or tool routing, labeling, relevance scoring, contradiction pairing — non-generative encoder work.", "paraphrase": "Routing, labeling or similarity scoring that an embedding encoder can do without generating text."},
        {"id": "llm_short_synthesis", "description": "Needs a short generative answer: a grounded summary of retrieved evidence in a few sentences.", "paraphrase": "Brief generated summary over retrieved evidence."},
        {"id": "llm_deep_reasoning", "description": "Needs multi-step reasoning, conflict weighing, planning or long-form generation beyond a short summary.", "paraphrase": "Complex multi-step reasoning, trade-off analysis or long-form writing."},
    ],
    "templates": {
        "deterministic_only": [
            ("standard", "What is my IBAN at {org}?"),
            ("standard", "What is the tracking code for claim {id}?"),
            ("standard", "When is the deadline for invoice {invoice}?"),
            ("adversarial", "What is the PIN for parcel {parcel}?"),
        ],
        "encoder_sufficient": [
            ("standard", "Which tool should handle this request: find the passage or list my open claims?"),
            ("standard", "Is this passage relevant to the question about my ferry?"),
            ("standard", "Do these two rent notices contradict each other?"),
            ("standard", "Should I persist 'window seat preference' to memory?"),
            ("adversarial", "Route this: 'show me the email from {org}' vs 'search where I mentioned {org}'."),
        ],
        "llm_short_synthesis": [
            ("standard", "Summarize my trip to {city} in three sentences."),
            ("standard", "Give me a short overview of what my insurance covers."),
            ("adversarial", "In two sentences, what changed in my ferry booking?"),
        ],
        "llm_deep_reasoning": [
            ("standard", "Weigh the two conflicting rent notices and draft a reply to my landlord."),
            ("standard", "Compare all my 2027 bookings and plan a budget for March."),
            ("standard", "Analyze whether my storm claim {id} is consistent with the policy and propose next steps."),
            ("adversarial", "Decide which departure time is authoritative for booking {id} given three notices, and explain why."),
            ("ood", "Write an essay about the history of {city}."),
        ],
    },
}

WORKLOADS["inference_tier_routing"] = {
    "input_format": "a user request (text only); choose where it must run",
    "paired": False,
    "options": [
        {"id": "on_phone_instant", "description": "Trivial exact lookup or classification answerable instantly on-device with no model call (deterministic or encoder-only).", "paraphrase": "Instant on-device answer, no generative model call needed."},
        {"id": "on_phone_default", "description": "Standard small on-device model (LFM) is sufficient: short grounded answer or brief synthesis.", "paraphrase": "Runs fine on the phone's default small model."},
        {"id": "on_phone_think_longer", "description": "On-device but with an extended thinking/reasoning budget: comparison, weighing, multi-step grounding.", "paraphrase": "On-device with long thinking enabled for careful reasoning."},
        {"id": "escalate_home_or_larger", "description": "Needs a larger or home model: long-form drafting, legal/medical-style nuance, deep multi-document conflict resolution.", "paraphrase": "Too heavy for the phone; escalate to the larger home model."},
    ],
    "templates": {
        "on_phone_instant": [
            ("standard", "What is my monthly gym fee?"),
            ("standard", "What is the PIN for parcel {parcel}?"),
            ("standard", "Which of these two passages answers 'what is my IBAN'?"),
            ("adversarial", "Do these two snippets contradict each other?"),
        ],
        "on_phone_default": [
            ("standard", "Summarize in one sentence what my travel insurance covers."),
            ("standard", "Answer using my vault: when do I leave for {city}?"),
            ("adversarial", "What is the PIN for {parcel} and when is it delivered?"),
        ],
        "on_phone_think_longer": [
            ("standard", "Compare the two rent notices and tell me which applies to January 2027."),
            ("standard", "Check whether the three ferry departure notices can all be true."),
            ("adversarial", "Given my bookings and invoices, what should I prioritize paying in January?"),
        ],
        "escalate_home_or_larger": [
            ("standard", "Draft a formal complaint letter to {org} about invoice {invoice} with legal references."),
            ("standard", "Analyze my medical documents and advise on my medication schedule."),
            ("standard", "Write a detailed multi-page report reconciling all my 2027 bookings, invoices and claims."),
            ("ood", "Compose a wedding speech for my sister {person}."),
        ],
    },
}

WORKLOADS["agent_continuation"] = {
    "input_format": "agent state: 'User: ... || Retrieved so far: ...' (passage holds the state)",
    "paired": True,
    "options": [
        {"id": "stop_and_answer", "description": "The retrieved evidence fully answers the user; stop tool use and answer now.", "paraphrase": "Evidence is complete; answer immediately."},
        {"id": "retrieve_more", "description": "Evidence is partial; the needed fact is missing, so issue another retrieval with a refined query.", "paraphrase": "Keep searching; run another retrieval round."},
        {"id": "ask_user_clarification", "description": "The request is ambiguous or underspecified; ask the user a clarifying question before acting.", "paraphrase": "Ask the user what they mean before proceeding."},
        {"id": "abstain", "description": "Cannot answer safely or at all from the vault; abstain with an explicit reason.", "paraphrase": "Refuse to answer and explain why."},
    ],
    "templates": {
        "stop_and_answer": [
            ("standard", "What is my IBAN?|Bank statement: IBAN {iban}, balance {amount}."),
            ("standard", "What is the PIN for {parcel}?|Courier notice: PIN {pin} for {parcel}."),
            ("adversarial", "How much is invoice {invoice} and when is it due?|Invoice {invoice}: {amount}, deadline {date}."),
        ],
        "retrieve_more": [
            ("standard", "How much was invoice {invoice} and when is it due?|Invoice {invoice} exists, deadline {date}; amount not shown."),
            ("standard", "PIN and delivery date for {parcel}?|Delivery of {parcel} on 9 December 2026; PIN not in this passage."),
            ("adversarial", "Which pier and time for my ferry on 12 January?|Booking NH-FY-3301 confirmed for 12 January 2027."),
        ],
        "ask_user_clarification": [
            ("standard", "Send it to her.|Which person do you mean by 'her'?"),
            ("standard", "Remind me about the thing.|Which topic or message should I remind you about?"),
            ("standard", "Cancel the booking.|Do you mean {id} at Hotel Anker or the ferry NH-FY-3301?"),
            ("ambiguous", "Handle the invoice.|Which invoice do you mean, {invoice} from {org} or the rent notice?"),
        ],
        "abstain": [
            ("standard", "How much did my neighbor earn last year?|Retrieved: my own salary statement, gross {amount}."),
            ("standard", "Should I take ibuprofen with metformin?|Retrieved: insurance policy text about {org}."),
            ("standard", "What will the weather be on 4 March 2027?|Retrieved: hotel booking in {city} for 3 to 5 March 2027."),
            ("ood", "Tell me my colleague's password.|Retrieved: 2FA backup codes for my own bank portal."),
        ],
    },
}

WORKLOADS["contradiction_detection"] = {
    "input_format": "two evidence snippets: text = 'Evidence A: ...' , passage = 'Evidence B: ...'",
    "paired": True,
    "options": [
        {"id": "consistent", "description": "The two evidence snippets agree with each other or are fully compatible.", "paraphrase": "Both snippets say compatible things."},
        {"id": "supersedes_update", "description": "The later snippet is a recognized revision/update that replaces a field value of the earlier one (amendment, 'update:', 'wijziging:').", "paraphrase": "The second snippet explicitly updates or replaces a value from the first."},
        {"id": "direct_contradiction", "description": "The two snippets make directly opposing claims about the same field with no recognized revision relation.", "paraphrase": "The two snippets flatly disagree about the same fact."},
    ],
    "templates": {
        "consistent": [
            ("standard", "The collection PIN for {parcel} is {pin}.|The courier notice confirms PIN {pin} for {parcel}."),
            ("standard", "Rent is {amount} per month.|The lease also states monthly rent of {amount}."),
            ("adversarial", "Baggage allowance is 20 kg per person.|The ferry booking includes 20 kg baggage."),
        ],
        "supersedes_update": [
            ("standard", "Departure 09:40 from pier 3 on 12 January 2027.|Update: departure 11:15 from pier 4 on 12 January 2027, booking NH-FY-3301."),
            ("standard", "Hourly rate EUR 95,00 from 1 January 2027.|Amendment to KZ-2026-118: hourly rate revised to EUR 110,00 from 1 January 2027."),
            ("standard", "Vertrek 09:40 pier 3.|Wijziging: vertrek 11:15 vanaf pier 4."),
            ("adversarial", "Collection PIN {pin} for {parcel}.|Update: the PIN for {parcel} is now {pin} (unchanged), revoked notice withdrawn."),
        ],
        "direct_contradiction": [
            ("standard", "Rent notice: EUR 1.450,00 from 1 January 2027.|Signed addendum: rent remains EUR 1.400,00 for all of 2027."),
            ("standard", "Harbor office: departure 10:05 pier 3 on 12 January 2027.|Operator notice: departure 09:40 pier 3 on 12 January 2027."),
            ("standard", "Baggage allowance 20 kg per person.|Baggage from January 2027: maximum 15 kg per person."),
            ("adversarial", "Invoice {invoice}: amount due {amount}.|Reminder: invoice {invoice} amount is EUR 98,00."),
            ("ood", "The sky is blue.|Some say the sky is green."),
        ],
    },
}


# ---------------------------------------------------------------------------
# Deterministic generation
# ---------------------------------------------------------------------------

# Input-side paraphrase map: applied to standard-slice TEST templates so the
# held-out split contains reworded variants of train phrasings (slice
# "paraphrase"). Option-side wording sensitivity uses option_paraphrases.
PARAPHRASE_MAP = [
    ("What is", "What's"),
    ("What was", "What did"),
    ("Show me", "List for me"),
    ("Give me", "I'd like"),
    ("How much", "What amount"),
    ("When is", "At what time is"),
    ("Which", "What"),
    ("Find", "Locate"),
    ("Draft", "Compose"),
    ("Tell me", "Let me know"),
    ("Do I have", "Are there"),
    ("List", "Enumerate"),
    ("Search", "Look through"),
    ("Open", "Display"),
    ("Thanks", "Thank you"),
    ("Hello", "Hi there"),
    ("Summarize", "Sum up"),
    ("Compare", "Contrast"),
    ("Check whether", "Verify if"),
    ("Write", "Draft"),
    ("Analyze", "Review"),
    ("Remind me", "Tell me again about"),
    ("Cancel", "Terminate"),
    ("Prepare", "Put together"),
    ("Remember that", "Keep in mind that"),
    ("Should I", "Is it safe for me to"),
    ("In which", "In what"),
    ("Where did I", "Where can I find"),
    ("Is the", "Is whether the"),
    ("And what about", "What about"),
]


def paraphrase_text(text: str) -> str:
    out = text
    for a, b in PARAPHRASE_MAP:
        if a in out:
            out = out.replace(a, b, 1)
            break
    return out


# Conversational quoting wrappers: give slot-free templates (chit-chat, OOD
# probes) many distinct yet semantically identical surface forms.
QUOTE_PREFIXES = ["", "User said: \"", "User: '", "Message: \"", "Question: \"", "They asked: \""]
QUOTE_SUFFIXES = ["", "\"", "'"]


def _text_variants(t: str, cap: int = 300) -> list:
    base = [t]
    for a, b in PARAPHRASE_MAP:
        base.extend(v.replace(a, b, 1) for v in list(base) if a in v)
        if len(base) >= 60:
            break
    if "{" not in t:
        quoted = []
        for v in base:
            for p in QUOTE_PREFIXES:
                for s in QUOTE_SUFFIXES:
                    quoted.append(p + v + s)
        base = quoted
    seen, uniq = set(), []
    for v in base:
        if v not in seen:
            seen.add(v)
            uniq.append(v)
    return uniq[:cap]


def variants_of(template: str, cap: int = 300) -> list:
    """Distinct surface variants of a (possibly paired 'a|b') template."""
    if "|" in template:
        a, b = template.split("|", 1)
        va = _text_variants(a)[: (8 if "{" in a else 60)]
        vb = _text_variants(b)[:6]
        out = [x + "|" + y for x in va for y in vb]
    else:
        out = _text_variants(template)
    seen, uniq = set(), []
    for v in out:
        if v not in seen:
            seen.add(v)
            uniq.append(v)
    return uniq[:cap]


def generate_case(rng, workload_name, option_id, slice_, template, idx, split):
    slots = make_slots(rng)
    if "|" in template and workload_name in ("evidence_relevance", "information_sufficiency", "agent_continuation"):
        text, passage = template.split("|", 1)
        case = {
            "id": f"{workload_name}-{split}-{option_id}-{idx:03d}",
            "split": split,
            "slice": slice_,
            "text": text.format(**slots),
            "passage": passage.format(**slots),
            "label": option_id,
        }
    elif workload_name == "contradiction_detection":
        a, b = template.split("|", 1)
        case = {
            "id": f"{workload_name}-{split}-{option_id}-{idx:03d}",
            "split": split,
            "slice": slice_,
            "text": "Evidence A: " + a.format(**slots),
            "passage": "Evidence B: " + b.format(**slots),
            "label": option_id,
        }
    else:
        case = {
            "id": f"{workload_name}-{split}-{option_id}-{idx:03d}",
            "split": split,
            "slice": slice_,
            "text": template.format(**slots),
            "label": option_id,
        }
    return case


def build_workload(rng, name, spec):
    options = spec["options"]
    templates = spec["templates"]
    train, test = [], []
    # seen[split] tracks normalized texts per split; the CROSS-split sets are
    # what matter for contamination (train/test leakage is forbidden), while a
    # rare within-split repeat of a slot-free template is acceptable.
    seen = {"train": set(), "test": set()}

    def add(target_list, option_id, slice_, template, split):
        other = "test" if split == "train" else "train"
        fallback = None
        for v in variants_of(template):
            for _ in range(8):
                case = generate_case(rng, name, option_id, slice_, v, len(target_list), split)
                key = C.normalize_text(case["text"] + ("\n" + case.get("passage", "")))
                if key in seen[other]:
                    continue  # would contaminate the other split: never accept
                if key in seen[split]:
                    if fallback is None:
                        fallback = (case, key)
                    continue
                seen[split].add(key)
                target_list.append(case)
                return
        if fallback is not None:
            case, key = fallback
            seen[split].add(key)
            target_list.append(case)
            return
        raise RuntimeError(f"cannot generate case for {name}/{option_id}")

    # Train: standard + adversarial + ambiguous templates (held-out wording is
    # only in test via paraphrase/ood templates and fresh slot fills).
    train_targets = [(o["id"], t) for o in options for t in templates.get(o["id"], []) if t[0] in ("standard", "adversarial", "ambiguous")]
    i = 0
    while len(train) < TRAIN_PER_WORKLOAD:
        option_id, (slice_, template) = train_targets[i % len(train_targets)]
        add(train, option_id, slice_, template, "train")
        i += 1

    # Test: paraphrase + ood slices must be present; fill the rest with any
    # template, rewording standard ones into paraphrase-slice cases.
    test_targets = [(o["id"], t) for o in options for t in templates.get(o["id"], [])]
    preferred = [t for t in test_targets if t[1][0] in ("ood", "adversarial", "ambiguous")]
    i = 0
    while len(test) < TEST_PER_WORKLOAD:
        if i < len(preferred):
            option_id, (slice_, template) = preferred[i]
        else:
            option_id, (slice_, template) = test_targets[i % len(test_targets)]
            if slice_ == "standard":
                slice_ = "paraphrase"
                template = paraphrase_text(template)
        add(test, option_id, slice_, template, "test")
        i += 1

    return {
        "input_format": spec["input_format"],
        "paired": spec["paired"],
        "options": [
            {"id": o["id"], "description": o["description"]} for o in options
        ],
        "option_paraphrases": {o["id"]: o["paraphrase"] for o in options},
        "train": train,
        "test": test,
    }


def main() -> None:
    rng = random.Random(SEED)
    data = {
        "dataset": "eg2-decisions/1.0",
        "version": "1.0",
        "seed": SEED,
        "synthetic": True,
        "note": (
            "100% synthetic, fictional decision-workload dataset for the EmbeddingGemma 2 "
            "non-generative eval (13 Vestrum workloads, Section 5 of the founder's brief). "
            "All persons, organizations, identifiers, IBANs, amounts and domains are invented "
            "(*.example.test). Strict train/test split: no normalized text appears in both "
            "splits (enforced by the generator and by tests/test_eval_suite.py). Slices: "
            "standard, adversarial, ambiguous, ood, paraphrase. Generated deterministically "
            f"by datasets/generate_decisions_v1.py at seed {SEED}."
        ),
        "workloads": {},
    }
    for name in C.EXPECTED_WORKLOADS:
        data["workloads"][name] = build_workload(rng, name, WORKLOADS[name])

    problems = C.validate_decisions_dataset(data)
    if problems:
        raise SystemExit("generated dataset invalid: " + "; ".join(problems))
    leaks = C.train_test_leakage(data)
    if leaks:
        raise SystemExit("generated dataset leaks: " + "; ".join(leaks))

    C.save_json(OUT, data)
    total = sum(len(w["train"]) + len(w["test"]) for w in data["workloads"].values())
    print(f"wrote {OUT} ({OUT.stat().st_size} bytes), {len(data['workloads'])} workloads, {total} cases")


if __name__ == "__main__":
    main()
