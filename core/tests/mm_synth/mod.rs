//! Test-only deterministic synthetic encoder (a seeded bag-of-hashed-tokens
//! stand-in). This module lives in the tests directory on purpose: it is
//! compiled only for `cargo test` and never ships in the product, so no
//! token-hash vectors can masquerade as semantic embeddings outside tests.
//! Tests submit its output through the same external `submit_vector`
//! admission path a real on-device EmbeddingGemma2 job would use.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Model name of the test stand-in. Must not start with `synthetic/`
/// (that prefix is reserved and rejected at the adapter boundary).
pub const SYNTH_NAME: &str = "test/token-hash-standin";
pub const SYNTH_DIM: usize = 64;

pub fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// A model-space JSON for the stand-in.
pub fn space(version: u32, dim: usize, compatible_with: &[u32]) -> Value {
    json!({
        "name": SYNTH_NAME,
        "version": version,
        "dim": dim,
        "normalization": "l2",
        "compatible_with": compatible_with,
    })
}

/// The space digest exactly as the index computes it
/// (`name|version|dim|normalization|compatible_with...`, sorted).
pub fn space_digest(space: &Value) -> String {
    let name = space["name"].as_str().unwrap();
    let version = space["version"].as_u64().unwrap();
    let dim = space["dim"].as_u64().unwrap();
    let mut cw: Vec<u64> = space["compatible_with"]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_u64()).collect())
        .unwrap_or_default();
    cw.sort_unstable();
    cw.dedup();
    let canonical = format!(
        "{}|{}|{}|l2|{}",
        name,
        version,
        dim,
        cw.iter()
            .map(|v| v.to_string())
            .collect::<Vec<_>>()
            .join(",")
    );
    sha256_hex(canonical.as_bytes())
}

fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_alphanumeric() {
            cur.push(c.to_ascii_lowercase());
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Deterministic unit-norm vector: SHA-256 of `{name}|{token}` decides
/// bucket and sign, then L2 normalization.
pub fn encode(text: &str, dim: usize) -> Vec<f32> {
    let mut v = vec![0.0f32; dim];
    for tok in tokens(text) {
        let h = Sha256::digest(format!("{}|{}", SYNTH_NAME, tok).as_bytes());
        let bucket = u32::from_be_bytes([h[0], h[1], h[2], h[3]]) as usize % dim;
        v[bucket] += if h[4] & 1 == 0 { 1.0 } else { -1.0 };
    }
    let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 && norm.is_finite() {
        for x in &mut v {
            *x /= norm;
        }
    }
    v
}

pub fn values(v: &[f32]) -> Vec<f64> {
    v.iter().map(|x| *x as f64).collect()
}

/// A document-role vector payload with full provenance.
#[allow(clippy::too_many_arguments)]
pub fn doc_payload(
    model_name: &str,
    space_digest: &str,
    vals: &[f32],
    original_digest: &str,
    epoch: u64,
    projection_digest: &str,
    model_version: u32,
) -> Value {
    json!({
        "space_digest": space_digest,
        "model": {"name": model_name, "version": model_version},
        "role": "document",
        "original_digest": original_digest,
        "epoch": epoch,
        "projection_digest": projection_digest,
        "values": values(vals),
    })
}

/// A `submit_vector` op addressing the item of one pending job.
pub fn submit_op(job: &Value, payload: &Value) -> Value {
    json!({
        "op": "submit_vector",
        "occurrence": job["occurrence"],
        "owner": job["owner"],
        "projection_digest": job["projection_digest"],
        "span": job["span"],
        "vector": payload,
    })
}

/// A query-role vector for the search op.
pub fn query_vector(
    model_name: &str,
    space_digest: &str,
    vals: &[f32],
    model_version: u32,
) -> Value {
    json!({
        "space_digest": space_digest,
        "model": {"name": model_name, "version": model_version},
        "role": "query",
        "values": values(vals),
    })
}
