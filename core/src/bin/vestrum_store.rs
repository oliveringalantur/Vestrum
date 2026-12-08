//! `vestrum-store` — CLI for the native persistent encrypted context store.
//!
//! Development/synthetic tooling only. The passphrase comes from `--key` or
//! the `VESTRUM_STORE_KEY` environment variable; it is never logged. All mail
//! handled here is synthetic.
//!
//! Usage:
//!   vestrum-store --db PATH [--key KEY] <command> ...
//!
//! Commands:
//!   init                                  create/open the store, print stats
//!   ingest   --account A --external-id E --eml FILE [--reviewed]
//!   review   --occurrence-id ID (--include | --exclude)
//!   delete   --occurrence-id ID
//!   search   --account A --query Q [--limit N]
//!   search-hybrid --account A --query Q --encoder-id E [--vector JSON] [--limit N]
//!   resolve  --occurrence-id ID --locator JSON
//!   correct  --occurrence-id ID --field F --value V [--note N]
//!   corrections [--occurrence-id ID]
//!   rebuild                               rebuild derived FTS5 index
//!   embed-put --occurrence-id ID --encoder-id E --chunk N --span-start S
//!             --span-end T --vector '[0.1, ...]'   (JSON array of numbers)
//!   embed-enqueue --occurrence-id ID --encoder-id E
//!   embed-jobs --encoder-id E [--limit N]
//!   stats                                 counts + security pragmas
use std::path::PathBuf;
use std::process::ExitCode;
use vestrum_core::Locator;
use vestrum_core::store::{NativeStore, StoreError};

struct Args {
    db: PathBuf,
    key: String,
    command: String,
    flags: Vec<(String, Option<String>)>,
}

fn flag<'a>(args: &'a Args, name: &str) -> Option<&'a str> {
    args.flags
        .iter()
        .find(|(k, _)| k == name)
        .and_then(|(_, v)| v.as_deref())
}

fn has_flag(args: &Args, name: &str) -> bool {
    args.flags.iter().any(|(k, v)| k == name && v.is_none())
}

fn require<'a>(args: &'a Args, name: &str) -> Result<&'a str, String> {
    flag(args, name).ok_or_else(|| format!("missing --{name}"))
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut db: Option<PathBuf> = None;
    let mut key: Option<String> = None;
    let mut positional: Vec<String> = Vec::new();
    let mut flags: Vec<(String, Option<String>)> = Vec::new();
    const BOOL_FLAGS: &[&str] = &["reviewed", "include", "exclude"];
    let mut i = 0;
    while i < argv.len() {
        let a = &argv[i];
        if let Some(name) = a.strip_prefix("--") {
            let (name, inline) = match name.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (name.to_string(), None),
            };
            let value = match inline {
                Some(v) => Some(v),
                None if BOOL_FLAGS.contains(&name.as_str()) => None,
                None => {
                    i += 1;
                    if i >= argv.len() {
                        return Err(format!("missing value for --{name}"));
                    }
                    Some(argv[i].clone())
                }
            };
            match name.as_str() {
                "db" => db = value.map(PathBuf::from),
                "key" => key = value,
                _ => flags.push((name, value)),
            }
        } else {
            positional.push(a.clone());
        }
        i += 1;
    }
    let key = match key.or_else(|| std::env::var("VESTRUM_STORE_KEY").ok()) {
        Some(k) if !k.is_empty() => k,
        _ => return Err("passphrase required: --key or VESTRUM_STORE_KEY".into()),
    };
    let db = db.ok_or("missing --db PATH")?;
    let command = positional
        .first()
        .cloned()
        .ok_or("missing command (init|ingest|review|delete|search|search-hybrid|resolve|correct|corrections|rebuild|embed-put|embed-enqueue|embed-jobs|stats)")?;
    Ok(Args {
        db,
        key,
        command,
        flags,
    })
}

fn stats_json(store: &NativeStore) -> Result<serde_json::Value, StoreError> {
    let c = store.counts()?;
    Ok(serde_json::json!({
        "path": store.path().display().to_string(),
        "journal_mode": store.pragma_value("journal_mode")?,
        "foreign_keys": store.pragma_value("foreign_keys")?,
        "secure_delete": store.pragma_value("secure_delete")?,
        "cipher_version": store.pragma_value("cipher_version")?,
        "cipher_provider": store.pragma_value("cipher_provider")?,
        "blobs": c.blobs,
        "occurrences": c.occurrences,
        "live_occurrences": c.live_occurrences,
        "fts_rows": c.fts_rows,
        "corrections": c.corrections,
        "orphaned_corrections": c.orphaned_corrections,
        "embeddings": c.embeddings,
        "embedding_jobs": c.embedding_jobs,
        "schema_version": store.schema_version()?,
    }))
}

/// Parse a JSON array of numbers into a vector of f32 values (fail closed on
/// malformed JSON or non-finite f64 input).
fn parse_vector_json(raw: &str) -> Result<Vec<f32>, String> {
    let values: Vec<f64> =
        serde_json::from_str(raw).map_err(|e| format!("invalid --vector JSON: {e}"))?;
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        if !v.is_finite() {
            return Err("vector values must be finite".into());
        }
        let f = v as f32;
        if !f.is_finite() {
            return Err("vector value is not representable as a finite f32".into());
        }
        out.push(f);
    }
    Ok(out)
}

