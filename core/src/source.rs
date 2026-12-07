use crate::locator::{Locator, NO_BODY_PART, ProjectionId, sha256_hex};
use mail_parser::{MessageParser, PartType};
use serde::Serialize;

pub const FIELDS: &[&str] = &[
    "Departure",
    "Platform",
    "Baggage",
    "Check-in",
    "Amount",
    "Deadline",
    "Status",
    "Route",
];
#[derive(Clone, Debug, Serialize)]
pub struct Span {
    pub source: String,
    pub start: usize,
    pub end: usize,
    pub field: String,
    pub value: String,
    /// Versioned locator for the same span, bounded by the passage window
    /// cap. Evidence-bearing actions resolve it via `Desk::resolve` against
    /// the current reviewed source; `start`/`end` above keep the full raw
    /// claim-line range (padding included) for direct body grounding.
    pub locator: Locator,
}
#[derive(Clone, Serialize)]
pub struct Summary {
    pub id: String,
    pub subject: String,
    pub sender: String,
    pub address: String,
    pub time: Option<i64>,
    pub reviewed: bool,
}
pub struct Source {
    pub meta: Summary,
    pub raw: Vec<u8>,
    pub body: String,
    /// Identity of the projection `body` was decoded from: original source
    /// id, projection version, MIME part identifier and digest of the exact
    /// selected decoded body. Spans index `body`, never `raw`.
    pub projection: ProjectionId,
    pub message_id: String,
    pub parent: String,
    pub reference: String,
    pub title: String,
    pub claims: Vec<Span>,
    pub revision: bool,
}

// Deliberately narrow receipt templates. A prose match still produces an exact source span.
fn labelled_line(line: &str) -> Option<(&str, &str)> {
    const PATTERNS: &[(&str, &str)] = &[
        ("Your booking reference is ", "Reference"),
        ("Your revised departure is ", "Departure"),
        ("Please board at platform ", "Platform"),
    ];
    for (prefix, field) in PATTERNS {
        if let Some(value) = line.strip_prefix(prefix).and_then(|s| s.strip_suffix('.')) {
            return Some((field, value));
        }
    }
    let (label, value) = line.split_once(':')?;
    let label = label
        .strip_suffix(" on record")
        .filter(|field| FIELDS.contains(field))
        .unwrap_or(label);
    Some((label, value))
}

impl Source {
    pub fn parse(raw: Vec<u8>, reviewed: bool) -> Result<Self, String> {
        if raw.is_empty() || raw.len() > 2 * 1024 * 1024 {
            return Err("Each message must be between 1 byte and 2 MiB.".into());
        }
        let mail = MessageParser::default()
            .parse(&raw)
            .ok_or("Unreadable email.")?;
        let from = mail
            .from()
            .and_then(|a| a.first())
            .ok_or("A From address is required.")?;
        let address = from
            .address()
            .filter(|s| !s.is_empty())
            .ok_or("Missing sender address.")?
            .to_lowercase();
        let id = sha256_hex(&raw);
        let meta = Summary {
            id: id.clone(),
            subject: mail.subject().unwrap_or("(No subject)").into(),
            sender: from.name().unwrap_or(&address).into(),
            address,
            time: mail.date().map(|d| d.to_timestamp()),
            reviewed,
        };
        // The anchoring projection stays the first plain-text part (the MIME
        // probe decided against expanding HTML ingestion). Identify it by
        // mail-parser's MessagePartId so a locator can pin the exact part;
        // "none" means no text body was selected at all.
        let part = match mail.text_part(0) {
            Some(p) if matches!(&p.body, PartType::Text(_)) => mail
                .text_body
                .first()
                .map(|id| id.to_string())
                .unwrap_or_else(|| NO_BODY_PART.into()),
            _ => NO_BODY_PART.into(),
        };
        let body = mail
            .text_part(0)
            .and_then(|p| match &p.body {
                PartType::Text(text) => Some(text.to_string()),
                _ => None,
            })
            .unwrap_or_default();
        let projection = ProjectionId::of(&id, &part, &body);
        let message_id = mail.message_id().unwrap_or("").into();
        let parent = mail.in_reply_to().as_text().unwrap_or("").to_string();
        let mut reference = String::new();
        let mut ambiguous = false;
        let mut title = String::new();
        let mut revision = false;
        let mut claims = vec![];
        let mut start = 0;
        for chunk in body.split_inclusive('\n') {
            let line = chunk.trim_end_matches(['\r', '\n']);
            if line == "-- "
                || line.starts_with("-----Original Message-----")
                || (line.starts_with("On ") && line.ends_with(" wrote:"))
            {
                break;
            }
            if line.trim_start().starts_with('>') {
                start += chunk.len();
                continue;
            }
            if line == "This timetable replaces the one in our previous confirmation." {
                revision = true;
            }
            if let Some((label, rest)) = labelled_line(line) {
                let value = rest.trim();
                if label == "Reference" && !value.is_empty() {
                    if value.len() > 240 || (!reference.is_empty() && reference != value) {
                        ambiguous = true;
                    } else if reference.is_empty() {
                        reference = value.into();
                    }
                } else if !value.is_empty() && value.len() <= 240 {
                    match label {
                        "File" if title.is_empty() => title = value.into(),
                        "Revision" if value == "Replaces prior details" => revision = true,
                        f if FIELDS.contains(&f) => claims.push(Span {
                            source: id.clone(),
                            start,
                            end: start + line.len(),
                            field: f.into(),
                            value: value.into(),
                            locator: Locator::bounded(
                                &projection,
                                &body,
                                start,
                                start + line.len(),
                            ),
                        }),
                        _ => {}
                    }
                }
            }
            start += chunk.len();
        }
        // A message citing several distinct references stays readable and searchable,
        // but only an unambiguous reference files its claims.
        if ambiguous {
            reference.clear();
        }
        Ok(Self {
            raw,
            body,
            projection,
            meta,
            reference,
            title,
            message_id,
            parent,
            claims,
            revision,
        })
    }
    pub fn scope(&self) -> String {
        format!("{} · {}", self.meta.address, self.reference)
    }
}
