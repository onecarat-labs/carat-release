//! Knowledge bases: `AI.KNOWLEDGE` and `AI.SEARCH`.
//!
//! A knowledge base belongs to one program in one workspace. Its index holds, for every
//! source file, the workspace-relative path, the SHA-256 of the text and the code point
//! ranges of the chunks; an embedding knowledge base also holds one vector per chunk.
//! **No document text is stored**: at search time every source is read again through the
//! program's own file permission, and a file that can no longer be read, or whose text
//! differs from what was indexed, contributes nothing and is marked stale. The index
//! file is sealed for the Windows user (DPAPI) and lives in the Runtime state directory,
//! which the file APIs refuse.
//!
//! A knowledge base has exactly one method. `ngram` (character bigrams, usable for
//! Japanese without word segmentation) is never used in place of `embedding`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use carat_vm::VmResult;
use carat_vm::error::{ExcKind, Stop};
use carat_vm::limits::Meter;
use carat_vm::value::Value;
use carat_winfs::Resolved;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json, json};
use sha2::{Digest, Sha256};

use crate::gate::{Gate, Need, json_to_value, raise};

const PURPOSE: &str = "rag-index/1";
const FORMAT: u32 = 1;
/// Larger sources are skipped (`too_large`), not truncated.
const MAX_SOURCE_BYTES: u64 = 2 * 1024 * 1024;
const CHUNK_CHARS: usize = 600;
/// Hits with less than this share of the query's weighted n-grams are not returned.
const NGRAM_MIN_SCORE: f64 = 0.15;
const EXTENSIONS: &[&str] = &["txt", "md", "csv", "json"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Chunk {
    start: usize,
    end: usize,
    /// Empty for an n-gram knowledge base.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    vector: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Source {
    /// As the program names it: workspace-relative with `/`, or absolute for an extra path.
    path: String,
    sha256: String,
    chunks: Vec<Chunk>,
    #[serde(default)]
    stale: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Index {
    format: u32,
    kb: String,
    method: String,
    /// Embedding only: the model id and the fingerprint of its registration.
    model: Option<String>,
    model_fingerprint: Option<String>,
    sources: Vec<Source>,
}

fn value_error(code: &str, message: impl Into<String>) -> Stop {
    Stop::value_error(code, message)
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

// ---- Chunks --------------------------------------------------------------------------

/// Code point ranges of the chunks of `text`: at most `CHUNK_CHARS` each, cut at a
/// paragraph, line or sentence end when there is one in the second half of the window.
/// Leading and trailing white space is not part of a chunk. Deterministic.
fn chunk_ranges(chars: &[char]) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut pos = 0;
    while pos < chars.len() {
        let mut end = (pos + CHUNK_CHARS).min(chars.len());
        if end < chars.len() {
            let floor = pos + CHUNK_CHARS / 2;
            let paragraph = (floor..end).rev().find(|&i| chars[i] == '\n' && chars[i - 1] == '\n');
            let line = (floor..end).rev().find(|&i| chars[i] == '\n');
            let sentence = (floor..end).rev().find(|&i| matches!(chars[i], '。' | '．' | '！' | '？' | '!' | '?') || (chars[i] == '.' && chars.get(i + 1).is_some_and(|c| c.is_whitespace())));
            if let Some(i) = paragraph.or(line).or(sentence) {
                end = i + 1;
            }
        }
        let (mut a, mut b) = (pos, end);
        while a < b && chars[a].is_whitespace() {
            a += 1;
        }
        while b > a && chars[b - 1].is_whitespace() {
            b -= 1;
        }
        if a < b {
            out.push((a, b));
        }
        pos = end;
    }
    out
}

// ---- n-gram search -------------------------------------------------------------------

/// Character bigrams of the letters and digits of `text` (lower case), taken inside
/// runs that other characters separate; a run of one character gives that character.
fn ngrams(text: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    let mut run: Vec<char> = Vec::new();
    let mut flush = |run: &mut Vec<char>| {
        if run.len() == 1 {
            out.insert(run[0].to_string());
        }
        for pair in run.windows(2) {
            out.insert(pair.iter().collect());
        }
        run.clear();
    };
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            run.push(c);
        } else {
            flush(&mut run);
        }
    }
    flush(&mut run);
    out
}

