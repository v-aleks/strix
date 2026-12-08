//! In-memory report state and artifact writing.
//!
//! This is the Rust counterpart of `strix/report/state.py`, limited to the
//! artifact pipeline: findings, coverage, SARIF, the run record and the
//! executive report. Live UI callbacks, telemetry and MCP status are later
//! phases.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use chrono::{SecondsFormat, Utc};
use serde_json::{json, Map, Value};

use crate::coverage::{build_coverage_document, CoverageEntry};
use crate::sarif::write_sarif;
use crate::writer::{
    render_vulnerability_md, write_executive_report, write_run_record, write_vulnerabilities,
};

/// One filed finding plus the report it belongs to.
pub type Finding = Value;

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Micros, true)
}

/// The empty LLM usage record every synthetic run starts with.
#[must_use]
pub fn empty_llm_usage() -> Value {
    json!({
        "agents": [],
        "cost": 0.0,
        "input_tokens": 0,
        "input_tokens_details": [{"cache_write_tokens": 0, "cached_tokens": 0}],
        "output_tokens": 0,
        "output_tokens_details": [{"reasoning_tokens": 0}],
        "providers": {},
        "request_usage_entries": [],
        "requests": 0,
        "total_tokens": 0,
    })
}

/// Errors raised while writing a report.
#[derive(Debug, thiserror::Error)]
pub enum ReportError {
    /// The filesystem write failed.
    #[error("report write failure: {0}")]
    Io(#[from] std::io::Error),
    /// A finding payload was not an object or missed a required field.
    #[error("invalid finding: {0}")]
    InvalidFinding(String),
}

/// State for one scan's artifacts.
pub struct ReportState {
    run_name: String,
    run_id: String,
    run_dir: PathBuf,
    end_time: Option<String>,
    run_record: Map<String, Value>,
    findings: Vec<Finding>,
    deleted_findings: Vec<Finding>,
    next_id: u64,
    final_scan_result: Option<String>,
    coverage: Vec<CoverageEntry>,
    saved_ids: HashSet<String>,
    /// Where the scan's artifacts are mirrored, when memory is enabled.
    memory: Option<std::sync::Arc<dyn strix_memory::MemorySink>>,
}

impl ReportState {
    /// Create state for `run_name`, writing into `run_dir`.
    #[must_use]
    pub fn new(run_name: &str, run_dir: PathBuf) -> Self {
        let start_time = now_iso();
        let mut run_record = Map::new();
        run_record.insert("run_id".to_owned(), json!(run_name));
        run_record.insert("run_name".to_owned(), json!(run_name));
        run_record.insert("start_time".to_owned(), json!(start_time));
        run_record.insert("end_time".to_owned(), Value::Null);
        run_record.insert("status".to_owned(), json!("running"));
        run_record.insert("auth_mode".to_owned(), json!("api_key"));
        run_record.insert("targets_info".to_owned(), json!([]));
        run_record.insert("llm_usage".to_owned(), empty_llm_usage());
        Self {
            run_name: run_name.to_owned(),
            run_id: run_name.to_owned(),
            run_dir,
            end_time: None,
            run_record,
            findings: Vec::new(),
            deleted_findings: Vec::new(),
            next_id: 1,
            final_scan_result: None,
            coverage: Vec::new(),
            saved_ids: HashSet::new(),
            memory: None,
        }
    }

    /// Mirror the scan's artifacts into the memory store.
    ///
    /// Without a sink the report behaves exactly as before: memory is an
    /// addition to the engine, never a condition for running it.
    pub fn with_memory(&mut self, sink: std::sync::Arc<dyn strix_memory::MemorySink>) {
        self.memory = Some(sink);
    }

    /// Set the run targets.
    pub fn set_targets(&mut self, targets: Value) {
        self.run_record.insert("targets_info".to_owned(), targets);
    }

    /// Set the scan mode.
    pub fn set_scan_mode(&mut self, mode: &str) {
        self.run_record.insert("scan_mode".to_owned(), json!(mode));
    }

    /// Set the scope mode.
    pub fn set_scope_mode(&mut self, mode: &str) {
        self.run_record.insert("scope_mode".to_owned(), json!(mode));
    }

    /// Persist the scan configuration block.
    pub fn set_scan_config(&mut self, config: Value) {
        self.run_record.insert("scan_config".to_owned(), config);
    }

    /// Persist the user instruction.
    pub fn set_instruction(&mut self, instruction: &str) {
        self.run_record
            .insert("instruction".to_owned(), json!(instruction));
    }

    /// Persist the diff-scope block.
    pub fn set_diff_scope(&mut self, scope: Value) {
        self.run_record.insert("diff_scope".to_owned(), scope);
    }

