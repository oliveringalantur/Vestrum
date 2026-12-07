//! Versioned passage locators: the architectural consequence of the
//! MIME-projection probe (experiments/mime-projection/RESULTS.md, finding 4).
//!
//! A quote span indexes a *derived* projection (the selected decoded body),
//! never the raw MIME bytes, and a parser or extractor change can move spans
//! under the same source hash. Every passage therefore carries an explicit
//! projection identity:
//!
//! - `source` — SHA-256 of the original raw message bytes (the source id),
//! - `version` — projection/extractor version; bump when the locked
//!   mail-parser or the body-selection rule changes,
//! - `part` — MIME part identifier (mail-parser `MessagePartId`: the index
//!   of the selected first text part in the message's flat part list), or
//!   `"none"` when the message selected no text body at all,
//! - `digest` — SHA-256 over the exact selected decoded body bytes.
//!
//! [`resolve`] is the typed operation that resolves a locator against the
//! *current* reviewed source. It fails closed on exclusion, removal, stale
//! projection/digest/version/part, invalid range (non-UTF-8-boundary,
//! empty, unbounded or out-of-body span) and mismatched source, and only then
//! returns the original source for the reader plus the validated highlight.
use crate::passages::WINDOW_CAP;
use crate::source::{Source, Summary};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Projection/extractor version. mail-parser is pinned to 0.11.9 by the
/// workspace Cargo.lock; a parser upgrade or a change to the body-selection
/// rule must bump this so old locators fail closed instead of resolving
/// against silently moved spans.
pub const PROJECTION_VERSION: u8 = 1;

/// `part` value of a projection that selected no text body: the message has
/// no anchoring projection (e.g. HTML-only mail under the current
/// plain-text-only ingestion policy), so its decoded body is empty.
pub const NO_BODY_PART: &str = "none";

pub fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// Identity of the exact projection a span indexes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionId {
    pub version: u8,
    pub source: String,
    pub part: String,
    pub digest: String,
}

impl ProjectionId {
    pub fn of(source: &str, part: &str, body: &str) -> Self {
        ProjectionId {
            version: PROJECTION_VERSION,
            source: source.into(),
            part: part.into(),
            digest: sha256_hex(body.as_bytes()),
        }
    }
    /// Does this identity still describe `source`'s current projection?
    /// Order matters: version, then part, then digest over the exact body.
    fn check_against(&self, current: &ProjectionId) -> Result<(), &'static str> {
        if self.version != current.version {
            return Err("Stale projection version.");
        }
        if self.part != current.part {
            return Err("Stale MIME part.");
        }
        if self.digest != current.digest {
            return Err("Stale projection digest.");
        }
        if self.source != current.source {
            return Err("Mismatched source.");
        }
        Ok(())
    }
}

/// A versioned locator for one bounded span of a decoded body.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Locator {
    pub source: String,
    pub projection: ProjectionId,
    pub start: usize,
    pub end: usize,
}

impl Locator {
    /// Locator for a claim-line span of `body`, bounded by the passage
    /// window cap.
    ///
    /// Backward compatibility, stated explicitly: a structured claim
    /// [`crate::source::Span`] keeps the full raw line range (padding and
    /// multibyte content included) in its own `start`/`end`, because older
    /// consumers ground a claim by slicing the decoded body at that range.
    /// `resolve` fails closed on any span longer than [`WINDOW_CAP`], so an
    /// over-long line range would become unresolvable evidence. The locator
    /// is therefore the *resolvable* view of the same span: `end` is clamped
    /// to the cap at a UTF-8 boundary, never silently extended. Current
    /// claim lines are far shorter than the cap, so the clamp is a no-op for
    /// them and the resolved highlight still covers the whole line.
    pub fn bounded(projection: &ProjectionId, body: &str, start: usize, end: usize) -> Locator {
        let mut end = end.min(start.saturating_add(WINDOW_CAP));
        while end > start && !body.is_char_boundary(end) {
            end -= 1;
        }
        Locator {
            source: projection.source.clone(),
            projection: projection.clone(),
            start,
            end,
        }
    }
}

/// The validated highlight returned with the original source.
#[derive(Clone, Debug, Serialize)]
pub struct ResolvedSpan {
    pub source: String,
    pub start: usize,
    pub end: usize,
    pub text: String,
}

/// Original source for the reader plus the validated highlight.
#[derive(Clone, Serialize)]
pub struct Resolved {
    pub meta: Summary,
    pub body: String,
    pub eml: String,
    pub span: ResolvedSpan,
}

/// Resolve `loc` against `source` (already looked up by `loc.source`),
/// failing closed unless the source is reviewed, the projection identity
/// matches the current one exactly, and the span is a nonempty, bounded,
/// UTF-8-boundary-aligned interval inside the decoded body.
pub fn resolve(source: &Source, loc: &Locator) -> Result<Resolved, String> {
    if loc.source != loc.projection.source {
        return Err("Mismatched source.".into());
    }
    if !source.meta.reviewed {
        return Err("Source is excluded from answers.".into());
    }
    loc.projection
        .check_against(&source.projection)
        .map_err(str::to_string)?;
    let body = source.body.as_str();
    let bounded = loc.end <= body.len()
        && loc.start < loc.end
        && loc.end - loc.start <= WINDOW_CAP
        && body.is_char_boundary(loc.start)
        && body.is_char_boundary(loc.end);
    if !bounded {
        return Err("Invalid span range.".into());
    }
    Ok(Resolved {
        meta: source.meta.clone(),
        body: body.to_string(),
        eml: STANDARD.encode(&source.raw),
        span: ResolvedSpan {
            source: source.meta.id.clone(),
            start: loc.start,
            end: loc.end,
            text: body[loc.start..loc.end].to_string(),
        },
    })
}