/// Share of the query's n-grams found in each chunk, weighted so that n-grams that occur
/// in few chunks count more. 0..=1; comparable only within one call.
fn ngram_scores(query: &str, chunks: &[String]) -> Vec<f64> {
    let q = ngrams(query);
    if q.is_empty() || chunks.is_empty() {
        return vec![0.0; chunks.len()];
    }
    let sets: Vec<HashSet<String>> = chunks.iter().map(|c| ngrams(c)).collect();
    let n = chunks.len() as f64;
    let weight: HashMap<&String, f64> = q.iter().map(|g| (g, (1.0 + n / (0.5 + sets.iter().filter(|s| s.contains(g)).count() as f64)).ln())).collect();
    let total: f64 = weight.values().sum();
    sets.iter().map(|s| if total > 0.0 { q.iter().filter(|g| s.contains(*g)).map(|g| weight[g]).sum::<f64>() / total } else { 0.0 }).collect()
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0.0f64, 0.0f64, 0.0f64);
    for (x, y) in a.iter().zip(b) {
        dot += f64::from(*x) * f64::from(*y);
        na += f64::from(*x) * f64::from(*x);
        nb += f64::from(*y) * f64::from(*y);
    }
    if na == 0.0 || nb == 0.0 { 0.0 } else { dot / (na.sqrt() * nb.sqrt()) }
}

// ---- Storage -------------------------------------------------------------------------

struct Location {
    file: PathBuf,
    context: Vec<u8>,
}

/// Where the index of `kb` lives for the running program. The directory name is a hash
/// of the program id and the workspace: another program id, or the same id started in
/// another workspace, has its own (empty) set of knowledge bases.
fn location(gate: &Gate, kb: &str) -> Location {
    let (id, workspace) = gate.ctx.as_ref().map(|c| (c.id.clone(), c.workspace.display().to_string().to_lowercase())).unwrap_or_default();
    let owner = format!("{id}\0{workspace}");
    Location { file: gate.rag_dir.join(&sha256_hex(owner.as_bytes())[..32]).join(format!("{kb}.seal")), context: format!("{owner}\0{kb}").into_bytes() }
}

fn load(loc: &Location) -> Result<Option<Index>, String> {
    let bytes = match std::fs::read(&loc.file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("the knowledge-base index cannot be read: {e}")),
    };
    let opened = carat_protect::open(PURPOSE, &loc.context, &bytes).map_err(|e| format!("the knowledge-base index cannot be opened ({e:?}); rebuild it with mode='replace'"))?;
    let index: Index = serde_json::from_slice(&opened.plaintext).map_err(|_| "the knowledge-base index is damaged; rebuild it with mode='replace'".to_string())?;
    if index.format != FORMAT {
        return Err("the knowledge-base index was written by another Runtime version; rebuild it with mode='replace'".to_string());
    }
    Ok(Some(index))
}

fn save(loc: &Location, index: &Index) -> Result<(), String> {
    let plain = serde_json::to_vec(index).map_err(|e| e.to_string())?;
    let sealed = carat_protect::seal(PURPOSE, &loc.context, None, &plain).map_err(|e| format!("the knowledge-base index cannot be protected: {e:?}"))?;
    if let Some(dir) = loc.file.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("the knowledge-base directory cannot be created: {e}"))?;
    }
    carat_protect::write_atomic(&loc.file, &sealed, &crate::winsys::random_hex(6))
}

// ---- API -----------------------------------------------------------------------------

