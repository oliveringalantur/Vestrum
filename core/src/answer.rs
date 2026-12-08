use crate::source::{FIELDS, Source, Span};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Serialize, Debug)]
pub struct Row {
    pub field: String,
    pub status: &'static str,
    pub active: Vec<Span>,
    pub prior: Vec<Span>,
}
#[derive(Serialize, Debug)]
pub struct Answer {
    pub version: u8,
    pub tier: &'static str,
    pub status: &'static str,
    pub rows: Vec<Row>,
}
pub fn rows(docs: &[&Source]) -> Vec<Row> {
    let mut ids: BTreeMap<&str, Vec<&Source>> = BTreeMap::new();
    for doc in docs {
        if !doc.message_id.is_empty() {
            ids.entry(&doc.message_id).or_default().push(doc);
        }
    }
    let mut retired = BTreeSet::new();
    for doc in docs {
        let mut child = *doc;
        // Only a unique, strictly older, explicitly replaced ancestor in this file can lose authority.
        while child.revision && !child.parent.is_empty() {
            let Some(parents) = ids.get(child.parent.as_str()) else {
                break;
            };
            let [parent] = parents.as_slice() else { break };
            if !matches!((parent.meta.time, child.meta.time), (Some(a), Some(b)) if a < b) {
                break;
            }
            for claim in &doc.claims {
                retired.insert((&parent.meta.id, &claim.field));
            }
            child = parent;
        }
    }
    FIELDS
        .iter()
        .filter_map(|field| {
            let (prior, active): (Vec<_>, Vec<_>) = docs
                .iter()
                .flat_map(|d| d.claims.iter())
                .filter(|s| s.field == *field)
                .cloned()
                .partition(|s| retired.contains(&(&s.source, &s.field)));
            if active.is_empty() {
                return None;
            }
            let status = if active.iter().any(|c| c.value != active[0].value) {
                "conflict"
            } else if prior.iter().any(|c| c.value != active[0].value) {
                "changed"
            } else {
                "supported"
            };
            Some(Row {
                field: field.to_string(),
                status,
                active,
                prior,
            })
        })
        .collect()
}
pub fn ask(docs: &[&Source], question: &str, tier: &str) -> Answer {
    let mut out = Answer {
        version: 1,
        tier: "Local",
        status: "insufficient",
        rows: vec![],
    };
    // Tier 1 is the only enabled inference boundary. The UI calls it
    // "On phone"; the historical/gold label "Local" stays accepted so
    // existing callers and gold tests keep working. Any other tier is
    // unavailable and never transmits.
    if tier != "Local" && tier != "On phone" {
        out.status = "unavailable";
        return out;
    }
    let query = question.trim().trim_end_matches(['?', '.']).to_lowercase();
    let field = match query.as_str() {
        "what changed" | "what changed in this file" | "what changed in my itinerary" => "changes",
        "show all details" | "show my itinerary" => "all",
        "when do i leave" | "when is my train" | "what time is departure" => "departure",
        "which platform" | "which platform do i need" => "platform",
        "what can i bring" | "what is my baggage allowance" => "baggage",
        "when can i check in" => "check-in",
        "when is it due" => "deadline",
        "what amount is on record" => "amount",
        other => other,
    };
    out.rows = rows(docs)
        .into_iter()
        .filter(|r| match field {
            "all" => true,
            "changes" => r.status != "supported",
            f => r.field.eq_ignore_ascii_case(f),
        })
        .collect();
    if !out.rows.is_empty() {
        out.status = if out.rows.iter().any(|r| r.status == "conflict") {
            "conflict"
        } else {
            "answered"
        };
    }
    out
}
