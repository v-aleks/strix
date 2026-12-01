//! `coverage.json`: the negative space of a scan.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::{json, Map, Value};

use crate::ReportError;

/// The schema version of the coverage document.
pub const COVERAGE_SCHEMA_VERSION: u32 = 1;

/// One covered surface as the agent reported it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverageEntry {
    /// The endpoint, route, file or component reviewed.
    pub surface: String,
    /// The risk class the surface was tested for.
    pub risk_area: String,
    /// One of the five ledger outcomes.
    pub outcome: String,
    /// How the outcome is known.
    pub evidence: String,
    /// The agent that recorded it.
    pub recorded_by: String,
    /// When it was recorded.
    pub recorded_at: String,
    /// When it was last updated.
    pub updated_at: String,
    /// Previous outcomes, when the row was revised.
    pub previous_outcomes: Vec<String>,
}

/// Human labels for the ledger outcomes.
#[must_use]
pub fn outcome_label(outcome: &str) -> &'static str {
    match outcome {
        "reported" => "Finding reported",
        "no_issue_found" => "No issue identified",
        "ruled_out" => "Ruled out",
        "not_applicable" => "Not applicable",
        "needs_follow_up" => "Requires further review",
        _ => "",
    }
}

/// Build the coverage document.
#[must_use]
pub fn build_coverage_document(
    run_record: &Map<String, Value>,
    entries: &[CoverageEntry],
    findings: &[Value],
) -> Value {
    let ledger: Vec<Value> = entries
        .iter()
        .map(|entry| {
            json!({
                "surface": entry.surface,
                "risk_area": entry.risk_area,
                "outcome": entry.outcome,
                "outcome_label": outcome_label(&entry.outcome),
                "evidence": entry.evidence,
                "recorded_by": entry.recorded_by,
                "recorded_at": entry.recorded_at,
                "updated_at": entry.updated_at,
                "previous_outcomes": entry.previous_outcomes,
                "source": "agent_reported",
            })
        })
        .collect();

    let mut outcomes: BTreeMap<String, u32> = BTreeMap::new();
    let mut gaps = Vec::new();
    for entry in entries {
        *outcomes.entry(entry.outcome.clone()).or_insert(0) += 1;
        if entry.outcome == "needs_follow_up" {
            gaps.push(json!({
                "detail": entry.evidence,
                "kind": "needs_follow_up",
                "risk_area": entry.risk_area,
                "surface": entry.surface,
            }));
        }
    }
    let outcomes: Map<String, Value> = outcomes
        .into_iter()
        .map(|(key, value)| (key, json!(value)))
        .collect();

    json!({
        "schema_version": COVERAGE_SCHEMA_VERSION,
        "generated_at": crate::now_display(),
        "run_id": run_record.get("run_id").cloned().unwrap_or(Value::Null),
        "run_name": run_record.get("run_name").cloned().unwrap_or(Value::Null),
        "scope": {
            "targets": run_record.get("targets_info").cloned().unwrap_or_else(|| json!([])),
            "scan_mode": run_record.get("scan_mode").cloned().unwrap_or(Value::Null),
            "scope_mode": run_record.get("scope_mode").cloned().unwrap_or(Value::Null),
            "diff_scope": run_record.get("diff_scope").cloned().unwrap_or(Value::Null),
            "instruction": run_record.get("instruction").cloned().unwrap_or_else(|| json!("")),
        },
        "summary": {
            "surfaces_reviewed": ledger.len(),
            "outcomes": outcomes,
            "findings_filed": findings.len(),
            "gaps": gaps.len(),
        },
        "machine_observed": {
            "agents": [],
            "skills_exercised": [],
            "findings_filed": findings.len(),
            "source": "runtime",
        },
        "completeness": {
            "caveats": [],
            "complete": true,
            "exit_reason": Value::Null,
            "scan_status": run_record.get("status").cloned().unwrap_or_else(|| json!("running")),
        },
        "entries": ledger,
        "gaps": gaps,
    })
}

/// Write `coverage.json`.
///
/// # Errors
///
/// Returns [`ReportError::Io`] when the write fails.
pub fn write_coverage(run_dir: &Path, document: &Value) -> Result<(), ReportError> {
    let json = serde_json::to_string_pretty(document).map_err(std::io::Error::other)?;
    std::fs::write(run_dir.join("coverage.json"), json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_needs_follow_up_row_becomes_a_gap() {
        let mut record = Map::new();
        record.insert("run_id".to_owned(), json!("run"));
        record.insert("run_name".to_owned(), json!("run"));
        record.insert("targets_info".to_owned(), json!([]));
        let entry = CoverageEntry {
            surface: "ws".to_owned(),
            risk_area: "authn".to_owned(),
            outcome: "needs_follow_up".to_owned(),
            evidence: "unknown".to_owned(),
            recorded_by: "Root Agent".to_owned(),
            recorded_at: "t".to_owned(),
            updated_at: "t".to_owned(),
            previous_outcomes: Vec::new(),
        };
        let document = build_coverage_document(&record, &[entry], &[]);
        assert_eq!(document["gaps"][0]["kind"], "needs_follow_up");
        assert_eq!(document["summary"]["gaps"], 1);
        assert_eq!(
            document["entries"][0]["outcome_label"],
            "Requires further review"
        );
    }
}