    /// Whether any finding is at or above `threshold`.
    #[must_use]
    pub fn findings_fail(&self, threshold: &str) -> bool {
        let rank = |severity: &str| match severity.to_lowercase().as_str() {
            "critical" => 0,
            "high" => 1,
            "medium" => 2,
            "low" => 3,
            "info" => 4,
            _ => 5,
        };
        let threshold = rank(threshold);
        self.findings.iter().any(|finding| {
            finding
                .get("severity")
                .and_then(Value::as_str)
                .is_none_or(|severity| rank(severity) <= threshold)
        })
    }

    /// Set the final scan result markdown.
    pub fn set_final_scan_result(&mut self, markdown: impl Into<String>) {
        self.final_scan_result = Some(markdown.into());
    }

    /// Record a non-successful stop in `run.json`.
    pub fn set_stopped(&mut self, status: &str, error: Option<&str>) {
        let end = now_iso();
        self.end_time = Some(end.clone());
        self.run_record.insert("end_time".to_owned(), json!(end));
        self.run_record.insert("status".to_owned(), json!(status));
        if let Some(error) = error {
            self.run_record.insert("error".to_owned(), json!(error));
        }
    }

    /// Ensure an executive markdown exists even when the model never called
    /// `finish_scan` (for example after `empty_response` or a turn limit).
    pub fn ensure_final_report(&mut self, status: &str) {
        if self.final_scan_result.is_some() {
            return;
        }
        let mut lines = vec![
            "# Security Scan Summary".to_owned(),
            String::new(),
            format!("Scan stopped with status: `{status}`."),
            String::new(),
            format!("Findings filed: {}", self.findings.len()),
            String::new(),
            "## Findings".to_owned(),
        ];
        if self.findings.is_empty() {
            lines.push("- none".to_owned());
        } else {
            for finding in &self.findings {
                let id = finding.get("id").and_then(Value::as_str).unwrap_or("?");
                let severity = finding
                    .get("severity")
                    .and_then(Value::as_str)
                    .unwrap_or("info")
                    .to_uppercase();
                let title = finding.get("title").and_then(Value::as_str).unwrap_or("");
                lines.push(format!("- {id} [{severity}] {title}"));
            }
        }
        lines.push(String::new());
        lines.push(
            "The agent did not call `finish_scan`; this is a fallback summary of the filed findings."
                .to_owned(),
        );
        self.final_scan_result = Some(lines.join("\n"));
    }

    /// Persist the four `finish_scan` sections as the run's final result.
    pub fn set_scan_results(&mut self, results: Value) {
        let text = |key: &str| {
            results
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned()
        };
        self.final_scan_result = Some(format!(
            "# Executive Summary\n\n{}\n\n# Methodology\n\n{}\n\n# Technical Analysis\n\n{}\n\n# Recommendations\n\n{}",
            text("executive_summary"),
            text("methodology"),
            text("technical_analysis"),
            text("recommendations")
        ));
        self.run_record.insert("scan_results".to_owned(), results);
    }

    /// The run directory.
    #[must_use]
    pub fn run_dir(&self) -> &Path {
        &self.run_dir
    }

