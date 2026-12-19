//! Developer tool for the contract files.
//!   cargo run -p carat-contract --bin carat-contract -- check       # report every inconsistency
//!   cargo run -p carat-contract --bin carat-contract -- gen-smoke   # regenerate tests/api_smoke_matrix.json

use std::process::ExitCode;

use carat_contract as cc;
use serde_json::Value;

fn load(path: &std::path::Path) -> Option<Value> {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok())
}

fn main() -> ExitCode {
    let root = cc::repo_root();
    let catalog = cc::catalog();
    let smoke_path = root.join("tests/api_smoke_matrix.json");
    match std::env::args().nth(1).as_deref() {
        Some("gen-smoke") => {
            let existing = load(&smoke_path);
            let matrix = cc::generate_smoke_matrix(&catalog, existing.as_ref());
            if let Err(e) = std::fs::write(&smoke_path, cc::render_json(&matrix)) {
                eprintln!("cannot write {}: {e}", smoke_path.display());
                return ExitCode::from(1);
            }
            println!("wrote {} ({} rows)", smoke_path.display(), matrix["tests"].as_array().map(Vec::len).unwrap_or(0));
            ExitCode::SUCCESS
        }
        Some("check") => {
            let errors = cc::errors_contract();
            let stdlib = cc::stdlib();
            let mut problems = Vec::new();
            problems.extend(cc::check_catalog(&catalog, &errors));
            problems.extend(cc::check_errors_contract(&errors));
            problems.extend(cc::check_stdlib(&stdlib));
            problems.extend(cc::check_cli(&cc::cli_contract()));
            for dir in cc::sample_dirs() {
                problems.extend(cc::check_sample(&dir, &catalog, &stdlib).problems);
            }
            match load(&root.join("tests/acceptance_cases.json")) {
                Some(cases) => problems.extend(cc::check_acceptance(&cases)),
                None => problems.push("tests/acceptance_cases.json is missing or invalid".into()),
            }
            match load(&smoke_path) {
                Some(matrix) => {
                    problems.extend(cc::check_smoke_matrix(&matrix));
                    if cc::render_json(&cc::generate_smoke_matrix(&catalog, Some(&matrix))) != cc::render_json(&matrix) {
                        problems.push("tests/api_smoke_matrix.json is out of date: run gen-smoke".into());
                    }
                }
                None => problems.push("tests/api_smoke_matrix.json is missing or invalid".into()),
            }
            for p in &problems {
                println!("PROBLEM {p}");
            }
            println!("{} problem(s)", problems.len());
            if problems.is_empty() { ExitCode::SUCCESS } else { ExitCode::from(1) }
        }
        _ => {
            eprintln!("usage: carat-contract <check|gen-smoke>");
            ExitCode::from(2)
        }
    }
}
