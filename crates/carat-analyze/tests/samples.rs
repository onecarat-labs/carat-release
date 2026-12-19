//! The contract sample programs must pass the static analyzer unchanged.

mod common;

use std::collections::HashMap;
use std::path::PathBuf;

use common::*;

fn repo(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..").join(rel)
}

fn analyze_file(rel: &str) -> carat_analyze::Analysis {
    let bytes = std::fs::read(repo(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"));
    analyze_bytes(rel, &bytes, &MapLoader(HashMap::new()))
}

const SAMPLES: &[&str] = &[
    "samples/SC01_csv_summary/main.carat",
    "samples/SC02_rag/main.carat",
    "samples/SC03_ai_skill/main.carat",
    "samples/SC04_windows/main.carat",
    "samples/SC05_model_checkpoint/main.carat",
    "samples/SC03_ai_skill/skills/text.find_dates/skill.carat",
    "samples/SC03_ai_skill/skills/text.wordcount/skill.carat",
];

#[test]
fn sample_programs_have_no_diagnostics() {
    for rel in SAMPLES {
        let a = analyze_file(rel);
        assert!(a.diagnostics.is_empty(), "{rel}:\n{}", describe(&a));
        let program = a.program.expect("program");
        assert_eq!(program.entry.name, "__main__");
        assert_eq!(program.entry.file, *rel);
        assert!(program.modules.is_empty());
    }
}

/// The parser fixture predates the semantic rules and breaks two of them on
/// purpose-neutral lines: `time` has no `now` (api/stdlib.json), and
/// `load_notes` assigns `notes`, which is also a module variable (§2.6).
/// Exactly these two are reported; with them corrected nothing is.
#[test]
fn realistic_fixture() {
    let rel = "crates/carat-core/tests/fixtures/realistic.carat";
    let a = analyze_file(rel);
    assert_eq!(codes(&a), [("E_NAME_UNDEFINED".to_string(), 4), ("E_GLOBAL_REQUIRED".to_string(), 11)], "{}", describe(&a));

    let text = std::fs::read_to_string(repo(rel)).unwrap().replace("\r\n", "\n");
    let fixed = text
        .replace("from time import now\n", "from time import time as now\n")
        .replace("    notes = []\n", "    global notes\n    notes = []\n");
    assert_ne!(fixed, text);
    let a = analyze_bytes(rel, fixed.as_bytes(), &MapLoader(HashMap::new()));
    assert!(a.diagnostics.is_empty(), "{}", describe(&a));
}