    /// The findings filed so far.
    #[must_use]
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// File a finding. Required fields are `title` and `severity`; the id,
    /// timestamp and default `finding_class` are added here.
    ///
    /// # Errors
    ///
    /// Returns [`ReportError::InvalidFinding`] when the payload is not an object
    /// or lacks a title/severity.
    pub fn add_finding(&mut self, payload: Finding) -> Result<String, ReportError> {
        let Value::Object(mut fields) = payload else {
            return Err(ReportError::InvalidFinding(
                "the finding must be a JSON object".to_owned(),
            ));
        };
        let title = fields
            .get("title")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| ReportError::InvalidFinding("title is required".to_owned()))?;
        let title = clean_title(title);
        let severity = fields
            .get("severity")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| ReportError::InvalidFinding("severity is required".to_owned()))?
            .trim()
            .to_lowercase();
        let id = format!("vuln-{:04}", self.next_id);
        self.next_id += 1;
        fields.insert("id".to_owned(), json!(id));
        fields.insert("title".to_owned(), json!(title));
        fields.insert("severity".to_owned(), json!(severity));
        fields.insert("timestamp".to_owned(), json!(crate::now_display()));
        fields
            .entry("finding_class".to_owned())
            .or_insert_with(|| json!("dynamic"));
        let finding = Value::Object(fields);
        self.record_finding(&id, &finding, false);
        self.findings.push(finding);
        Ok(id)
    }

    /// Mirror one coverage entry into the memory store.
    fn record_coverage_entry(
        &self,
        surface: &str,
        risk_area: &str,
        outcome: &str,
        evidence: &str,
        recorded_by: &str,
        updated_at: &str,
    ) {
        let Some(sink) = self.memory.clone() else {
            return;
        };
        let entry_id = format!("{}-{}", self.coverage.len() + 1, surface);
        sink.record(strix_memory::MemoryEvent::Coverage(
            strix_memory::CoverageRecord {
                run_id: self.run_id.clone(),
                entry_id,
                surface: surface.to_owned(),
                risk_area: risk_area.to_owned(),
                outcome: outcome.to_owned(),
                evidence: evidence.to_owned(),
                recorded_by: recorded_by.to_owned(),
                previous_outcomes: None,
                updated_at: updated_at.to_owned(),
            },
        ));
    }

    /// Mirror one finding into the memory store.
    fn record_finding(&self, finding_id: &str, finding: &Value, deleted: bool) {
        let Some(sink) = self.memory.clone() else {
            return;
        };
        let text = |key: &str| {
            finding
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_default()
        };
        let optional = |key: &str| {
            finding
                .get(key)
                .and_then(Value::as_str)
                .map(str::to_owned)
                .filter(|value| !value.is_empty())
        };
        sink.record(strix_memory::MemoryEvent::Finding(
            strix_memory::FindingRecord {
                run_id: self.run_id.clone(),
                finding_id: finding_id.to_owned(),
                title: text("title"),
                severity: text("severity"),
                finding_class: text("finding_class"),
                target: optional("target"),
                description: text("description"),
                impact: optional("impact"),
                evidence: optional("evidence"),
                remediation: optional("remediation_steps"),
                cvss: finding.get("cvss").and_then(Value::as_f64),
                cwe: optional("cwe"),
                cve: optional("cve"),
                code_locations: finding
                    .get("code_locations")
                    .and_then(Value::as_array)
                    .cloned(),
                agent_id: optional("agent_id"),
                agent_name: optional("agent_name"),
                deleted,
                update_history: finding
                    .get("update_history")
                    .and_then(Value::as_array)
                    .cloned(),
                created_at: crate::now_display(),
                updated_at: crate::now_display(),
            },
        ));
    }

    /// Record one covered surface.
    pub fn record_coverage(
        &mut self,
        surface: &str,
        risk_area: &str,
        outcome: &str,
        evidence: &str,
        recorded_by: &str,
    ) {
        let now = crate::now_display();
        self.record_coverage_entry(surface, risk_area, outcome, evidence, recorded_by, &now);
        self.coverage.push(CoverageEntry {
            surface: surface.to_owned(),
            risk_area: risk_area.to_owned(),
            outcome: outcome.to_owned(),
            evidence: evidence.to_owned(),
            recorded_by: recorded_by.to_owned(),
            recorded_at: now.clone(),
            updated_at: now,
            previous_outcomes: Vec::new(),
        });
    }

    /// Find a finding by id.
    #[must_use]
    pub fn finding(&self, id: &str) -> Option<&Finding> {
        self.findings
            .iter()
            .find(|finding| finding.get("id").and_then(Value::as_str) == Some(id))
    }

    /// Replace the finding list (used to roll back a failed delete).
    pub fn set_findings(&mut self, findings: Vec<Finding>) {
        self.findings = findings;
    }

    /// Merge replacement fields into a finding and append an audit entry.
    ///
    /// # Errors
    ///
    /// Returns [`ReportError::InvalidFinding`] when the id is unknown or a
    /// replacement field is not an object.
    pub fn update_finding(
        &mut self,
        id: &str,
        fields: Value,
        reason: &str,
    ) -> Result<Finding, ReportError> {
        let Value::Object(changes) = fields else {
            return Err(ReportError::InvalidFinding(
                "update fields must be an object".to_owned(),
            ));
        };
        let index = self
            .findings
            .iter()
            .position(|finding| finding.get("id").and_then(Value::as_str) == Some(id))
            .ok_or_else(|| ReportError::InvalidFinding(format!("finding {id} was not found")))?;
        let previous = self.findings[index].clone();
        let Some(object) = self.findings[index].as_object_mut() else {
            return Err(ReportError::InvalidFinding(
                "finding is not an object".to_owned(),
            ));
        };
        let mut replaced = Vec::new();
        for (key, value) in changes {
            if key == "id" || key == "timestamp" || value.is_null() {
                continue;
            }
            object.insert(key.clone(), value);
            replaced.push(key);
        }
        // Drop reasoning that described a field which has now been replaced.
        for (field, dependent) in [
            ("severity", "severity_change_conditions"),
            ("confidence", "confidence_rationale"),
            ("cvss", "cvss_breakdown"),
            ("code_locations", "fix_verification"),
        ] {
            if replaced.iter().any(|key| key == field)
                && !replaced.iter().any(|key| key == dependent)
            {
                object.remove(dependent);
            }
        }
        let mut history = previous
            .get("update_history")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        history.push(json!({
            "timestamp": crate::now_display(),
            "agent_name": "Root Agent",
            "fields": replaced,
            "reason": reason,
        }));
        object.insert("update_history".to_owned(), Value::Array(history));
        let revised = self.findings[index].clone();
        self.record_finding(id, &revised, false);
        Ok(revised)
    }

    /// Record the run's LLM usage in `run.json`.
    pub fn set_llm_usage(&mut self, input_tokens: u64, output_tokens: u64, requests: u64) {
        let mut usage = empty_llm_usage();
        usage["input_tokens"] = json!(input_tokens);
        usage["output_tokens"] = json!(output_tokens);
        usage["total_tokens"] = json!(input_tokens + output_tokens);
        usage["requests"] = json!(requests);
        self.run_record.insert("llm_usage".to_owned(), usage);
    }

    /// Update the live progress fields used by incremental saves.
    pub fn set_progress(
        &mut self,
        turns: u32,
        input_tokens: u64,
        output_tokens: u64,
        status: &str,
    ) {
        self.run_record.insert("turns".to_owned(), json!(turns));
        self.run_record.insert("status".to_owned(), json!(status));
        let mut usage = empty_llm_usage();
        usage["input_tokens"] = json!(input_tokens);
        usage["output_tokens"] = json!(output_tokens);
        usage["total_tokens"] = json!(input_tokens + output_tokens);
        usage["requests"] = json!(turns);
        self.run_record.insert("llm_usage".to_owned(), usage);
    }

    /// Remove a finding, keeping its id out of circulation.
    ///
    /// # Errors
    ///
    /// Returns [`ReportError::InvalidFinding`] when no finding has that id.
    pub fn delete_finding(&mut self, id: &str) -> Result<(), ReportError> {
        let Some(index) = self
            .findings
            .iter()
            .position(|finding| finding.get("id").and_then(Value::as_str) == Some(id))
        else {
            return Err(ReportError::InvalidFinding(format!(
                "finding {id} was not found"
            )));
        };
        let removed = self.findings.remove(index);
        self.saved_ids.remove(id);
        self.record_finding(id, &removed, true);
        self.deleted_findings.push(removed);
        Ok(())
    }

    /// Write every artifact, marking the run complete when asked.
    ///
    /// # Errors
    ///
    /// Returns [`ReportError`] when an artifact cannot be written.
    pub fn save(&mut self, mark_complete: bool) -> Result<(), ReportError> {
        if mark_complete {
            let end = now_iso();
            self.end_time = Some(end.clone());
            self.run_record.insert("end_time".to_owned(), json!(end));
            self.run_record
                .insert("status".to_owned(), json!("completed"));
        }
        std::fs::create_dir_all(&self.run_dir)?;

        let coverage = build_coverage_document(&self.run_record, &self.coverage, &self.findings);
        crate::coverage::write_coverage(&self.run_dir, &coverage)?;

        if let Some(final_result) = self.final_scan_result.as_ref() {
            write_executive_report(&self.run_dir, final_result)?;
        }

        if !self.findings.is_empty() || !self.deleted_findings.is_empty() {
            write_vulnerabilities(&self.run_dir, &self.findings, &mut self.saved_ids)?;
        }

        let sarif = crate::sarif::build_sarif_document(
            &self.findings,
            Some(crate::STRIX_VERSION),
            None,
            Some(&coverage),
        );
        write_sarif(&self.run_dir, &sarif)?;

        write_run_record(&self.run_dir, &Value::Object(self.run_record.clone()))?;
        Ok(())
    }

    /// The record as it was last written.
    #[must_use]
    pub fn run_record(&self) -> Value {
        Value::Object(self.run_record.clone())
    }

    /// The run identifier.
    #[must_use]
    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    /// The run name.
    #[must_use]
    pub fn run_name(&self) -> &str {
        &self.run_name
    }
}

/// Collapse control characters and whitespace in a finding title.
#[must_use]
pub fn clean_title(title: &str) -> String {
    title
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Render one finding as markdown.
#[must_use]
pub fn vulnerability_markdown(finding: &Finding) -> String {
    render_vulnerability_md(finding)
}