fn kb_name(gate: &Gate, api: &str, args: &Map<String, Json>) -> VmResult<String> {
    let kb = args.get("kb").and_then(Json::as_str).unwrap_or("default").to_string();
    if !gate.ctx.as_ref().is_some_and(|c| c.knowledge_bases.contains(&kb)) {
        return Err(value_error("E_KB_NOT_DECLARED", format!("{api}: knowledge base `{kb}` is not declared under [rag] knowledge_bases in carat.toml")));
    }
    Ok(kb)
}

fn timeout_stop(api: &str, seconds: u64) -> Stop {
    Stop::raise(ExcKind::TimeoutError, "E_TIMEOUT", format!("{api}: not finished within {seconds} s; the knowledge base keeps its previous state"))
}

fn model_mismatch(api: &str, kb: &str, indexed: &str) -> Stop {
    crate::ai::model_error("E_KB_MODEL_MISMATCH", format!("{api}: knowledge base `{kb}` was indexed with embedding model `{indexed}` under another registration; rebuild it with mode='replace' (no other model or method is used instead)"), Some(indexed))
}

struct Read {
    resolved: Resolved,
    text: String,
    sha256: String,
}

fn knowledge(gate: &mut Gate, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
    const API: &str = "AI.KNOWLEDGE";
    let kb = kb_name(gate, API, args)?;
    let mode = args.get("mode").and_then(Json::as_str).unwrap_or("add").to_string();
    let method = args.get("method").and_then(Json::as_str).unwrap_or("embedding").to_string();
    let seconds = args.get("timeout").and_then(Json::as_u64).unwrap_or(600);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let paths: Vec<String> = args.get("paths").and_then(Json::as_array).into_iter().flatten().filter_map(Json::as_str).map(str::to_string).collect();

    // Every path is resolved and every permission is asked for before anything is read.
    let mut needs = vec![Need { capability: "rag.write".to_string(), scope: gate.program_scope() }];
    let mut resolved = Vec::new();
    for p in &paths {
        let (r, need) = gate.source(API, p)?;
        if !needs.contains(&need) {
            needs.push(need);
        }
        resolved.push(r);
    }
    if method == "embedding" && mode != "remove" {
        needs.push(Need { capability: "ai.local".to_string(), scope: gate.program_scope() });
    }
    gate.require(API, &format!("AI.KNOWLEDGE(kb=\"{kb}\", mode=\"{mode}\", method=\"{method}\", {} file(s))", paths.len()), &needs, meter)?;

    let loc = location(gate, &kb);
    let existing = load(&loc).map_err(|e| value_error("E_KB_DAMAGED", format!("{API}: {e}")));
    // A damaged index blocks add/remove; replace rebuilds it.
    let existing = match (existing, mode.as_str()) {
        (Ok(index), _) => index,
        (Err(_), "replace") => None,
        (Err(e), _) => return Err(e),
    };
    if mode != "replace" {
        if let Some(index) = &existing {
            if index.method != method {
                return Err(value_error("E_KB_METHOD_MISMATCH", format!("{API}: knowledge base `{kb}` uses method '{}'; mode='{mode}' cannot use '{method}' (only mode='replace' changes the method)", index.method)));
            }
        }
    }

    if mode == "remove" {
        let Some(mut index) = existing else {
            return Ok(json_to_value(&json!({"kb": kb, "mode": mode, "method": method, "indexed": 0, "chunks": 0, "removed": 0, "skipped": []})));
        };
        let drop: HashSet<&str> = resolved.iter().map(|r| r.display.as_str()).collect();
        let before = index.sources.len();
        index.sources.retain(|s| !drop.contains(s.path.as_str()));
        let removed = before - index.sources.len();
        if removed > 0 {
            save(&loc, &index).map_err(Stop::Internal)?;
        }
        let chunks: usize = index.sources.iter().map(|s| s.chunks.len()).sum();
        let kb_ref = gate.audit_ref("kb", &kb);
        gate.audit.record("rag_update", json!({"kb_ref": kb_ref, "mode": mode, "method": index.method, "indexed": 0, "removed": removed, "chunks": chunks, "skipped": 0}));
        return Ok(json_to_value(&json!({"kb": kb, "mode": mode, "method": index.method, "indexed": 0, "chunks": chunks, "removed": removed, "skipped": []})));
    }

    // The embedding model is settled before any file is read or the index is touched.
    let identity = if method == "embedding" { Some(crate::ai::embedding_identity(gate)?) } else { None };
    if mode == "add" {
        if let (Some(index), Some((model, fingerprint))) = (&existing, &identity) {
            if index.model.as_deref() != Some(model.as_str()) || index.model_fingerprint.as_deref() != Some(fingerprint.as_str()) {
                return Err(model_mismatch(API, &kb, index.model.as_deref().unwrap_or("?")));
            }
        }
    }

    // Read everything first: an unreadable path fails the call with the index untouched.
    let mut skipped: Vec<Json> = Vec::new();
    let mut reads: Vec<Read> = Vec::new();
    for r in resolved {
        if Instant::now() > deadline {
            return Err(timeout_stop(API, seconds));
        }
        let extension = r.display.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
        if !EXTENSIONS.contains(&extension.as_str()) {
            // The file must still exist: a wrong name is an error, not a skip.
            if let Err(e) = gate.source_text(&r, MAX_SOURCE_BYTES) {
                if e.kind == "FileNotFoundError" || e.kind == "PermissionError" {
                    return Err(raise(e));
                }
            }
            skipped.push(json!({"path": r.display, "reason": "unsupported_type"}));
            continue;
        }
        match gate.source_text(&r, MAX_SOURCE_BYTES) {
            Ok(text) => {
                meter.charge(text.len() as u64 / 16 + 1)?;
                if text.trim().is_empty() {
                    skipped.push(json!({"path": r.display, "reason": "empty"}));
                } else {
                    let sha256 = sha256_hex(text.as_bytes());
                    reads.push(Read { resolved: r, text, sha256 });
                }
            }
            Err(e) if e.code == "E_FILE_TOO_LARGE" => skipped.push(json!({"path": r.display, "reason": "too_large"})),
            Err(e) => {
                if e.kind == "PermissionError" {
                    let path_ref = gate.audit_ref("path", &r.display);
                    gate.denied(API, e.code, json!({"path_ref": path_ref}));
                }
                return Err(raise(e));
            }
        }
    }

    let mut index = match (mode.as_str(), existing) {
        ("add", Some(index)) => index,
        _ => Index { format: FORMAT, kb: kb.clone(), method: method.clone(), model: identity.as_ref().map(|i| i.0.clone()), model_fingerprint: identity.as_ref().map(|i| i.1.clone()), sources: Vec::new() },
    };
    let known: BTreeMap<String, String> = index.sources.iter().filter(|s| !s.stale).map(|s| (s.path.clone(), s.sha256.clone())).collect();
    let mut fresh: Vec<Source> = Vec::new();
    let mut texts: Vec<String> = Vec::new();
    for read in &reads {
        if known.get(&read.resolved.display) == Some(&read.sha256) {
            skipped.push(json!({"path": read.resolved.display, "reason": "unchanged"}));
            continue;
        }
        let chars: Vec<char> = read.text.chars().collect();
        let ranges = chunk_ranges(&chars);
        if method == "embedding" {
            texts.extend(ranges.iter().map(|(a, b)| chars[*a..*b].iter().collect::<String>()));
        }
        fresh.push(Source { path: read.resolved.display.clone(), sha256: read.sha256.clone(), chunks: ranges.into_iter().map(|(start, end)| Chunk { start, end, vector: Vec::new() }).collect(), stale: false });
    }
    if method == "embedding" && !texts.is_empty() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(timeout_stop(API, seconds));
        }
        let vectors = crate::ai::embed_texts(gate, &texts, remaining, meter)?;
        let dimension = vectors.first().map(Vec::len).unwrap_or(0);
        if vectors.len() != texts.len() || dimension == 0 || vectors.iter().any(|v| v.len() != dimension) {
            return Err(crate::ai::model_error("E_AI_OUTPUT_INVALID", format!("{API}: the embedding model returned vectors of different sizes; the knowledge base was not changed"), None));
        }
        let mut next = vectors.into_iter();
        for source in &mut fresh {
            for chunk in &mut source.chunks {
                chunk.vector = next.next().unwrap_or_default();
            }
        }
    }
    let indexed = fresh.len();
    let replaced: HashSet<String> = fresh.iter().map(|s| s.path.clone()).collect();
    index.sources.retain(|s| !replaced.contains(&s.path));
    index.sources.extend(fresh);
    index.sources.sort_by(|a, b| a.path.cmp(&b.path));
    let chunks: usize = index.sources.iter().map(|s| s.chunks.len()).sum();
    // An embedding knowledge base is not created by a call that indexed nothing.
    if indexed > 0 || mode == "replace" || loc.file.exists() {
        save(&loc, &index).map_err(Stop::Internal)?;
    }
    let kb_ref = gate.audit_ref("kb", &kb);
    gate.audit.record("rag_update", json!({"kb_ref": kb_ref, "mode": mode, "method": method, "model": index.model, "indexed": indexed, "removed": 0, "chunks": chunks, "skipped": skipped.len()}));
    Ok(json_to_value(&json!({"kb": kb, "mode": mode, "method": method, "indexed": indexed, "chunks": chunks, "removed": 0, "skipped": skipped})))
}

