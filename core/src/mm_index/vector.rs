//! Admission of externally computed vectors and the normalized similarity
//! helpers.
//!
//! The index **never computes embeddings itself**. Vectors arrive only as
//! external job completions (e.g. an on-device EmbeddingGemma2 run
//! performed by the host outside the WASM boundary) and are admitted only
//! when every provenance check passes: the vector must belong to the
//! current model space (space digest, model name/version, dimension), be
//! finite and L2-normalized, and carry the right role. The deterministic
//! token-hash stand-in used by the tests lives in `core/tests/` only — it
//! is not compiled into the product, so a product without an adapter does
//! lexical/graph search and never token-hash masquerading as semantic.
/// Tolerance around unit norm for admitted vectors.
const NORM_EPS: f64 = 1e-3;

/// Admit raw submitted values into the current space: exact dimension,
/// finite f32-representable values, L2 norm within [`NORM_EPS`] of 1.
/// The stored vector is re-normalized to exact unit norm so similarity is
/// a plain dot product. Any violation fails closed with an error and the
/// caller must leave the index untouched.
pub fn admit_values(values: &[f64], dim: usize) -> Result<Vec<f32>, String> {
    if dim == 0 {
        return Err("Vector space dim must be positive.".into());
    }
    if values.len() != dim {
        return Err(format!(
            "Vector dim {} does not match the model space dim {dim}.",
            values.len()
        ));
    }
    let mut v: Vec<f32> = Vec::with_capacity(dim);
    for x in values {
        if !x.is_finite() {
            return Err("Vector values must be finite.".into());
        }
        let f = *x as f32;
        if !f.is_finite() {
            return Err("Vector value is not representable as a finite f32.".into());
        }
        v.push(f);
    }
    let norm = v
        .iter()
        .map(|x| (*x as f64) * (*x as f64))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm <= 0.0 {
        return Err("Degenerate zero vector.".into());
    }
    if (norm - 1.0).abs() > NORM_EPS {
        return Err(format!(
            "Vector must be L2-normalized (norm is {norm:.6}, tolerance {NORM_EPS})."
        ));
    }
    for x in &mut v {
        *x /= norm as f32;
    }
    Ok(v)
}

/// Cosine similarity of two admitted unit vectors (a dot product). A
/// dimension mismatch scores 0.0: the vectors cannot be compared and no
/// candidacy is suggested.
pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| *x as f64 * *y as f64).sum()
}

/// SHA-256 over the raw big-endian f32 bits of a vector: a compact,
/// comparable fingerprint used to prove embeddings were kept or replaced
/// across a model space change.
pub fn vector_digest(v: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(v.len() * 4);
    for x in v {
        bytes.extend_from_slice(&x.to_bits().to_be_bytes());
    }
    crate::locator::sha256_hex(&bytes)
}
