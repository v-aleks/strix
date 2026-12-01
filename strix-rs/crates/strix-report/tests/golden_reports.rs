#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(
    clippy::missing_panics_doc,
    clippy::missing_errors_doc,
    clippy::too_many_lines
)]

//! The golden scenarios exported from the Python engine.
//!
//! Every scenario directory carries `input.json` (findings/coverage) and the
//! Python artifacts. The Rust pipeline is driven from the same input and its
//! output is compared after normalizing timestamps and run ids.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use strix_report::ReportState;

const TIMESTAMP: &str = "<TIMESTAMP>";
const RUN_ID: &str = "<RUN_ID>";
const END_TIME: &str = "<END_TIME>";

fn fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../strix-contracts/tests/fixtures/golden")
}

fn scenario_dirs(root: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .expect("fixtures")
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.join("input.json").is_file())
        .collect();
    dirs.sort();
    dirs
}

fn normalize(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if matches!(
                    key.as_str(),
                    "timestamp"
                        | "created_at"
                        | "updated_at"
                        | "deleted_at"
                        | "filed_at"
                        | "generated_at"
                        | "recorded_at"
                        | "start_time"
                        | "process_start_time"
                ) && child.is_string()
                {
                    *child = json!(TIMESTAMP);
                } else if key == "run_id" && child.is_string() {
                    *child = json!(RUN_ID);
                } else if key == "end_time" && child.is_string() {
                    *child = json!(END_TIME);
                } else {
                    normalize(child);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize),
        _ => {}
    }
}

fn normalize_text(text: &str, timestamps: &BTreeSet<String>) -> String {
    text.lines()
        .map(|line| {
            if line.starts_with("**Found:**") {
                format!("**Found:** {TIMESTAMP}")
            } else if line.starts_with("**Generated:**") {
                format!("**Generated:** {TIMESTAMP}")
            } else {
                let mut line = line.to_owned();
                for timestamp in timestamps {
                    line = line.replace(timestamp, TIMESTAMP);
                }
                line
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_json(path: &Path) -> Value {
    let text = std::fs::read_to_string(path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

#[test]
fn at_least_forty_golden_scenarios_are_pinned() {
    let root = fixture_root();
    let manifest = read_json(&root.join("manifest.json"));
    let count = manifest["scenarios"].as_array().expect("scenarios").len();
    assert!(count >= 40, "expected 40+ scenarios, found {count}");
    assert_eq!(
        scenario_dirs(&root).len(),
        count - 1,
        "tool-schemas is not a directory"
    );
}

#[test]
fn every_golden_scenario_matches_the_python_artifacts() {
    let root = fixture_root();
    let temp = std::env::temp_dir().join(format!("strix-report-golden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);

    for scenario_dir in scenario_dirs(&root) {
        let input = read_json(&scenario_dir.join("input.json"));
        let name = input["name"].as_str().expect("scenario name");
        let run_dir = temp.join(name);
        let mut state = ReportState::new(name, run_dir.clone());
        state.set_targets(json!([{"target": "https://example.test/app", "type": "url"}]));
        state.set_scan_mode("quick");
        state.set_scope_mode("auto");
        state.set_final_scan_result("# Executive Summary\n\nNo critical issues remain open.\n\n# Methodology\n\nAutomated review of every reachable surface.\n\n# Technical Analysis\n\nSee the individual findings.\n\n# Recommendations\n\nFix the findings above.\n");

        let mut timestamps = BTreeSet::new();
        for finding in input["findings"].as_array().expect("findings") {
            let id = state.add_finding(finding.clone()).expect("a finding");
            let filed = state
                .findings()
                .iter()
                .find(|finding| finding["id"] == id)
                .and_then(|finding| finding["timestamp"].as_str())
                .expect("timestamp")
                .to_owned();
            timestamps.insert(filed);
        }
        for entry in input["coverage"].as_array().expect("coverage") {
            state.record_coverage(
                entry["surface"].as_str().expect("surface"),
                entry["risk_area"].as_str().expect("risk area"),
                entry["outcome"].as_str().expect("outcome"),
                entry["evidence"].as_str().expect("evidence"),
                "Root Agent",
            );
        }
        state.save(true).expect("artifacts");

        let fixture = scenario_dir;
        for artifact in [
            "run.json",
            "vulnerabilities.json",
            "findings.sarif",
            "coverage.json",
        ] {
            let actual = run_dir.join(artifact);
            let expected = fixture.join(artifact);
            if !expected.is_file() {
                assert!(!actual.is_file(), "{artifact} must not exist for {name}");
                continue;
            }
            let mut actual_value = read_json(&actual);
            normalize(&mut actual_value);
            assert_eq!(
                actual_value,
                read_json(&expected),
                "{artifact} differs in {name}"
            );
        }

        let expected_md = fixture.join("vulnerabilities");
        if expected_md.is_dir() {
            for entry in std::fs::read_dir(&expected_md).expect("fixture dir") {
                let path = entry.expect("entry").path();
                let file = path.file_name().expect("name").to_str().expect("utf8");
                let actual = std::fs::read_to_string(run_dir.join("vulnerabilities").join(file))
                    .expect("actual markdown");
                let expected = std::fs::read_to_string(&path).expect("fixture markdown");
                assert_eq!(
                    normalize_text(&actual, &timestamps),
                    normalize_text(&expected, &timestamps),
                    "vulnerabilities/{file} differs in {name}"
                );
            }
        }

        let expected_csv = fixture.join("vulnerabilities.csv");
        if expected_csv.is_file() {
            let actual = std::fs::read_to_string(run_dir.join("vulnerabilities.csv")).expect("csv");
            let expected = std::fs::read_to_string(&expected_csv).expect("csv");
            assert_eq!(
                normalize_text(&actual, &timestamps),
                normalize_text(&expected, &timestamps),
                "vulnerabilities.csv differs in {name}"
            );
        }
    }

    let _ = std::fs::remove_dir_all(temp);
}