fn search(gate: &mut Gate, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
    const API: &str = "AI.SEARCH";
    let kb = kb_name(gate, API, args)?;
    let query = args.get("query").and_then(Json::as_str).unwrap_or("").to_string();
    let limit = args.get("limit").and_then(Json::as_u64).unwrap_or(5) as usize;
    let seconds = args.get("timeout").and_then(Json::as_u64).unwrap_or(60);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let rag_need = Need { capability: "rag.read".to_string(), scope: gate.program_scope() };
    gate.require(API, &format!("AI.SEARCH(kb=\"{kb}\")"), std::slice::from_ref(&rag_need), meter)?;

    let loc = location(gate, &kb);
    let Some(mut index) = load(&loc).map_err(|e| value_error("E_KB_DAMAGED", format!("{API}: {e}")))? else {
        return Err(value_error("E_KB_NOT_FOUND", format!("{API}: knowledge base `{kb}` has not been created by this program in this workspace")));
    };

    // A source the program may no longer name (its extra path is gone or no longer
    // readable) is simply out: nothing of it is returned.
    // rag.read was decided just above for this call. It is not asked a second time: an
    // approval "for this time only" covers the whole call.
    let mut needs: Vec<Need> = Vec::new();
    let mut usable: Vec<Option<Resolved>> = Vec::new();
    for source in &index.sources {
        // Once found stale, a source stays out until AI.KNOWLEDGE indexes it again.
        if source.stale {
            usable.push(None);
            continue;
        }
        match gate.source(API, &source.path) {
            Ok((r, need)) => {
                if !needs.contains(&need) {
                    needs.push(need);
                }
                usable.push(Some(r));
            }
            Err(Stop::Raise(_)) => usable.push(None),
            Err(other) => return Err(other),
        }
    }
    let embedding = index.method == "embedding";
    if embedding {
        needs.push(Need { capability: "ai.local".to_string(), scope: gate.program_scope() });
    }
    if !needs.is_empty() {
        gate.require(API, &format!("AI.SEARCH(kb=\"{kb}\")"), &needs, meter)?;
    }
    if embedding {
        let (model, fingerprint) = crate::ai::embedding_identity(gate)?;
        if index.model.as_deref() != Some(model.as_str()) || index.model_fingerprint.as_deref() != Some(fingerprint.as_str()) {
            return Err(model_mismatch(API, &kb, index.model.as_deref().unwrap_or("?")));
        }
    }

    // Read a source again and accept it only if it is exactly what was indexed.
    let mut stale_now: Vec<bool> = index.sources.iter().map(|_| false).collect();
    let mut current: HashMap<usize, Option<Vec<char>>> = HashMap::new();
    let mut verify = |gate: &mut Gate, i: usize, sources: &[Source], stale: &mut Vec<bool>, meter: &mut Meter| -> VmResult<Option<Vec<char>>> {
        if let Some(seen) = current.get(&i) {
            return Ok(seen.clone());
        }
        let text = match &usable[i] {
            Some(r) => gate.source_text(r, MAX_SOURCE_BYTES).ok().filter(|t| sha256_hex(t.as_bytes()) == sources[i].sha256),
            None => None,
        };
        if let Some(t) = &text {
            meter.charge(t.len() as u64 / 16 + 1)?;
        } else {
            stale[i] = true;
        }
        let chars = text.map(|t| t.chars().collect::<Vec<char>>());
        current.insert(i, chars.clone());
        Ok(chars)
    };

    // (score, source index, chunk index)
    let mut ranked: Vec<(f64, usize, usize)> = Vec::new();
    if embedding {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let vector = crate::ai::embed_texts(gate, std::slice::from_ref(&query), remaining.max(Duration::from_secs(1)), meter)?.pop().unwrap_or_default();
        for (i, source) in index.sources.iter().enumerate() {
            for (j, chunk) in source.chunks.iter().enumerate() {
                let score = cosine(&vector, &chunk.vector);
                if score > 0.0 {
                    ranked.push((score.min(1.0), i, j));
                }
            }
        }
    } else {
        let mut owners: Vec<(usize, usize)> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        for i in 0..index.sources.len() {
            if Instant::now() > deadline {
                return Err(timeout_stop(API, seconds));
            }
            let Some(chars) = verify(gate, i, &index.sources, &mut stale_now, meter)? else { continue };
            for (j, chunk) in index.sources[i].chunks.iter().enumerate() {
                if chunk.end <= chars.len() && chunk.start < chunk.end {
                    owners.push((i, j));
                    texts.push(chars[chunk.start..chunk.end].iter().collect());
                }
            }
        }
        for (score, owner) in ngram_scores(&query, &texts).into_iter().zip(owners) {
            if score >= NGRAM_MIN_SCORE {
                ranked.push((score, owner.0, owner.1));
            }
        }
    }
    ranked.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));

    let mut out: Vec<Json> = Vec::new();
    for (score, i, j) in ranked {
        if out.len() >= limit {
            break;
        }
        if Instant::now() > deadline {
            return Err(timeout_stop(API, seconds));
        }
        let Some(chars) = verify(gate, i, &index.sources, &mut stale_now, meter)? else { continue };
        let chunk = &index.sources[i].chunks[j];
        if chunk.end > chars.len() || chunk.start >= chunk.end {
            continue;
        }
        let text: String = chars[chunk.start..chunk.end].iter().collect();
        meter.check_str_len(text.chars().count() as u64)?;
        out.push(json!({"text": text, "source": index.sources[i].path, "start": chunk.start, "end": chunk.end, "score": (score * 10000.0).round() / 10000.0, "method": index.method}));
    }
    let _ = verify;

    // Remember which sources turned out to be stale (they stay excluded until re-indexed).
    let mut changed = false;
    for (source, stale) in index.sources.iter_mut().zip(&stale_now) {
        if *stale && !source.stale {
            source.stale = true;
            changed = true;
        }
    }
    if changed {
        // Failing to write the mark changes nothing about what was returned.
        let _ = save(&loc, &index);
    }
    let stale_files = index.sources.iter().filter(|s| s.stale).count();
    let kb_ref = gate.audit_ref("kb", &kb);
    gate.audit.record("rag_search", json!({"kb_ref": kb_ref, "method": index.method, "results": out.len(), "stale_sources": stale_files}));
    Ok(json_to_value(&Json::Array(out)))
}