fn run(argv: &[String]) -> Result<String, String> {
    let args = parse_args(argv)?;
    match args.command.as_str() {
        "init" | "stats" => {
            let store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            Ok(
                serde_json::to_string_pretty(&stats_json(&store).map_err(|e| e.to_string())?)
                    .unwrap(),
            )
        }
        "ingest" => {
            let eml_path = PathBuf::from(require(&args, "eml")?);
            let raw = std::fs::read(&eml_path)
                .map_err(|e| format!("cannot read {}: {e}", eml_path.display()))?;
            let mut store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let out = store
                .ingest_eml(
                    require(&args, "account")?,
                    require(&args, "external-id")?,
                    &raw,
                    has_flag(&args, "reviewed"),
                )
                .map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&out).unwrap())
        }
        "review" => {
            let include = has_flag(&args, "include");
            let exclude = has_flag(&args, "exclude");
            if include == exclude {
                return Err("exactly one of --include / --exclude is required".into());
            }
            let mut store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let updated = store
                .set_reviewed(require(&args, "occurrence-id")?, include)
                .map_err(|e| e.to_string())?;
            Ok(serde_json::json!({ "updated": updated }).to_string())
        }
        "delete" => {
            let mut store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let out = store
                .delete_occurrence(require(&args, "occurrence-id")?)
                .map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&out).unwrap())
        }
        "search" => {
            let store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let limit: usize = flag(&args, "limit")
                .map(|s| s.parse().map_err(|_| "invalid --limit".to_string()))
                .transpose()?
                .unwrap_or(0);
            let hits = store
                .search_passages(require(&args, "account")?, require(&args, "query")?, limit)
                .map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&hits).unwrap())
        }
        "search-hybrid" => {
            let store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let limit: usize = flag(&args, "limit")
                .map(|s| s.parse().map_err(|_| "invalid --limit".to_string()))
                .transpose()?
                .unwrap_or(0);
            let query_vec: Option<Vec<f32>> = match flag(&args, "vector") {
                Some(raw) => Some(parse_vector_json(raw)?),
                None => None,
            };
            let hits = store
                .search_hybrid(
                    require(&args, "account")?,
                    require(&args, "query")?,
                    require(&args, "encoder-id")?,
                    query_vec.as_deref(),
                    limit,
                )
                .map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&hits).unwrap())
        }
        "embed-put" => {
            let mut store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let chunk: u32 = require(&args, "chunk")?
                .parse()
                .map_err(|_| "invalid --chunk".to_string())?;
            let span_start: usize = require(&args, "span-start")?
                .parse()
                .map_err(|_| "invalid --span-start".to_string())?;
            let span_end: usize = require(&args, "span-end")?
                .parse()
                .map_err(|_| "invalid --span-end".to_string())?;
            let vector = parse_vector_json(require(&args, "vector")?)?;
            store
                .put_embedding(
                    require(&args, "occurrence-id")?,
                    chunk,
                    require(&args, "encoder-id")?,
                    span_start,
                    span_end,
                    &vector,
                )
                .map_err(|e| e.to_string())?;
            Ok(serde_json::json!({
                "ok": true,
                "occurrence_id": require(&args, "occurrence-id")?,
                "encoder_id": require(&args, "encoder-id")?,
                "chunk_index": chunk,
                "dim": vector.len(),
            })
            .to_string())
        }
        "embed-enqueue" => {
            let mut store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let enqueued = store
                .enqueue_embedding_job(
                    require(&args, "occurrence-id")?,
                    require(&args, "encoder-id")?,
                )
                .map_err(|e| e.to_string())?;
            Ok(serde_json::json!({ "enqueued": enqueued }).to_string())
        }
        "embed-jobs" => {
            let store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let limit: usize = flag(&args, "limit")
                .map(|s| s.parse().map_err(|_| "invalid --limit".to_string()))
                .transpose()?
                .unwrap_or(0);
            let limit = if limit == 0 { 256 } else { limit };
            let jobs = store
                .pending_embedding_jobs(require(&args, "encoder-id")?, limit)
                .map_err(|e| e.to_string())?;
            Ok(serde_json::json!({
                "encoder_id": require(&args, "encoder-id")?,
                "jobs": jobs,
            })
            .to_string())
        }
        "resolve" => {
            let store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let loc: Locator = serde_json::from_str(require(&args, "locator")?)
                .map_err(|e| format!("invalid locator JSON: {e}"))?;
            let resolved = store
                .resolve_locator(require(&args, "occurrence-id")?, &loc)
                .map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&resolved).unwrap())
        }
        "correct" => {
            let mut store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let c = store
                .add_correction(
                    require(&args, "occurrence-id")?,
                    require(&args, "field")?,
                    require(&args, "value")?,
                    flag(&args, "note"),
                )
                .map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&c).unwrap())
        }
        "corrections" => {
            let store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let list = match flag(&args, "occurrence-id") {
                Some(id) => store.corrections_for(id).map_err(|e| e.to_string())?,
                None => store.all_corrections().map_err(|e| e.to_string())?,
            };
            Ok(serde_json::to_string_pretty(&list).unwrap())
        }
        "rebuild" => {
            let mut store = NativeStore::open(&args.db, &args.key).map_err(|e| e.to_string())?;
            let stats = store.rebuild_derived().map_err(|e| e.to_string())?;
            Ok(serde_json::to_string_pretty(&stats).unwrap())
        }
        other => Err(format!("unknown command: {other}")),
    }
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    match run(&argv) {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