pub fn api(gate: &mut Gate, id: &str, args: &Map<String, Json>, meter: &mut Meter) -> VmResult<Value> {
    if gate.ctx.is_none() {
        gate.denied(id, "E_NO_WORKSPACE", json!(null));
        return Err(crate::gate::permission("E_NO_WORKSPACE", format!("{id}: a standalone script has no knowledge bases; this needs a program with carat.toml")));
    }
    match id {
        "AI.KNOWLEDGE" => knowledge(gate, args, meter),
        "AI.SEARCH" => search(gate, args, meter),
        _ => Err(Stop::Internal(format!("{id} is not a knowledge-base API"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_cover_the_text_without_overlap_and_within_the_limit() {
        let text = format!("{}\n\n{}\n{}", "あ".repeat(500), "い".repeat(450), "う。".repeat(400));
        let chars: Vec<char> = text.chars().collect();
        let ranges = chunk_ranges(&chars);
        assert!(ranges.len() >= 3);
        let mut last = 0;
        for (a, b) in &ranges {
            assert!(a >= &last && b > a && b - a <= CHUNK_CHARS, "{a}..{b}");
            assert!(!chars[*a].is_whitespace() && !chars[*b - 1].is_whitespace());
            last = *b;
        }
        // The first cut is at the paragraph end, not in the middle of the second paragraph.
        assert_eq!(ranges[0], (0, 500));
        assert_eq!(chunk_ranges(&[]), vec![]);
        assert_eq!(chunk_ranges(&"  \n ".chars().collect::<Vec<_>>()), vec![]);
        assert_eq!(chunk_ranges(&chars), ranges, "deterministic");
    }

    #[test]
    fn ngram_search_ranks_the_chunk_about_the_question_first() {
        let chunks = vec![
            "有給休暇の申請は、取得日の3営業日前までに上長へ申請してください。".to_string(),
            "経費の精算は月末までに領収書を添えて申請してください。".to_string(),
            "在宅勤務の日は始業時に連絡してください。".to_string(),
        ];
        let scores = ngram_scores("有給休暇の申請期限はいつまでですか", &chunks);
        assert!(scores[0] > scores[1] && scores[1] > scores[2], "{scores:?}");
        assert!(scores[0] >= NGRAM_MIN_SCORE && scores.iter().all(|s| (0.0..=1.0).contains(s)));
        // Nothing in common: no score at all. Latin text is matched without regard to case.
        assert_eq!(ngram_scores("zzzz qqqq", &chunks), vec![0.0, 0.0, 0.0]);
        assert!(ngram_scores("INVOICE", &["the invoice total".to_string()])[0] > 0.9);
        assert_eq!(ngram_scores("、。", &chunks), vec![0.0, 0.0, 0.0]);
    }

    #[test]
    fn the_stored_index_holds_no_document_text() {
        let index = Index {
            format: FORMAT,
            kb: "handbook".into(),
            method: "embedding".into(),
            model: Some("m".into()),
            model_fingerprint: Some("f".into()),
            sources: vec![Source { path: "docs/leave.md".into(), sha256: "00".into(), chunks: vec![Chunk { start: 0, end: 5, vector: vec![0.5, -0.25] }], stale: false }],
        };
        let text = serde_json::to_string(&index).unwrap();
        let fields: Vec<&str> = text.split('"').skip(1).step_by(2).collect();
        for f in ["text", "content", "body"] {
            assert!(!fields.contains(&f), "{text}");
        }
        assert_eq!(serde_json::from_str::<Index>(&text).unwrap(), index);
        assert_eq!(cosine(&[1.0, 0.0], &[1.0, 0.0]), 1.0);
        assert_eq!(cosine(&[1.0, 0.0], &[0.0, 1.0]), 0.0);
        assert_eq!(cosine(&[1.0], &[1.0, 2.0]), 0.0);
    }
}
