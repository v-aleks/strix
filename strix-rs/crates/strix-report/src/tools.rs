//! Report tools: file, revise, withdraw and read findings.
//!
//! Schemas come from the Python golden fixture. This is the tool-facing half of
//! `strix/tools/reporting/tool.py`; deduplication is deterministic (same
//! normalized title and target) rather than the Python LLM pass.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use strix_tools::fixture::fixture_spec;
use strix_tools::{Tool, ToolContext, ToolRegistry, ToolResponse, ToolSpec};

use crate::state::{ReportError, ReportState};

const TOOL_NAMES: [&str; 6] = [
    "create_vulnerability_report",
    "create_dependency_report",
    "update_vulnerability_report",
    "delete_vulnerability_report",
    "list_reports",
    "get_report",
];

const REQUIRED_TEXT: [(&str, &str); 10] = [
    ("title", "Title cannot be empty"),
    ("description", "Description cannot be empty"),
    ("impact", "Impact cannot be empty"),
    ("target", "Target cannot be empty"),
    ("technical_analysis", "Technical analysis cannot be empty"),
    ("poc_description", "PoC description cannot be empty"),
    ("poc_script_code", "PoC script/code is REQUIRED"),
    ("remediation_steps", "Remediation steps cannot be empty"),
    ("evidence", "Evidence cannot be empty"),
    ("assumptions", "Assumptions cannot be empty"),
];

const CVSS_METRICS: [(&str, [&str; 4]); 8] = [
    ("attack_vector", ["N", "A", "L", "P"]),
    ("attack_complexity", ["L", "H", "", ""]),
    ("privileges_required", ["N", "L", "H", ""]),
    ("user_interaction", ["N", "R", "", ""]),
    ("scope", ["U", "C", "", ""]),
    ("confidentiality", ["N", "L", "H", ""]),
    ("integrity", ["N", "L", "H", ""]),
    ("availability", ["N", "L", "H", ""]),
];

/// Shared report tool state.
#[derive(Clone)]
pub struct ReportToolset {
    state: Arc<Mutex<ReportState>>,
}

impl ReportToolset {
    /// Build the toolset around one run's report state.
    #[must_use]
    pub fn new(state: ReportState) -> Self {
        Self {
            state: Arc::new(Mutex::new(state)),
        }
    }

    /// The shared report state, for the CLI to record usage or final results.
    #[must_use]
    pub fn state(&self) -> Arc<Mutex<ReportState>> {
        Arc::clone(&self.state)
    }

    /// Add the report tools to a registry.
    pub fn register_into(&self, registry: &mut ToolRegistry) {
        for name in TOOL_NAMES {
            if let Some(spec) = fixture_spec(name) {
                registry.register(Arc::new(ReportTool {
                    spec,
                    kind: ReportToolKind::from_name(name),
                    state: Arc::clone(&self.state),
                }));
            }
        }
    }

    /// The report tools as a registry.
    #[must_use]
    pub fn registry(&self) -> ToolRegistry {
        let mut registry = ToolRegistry::core();
        self.register_into(&mut registry);
        registry
    }
}

/// Register the report tools on an existing registry.
#[must_use]
pub fn report_registry(state: ReportState) -> ToolRegistry {
    ReportToolset::new(state).registry()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReportToolKind {
    CreateDynamic,
    CreateDependency,
    Update,
    Delete,
    List,
    Get,
}

impl ReportToolKind {
    fn from_name(name: &str) -> Self {
        match name {
            "create_vulnerability_report" => Self::CreateDynamic,
            "create_dependency_report" => Self::CreateDependency,
            "update_vulnerability_report" => Self::Update,
            "delete_vulnerability_report" => Self::Delete,
            "list_reports" => Self::List,
            _ => Self::Get,
        }
    }
}

struct ReportTool {
    spec: ToolSpec,
    kind: ReportToolKind,
    state: Arc<Mutex<ReportState>>,
}

#[async_trait]
impl Tool for ReportTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, args: &Value, _context: &ToolContext) -> ToolResponse {
        let result = match self.kind {
            ReportToolKind::CreateDynamic => self.create_dynamic(args),
            ReportToolKind::CreateDependency => self.create_dependency(args),
            ReportToolKind::Update => self.update(args),
            ReportToolKind::Delete => self.delete(args),
            ReportToolKind::List => self.list(args),
            ReportToolKind::Get => self.get(args),
        };
        match result {
            Ok(value) => ToolResponse::success(value.to_string()),
            Err(error) => ToolResponse::error(error.clone()),
        }
    }
}

impl ReportTool {
    fn with_state<T>(
        &self,
        f: impl FnOnce(&mut ReportState) -> Result<T, ReportError>,
    ) -> Result<T, String> {
        let mut state = self.state.lock().map_err(|_| "report state is poisoned")?;
        f(&mut state).map_err(|error| error.to_string())
    }

    fn create_dynamic(&self, args: &Value) -> Result<Value, String> {
        let mut errors = Vec::new();
        for (field, message) in REQUIRED_TEXT {
            if text(args, field).is_none() {
                errors.push(message.to_owned());
            }
        }
        let confidence = text(args, "confidence").unwrap_or_default().to_lowercase();
        if !matches!(confidence.as_str(), "high" | "medium" | "low") {
            errors.push(format!("Invalid confidence: {confidence:?}"));
        }
        let fix_effort = text(args, "fix_effort").unwrap_or_default().to_lowercase();
        if !matches!(fix_effort.as_str(), "trivial" | "low" | "medium" | "high") {
            errors.push(format!("Invalid fix_effort: {fix_effort:?}"));
        }
        if text(args, "counterevidence").is_none() {
            errors.push("Counterevidence cannot be empty".to_owned());
        }
        if text(args, "severity_change_conditions").is_none() {
            errors.push("severity_change_conditions cannot be empty".to_owned());
        }
        if confidence != "high" && text(args, "confidence_rationale").is_none() {
            errors.push("confidence_rationale is required when confidence is not high".to_owned());
        }
        let breakdown = args.get("cvss_breakdown").cloned().unwrap_or(Value::Null);
        let (cvss, severity) = match cvss_score(&breakdown) {
            Ok(value) => value,
            Err(error) => {
                errors.push(error);
                (0.0, "info".to_owned())
            }
        };
        let locations = normalize_locations(args.get("code_locations"));
        if let Some(locations) = locations.as_ref() {
            errors.extend(validate_locations(locations));
        }
        let cve = normalize_id(text(args, "cve").as_deref(), "CVE");
        let cwe = normalize_id(text(args, "cwe").as_deref(), "CWE");
        if let Some(error) = cve.as_ref().err() {
            errors.push(error.clone());
        }
        if let Some(error) = cwe.as_ref().err() {
            errors.push(error.clone());
        }
        if !errors.is_empty() {
            return Ok(validation_error(&errors));
        }

        let mut fields = Map::new();
        for (key, _) in REQUIRED_TEXT {
            if let Some(value) = text(args, key) {
                fields.insert(key.to_owned(), json!(value));
            }
        }
        for key in [
            "confidence",
            "confidence_rationale",
            "severity_change_conditions",
            "fix_effort",
            "counterevidence",
            "endpoint",
            "method",
            "fix_verification",
            "fix_pr_body",
        ] {
            if let Some(value) = text(args, key) {
                fields.insert(key.to_owned(), json!(value));
            }
        }
        if let Some(value) = args
            .get("http_exchange_ids")
            .filter(|value| !value.is_null())
        {
            fields.insert("http_exchange_ids".to_owned(), value.clone());
        }
        fields.insert("severity".to_owned(), json!(severity));
        fields.insert("cvss".to_owned(), json!(cvss));
        fields.insert("cvss_breakdown".to_owned(), breakdown);
        fields.insert("finding_class".to_owned(), json!("dynamic"));
        match cve {
            Ok(value) if !value.is_empty() => {
                fields.insert("cve".to_owned(), json!(value));
            }
            Err(error) => errors.push(error),
            _ => {}
        }
        match cwe {
            Ok(value) if !value.is_empty() => {
                fields.insert("cwe".to_owned(), json!(value));
            }
            Err(error) => errors.push(error),
            _ => {}
        }
        if let Some(locations) = locations {
            fields.insert("code_locations".to_owned(), Value::Array(locations));
        }
        self.persist(fields, || json!({"success": true}))
    }

    fn create_dependency(&self, args: &Value) -> Result<Value, String> {
        let mut errors = Vec::new();
        for field in [
            "title",
            "description",
            "target",
            "cve",
            "package_name",
            "installed_version",
            "impact",
            "remediation_steps",
            "assumptions",
            "package_ecosystem",
        ] {
            if text(args, field).is_none() {
                errors.push(format!("{field} cannot be empty"));
            }
        }
        let advisory = args.get("advisory_cvss").and_then(Value::as_f64);
        let Some(advisory) = advisory else {
            errors.push("advisory_cvss must be a number".to_owned());
            return Ok(validation_error(&errors));
        };
        let cve = normalize_id(text(args, "cve").as_deref(), "CVE");
        if let Err(error) = cve.as_ref() {
            errors.push((*error).clone());
        }
        if !errors.is_empty() {
            return Ok(validation_error(&errors));
        }
        let severity = severity_for_score(advisory);
        let mut fields = Map::new();
        for key in [
            "title",
            "description",
            "target",
            "impact",
            "remediation_steps",
            "assumptions",
            "technical_analysis",
            "fix_verification",
            "cwe",
        ] {
            if let Some(value) = text(args, key) {
                fields.insert(key.to_owned(), json!(value));
            }
        }
        if let Ok(cve) = cve {
            if !cve.is_empty() {
                fields.insert("cve".to_owned(), json!(cve));
            }
        }
        fields.insert("severity".to_owned(), json!(severity));
        fields.insert("cvss".to_owned(), json!(advisory));
        fields.insert("finding_class".to_owned(), json!("dependency_cve"));
        let mut metadata = Map::new();
        for (key, output) in [
            ("package_name", "package_name"),
            ("package_ecosystem", "package_ecosystem"),
            ("installed_version", "installed_version"),
            ("fixed_version", "fixed_version"),
            ("introduced_by", "introduced_by"),
            ("dependency_path", "dependency_path"),
            ("manifest_path", "manifest_path"),
            ("reachability", "reachability"),
            ("reachability_evidence", "reachability_evidence"),
            ("contextual_cvss_vector", "contextual_cvss_vector"),
            ("contextual_cvss_reasoning", "contextual_cvss_reasoning"),
        ] {
            if let Some(value) = text(args, key) {
                metadata.insert(output.to_owned(), json!(value));
            }
        }
        if let Some(value) = args.get("advisory_cvss") {
            metadata.insert("advisory_cvss".to_owned(), value.clone());
        }
        if let Some(value) = args
            .get("contextual_cvss_breakdown")
            .filter(|value| !value.is_null())
        {
            metadata.insert("contextual_cvss_breakdown".to_owned(), value.clone());
        }
        fields.insert("dependency_metadata".to_owned(), Value::Object(metadata));
        if let Some(locations) = normalize_locations(args.get("code_locations")) {
            fields.insert("code_locations".to_owned(), Value::Array(locations));
        }
        self.persist(fields, || json!({"success": true}))
    }

    fn update(&self, args: &Value) -> Result<Value, String> {
        let report_id = text(args, "report_id").ok_or("report_id is required")?;
        let reason = text(args, "update_reason").ok_or("update_reason is required")?;
        let mut changes = Map::new();
        for key in [
            "title",
            "description",
            "impact",
            "target",
            "technical_analysis",
            "poc_description",
            "poc_script_code",
            "remediation_steps",
            "evidence",
            "assumptions",
            "counterevidence",
            "confidence_rationale",
            "severity_change_conditions",
            "endpoint",
            "method",
            "fix_verification",
            "fix_pr_body",
            "contextual_cvss_reasoning",
        ] {
            if let Some(value) = text(args, key) {
                changes.insert(key.to_owned(), json!(value));
            }
        }
        for key in ["confidence", "fix_effort"] {
            if let Some(value) = text(args, key) {
                changes.insert(key.to_owned(), json!(value.to_lowercase()));
            }
        }
        if let Some(cve) = text(args, "cve") {
            if let Ok(cve) = normalize_id(Some(&cve), "CVE") {
                changes.insert("cve".to_owned(), json!(cve));
            }
        }
        if let Some(cwe) = text(args, "cwe") {
            if let Ok(cwe) = normalize_id(Some(&cwe), "CWE") {
                changes.insert("cwe".to_owned(), json!(cwe));
            }
        }
        if let Some(breakdown) = args.get("cvss_breakdown").filter(|value| !value.is_null()) {
            let (cvss, severity) = cvss_score(breakdown).map_err(|error| error.clone())?;
            changes.insert("cvss_breakdown".to_owned(), breakdown.clone());
            changes.insert("cvss".to_owned(), json!(cvss));
            changes.insert("severity".to_owned(), json!(severity));
        }
        if let Some(locations) = normalize_locations(args.get("code_locations")) {
            changes.insert("code_locations".to_owned(), Value::Array(locations));
        }
        if let Some(ids) = args
            .get("http_exchange_ids")
            .filter(|value| !value.is_null())
        {
            changes.insert("http_exchange_ids".to_owned(), ids.clone());
        }
        let updated = self.with_state(|state| {
            state.update_finding(&report_id, Value::Object(changes), &reason)
        })?;
        self.save()?;
        Ok(json!({"success": true, "report_id": report_id, "report": updated}))
    }

    fn delete(&self, args: &Value) -> Result<Value, String> {
        let report_id = text(args, "report_id").ok_or("report_id is required")?;
        let _reason = text(args, "delete_reason").ok_or("delete_reason is required")?;
        let snapshot = self.with_state(|state| Ok(state.findings().to_vec()))?;
        self.with_state(|state| state.delete_finding(&report_id))?;
        if let Err(error) = self.save() {
            let _ = self.with_state(|state| {
                state.set_findings(snapshot);
                Ok(())
            });
            return Err(format!("failed to persist the deletion: {error}"));
        }
        Ok(json!({"success": true, "report_id": report_id, "message": "Report withdrawn"}))
    }

    fn list(&self, args: &Value) -> Result<Value, String> {
        let severity = text(args, "severity").map(|value| value.to_lowercase());
        let class = text(args, "finding_class").map(|value| value.to_lowercase());
        let target = text(args, "target").map(|value| value.to_lowercase());
        let search = text(args, "search").map(|value| value.to_lowercase());
        let include_details = args
            .get("include_details")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let state = self.state.lock().map_err(|_| "report state is poisoned")?;
        let mut reports: Vec<Value> = state
            .findings()
            .iter()
            .filter(|finding| {
                severity.as_ref().map_or(true, |value| {
                    finding.get("severity").and_then(Value::as_str) == Some(value)
                })
            })
            .filter(|finding| {
                class.as_ref().map_or(true, |value| {
                    finding.get("finding_class").and_then(Value::as_str) == Some(value)
                })
            })
            .filter(|finding| {
                target.as_ref().map_or(true, |value| {
                    ["target", "endpoint"].iter().any(|key| {
                        finding
                            .get(*key)
                            .and_then(Value::as_str)
                            .is_some_and(|text| text.to_lowercase().contains(value))
                    })
                })
            })
            .filter(|finding| {
                search.as_ref().map_or(true, |value| {
                    ["title", "description"].iter().any(|key| {
                        finding
                            .get(*key)
                            .and_then(Value::as_str)
                            .is_some_and(|text| text.to_lowercase().contains(value))
                    })
                })
            })
            .cloned()
            .collect();
        reports.sort_by_key(|finding| {
            (
                severity_rank(finding.get("severity").and_then(Value::as_str)),
                finding
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            )
        });
        let total = state.findings().len();
        let mut counts: BTreeMap<String, u32> = BTreeMap::new();
        for finding in state.findings() {
            let severity = finding
                .get("severity")
                .and_then(Value::as_str)
                .unwrap_or("none");
            *counts.entry(severity.to_owned()).or_insert(0) += 1;
        }
        let entries: Vec<Value> = reports
            .iter()
            .map(|finding| {
                if include_details {
                    finding.clone()
                } else {
                    json!({
                        "id": finding.get("id"),
                        "title": finding.get("title"),
                        "severity": finding.get("severity"),
                        "cvss": finding.get("cvss"),
                        "confidence": finding.get("confidence"),
                        "finding_class": finding.get("finding_class"),
                        "cve": finding.get("cve"),
                        "cwe": finding.get("cwe"),
                        "target": finding.get("target"),
                        "endpoint": finding.get("endpoint"),
                        "fix_effort": finding.get("fix_effort"),
                        "timestamp": finding.get("timestamp"),
                        "description_preview": finding
                            .get("description")
                            .and_then(Value::as_str)
                            .map(|text| text.chars().take(280).collect::<String>()),
                    })
                }
            })
            .collect();
        Ok(json!({
            "success": true,
            "reports": entries,
            "filtered_count": entries.len(),
            "total_count": total,
            "severity_counts": counts,
        }))
    }

    fn get(&self, args: &Value) -> Result<Value, String> {
        let report_id = text(args, "report_id").ok_or("report_id is required")?;
        let state = self.state.lock().map_err(|_| "report state is poisoned")?;
        match state.finding(&report_id) {
            Some(report) => Ok(json!({"success": true, "report": report})),
            None => Ok(json!({
                "success": false,
                "error": format!("Report with id '{report_id}' not found"),
                "report": Value::Null,
            })),
        }
    }

    fn persist(
        &self,
        mut fields: Map<String, Value>,
        success: impl FnOnce() -> Value,
    ) -> Result<Value, String> {
        let title = fields
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let report_id = self.with_state(|state| {
            if state.findings().iter().any(|finding| {
                finding.get("title").and_then(Value::as_str) == Some(title.as_str())
                    && finding.get("target") == fields.get("target")
            }) {
                return Err(ReportError::InvalidFinding(format!(
                    "Potential duplicate: a report titled '{title}' already exists for this target"
                )));
            }
            state.add_finding(Value::Object(std::mem::take(&mut fields)))
        })?;
        self.save()?;
        let mut response = success();
        response["report_id"] = json!(report_id);
        if let Some(object) = response.as_object_mut() {
            if let Some(report) = self
                .state
                .lock()
                .ok()
                .and_then(|state| state.finding(&report_id).cloned())
            {
                object.insert(
                    "severity".to_owned(),
                    report.get("severity").cloned().unwrap_or(Value::Null),
                );
                object.insert(
                    "cvss_score".to_owned(),
                    report.get("cvss").cloned().unwrap_or(Value::Null),
                );
            }
        }
        Ok(response)
    }

    fn save(&self) -> Result<(), String> {
        self.with_state(|state| state.save(false))
    }
}

fn text(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

fn validation_error(errors: &[String]) -> Value {
    json!({"success": false, "error": "Validation failed", "errors": errors})
}

fn severity_rank(severity: Option<&str>) -> usize {
    ["critical", "high", "medium", "low", "info"]
        .iter()
        .position(|value| Some(*value) == severity)
        .unwrap_or(5)
}

fn severity_for_score(score: f64) -> String {
    if score >= 9.0 {
        "critical"
    } else if score >= 7.0 {
        "high"
    } else if score >= 4.0 {
        "medium"
    } else if score > 0.0 {
        "low"
    } else {
        "info"
    }
    .to_owned()
}

fn normalize_id(value: Option<&str>, prefix: &str) -> Result<String, String> {
    let Some(value) = value else {
        return Ok(String::new());
    };
    let upper = value.trim().to_uppercase();
    let marker = format!("{prefix}-");
    if let Some(index) = upper.find(&marker) {
        let rest = &upper[index..];
        let digits: String = rest.chars().filter(char::is_ascii_digit).collect();
        if prefix == "CVE" {
            let parts: Vec<&str> = rest.split('-').collect();
            if parts.len() < 3
                || parts[1].len() != 4
                || parts[2].len() < 4
                || !parts[2].chars().all(|character| character.is_ascii_digit())
            {
                return Err(format!("invalid CVE format: '{value}'"));
            }
            return Ok(format!("CVE-{}-{}", parts[1], parts[2]));
        }
        if digits.is_empty() {
            return Err(format!("invalid CWE format: '{value}'"));
        }
        return Ok(format!("{marker}{digits}"));
    }
    if prefix == "CWE" && upper.chars().all(|character| character.is_ascii_digit()) {
        return Ok(format!("CWE-{upper}"));
    }
    Err(format!("invalid {prefix} format: '{value}'"))
}

fn normalize_locations(raw: Option<&Value>) -> Option<Vec<Value>> {
    let locations = raw?.as_array()?;
    let mut cleaned = Vec::new();
    for location in locations {
        let Some(file) = text(location, "file") else {
            continue;
        };
        let Some(start) = location.get("start_line").and_then(Value::as_i64) else {
            continue;
        };
        let mut normalized = Map::new();
        normalized.insert("file".to_owned(), json!(file));
        normalized.insert("start_line".to_owned(), json!(start));
        for key in ["end_line", "snippet", "label", "fix_before", "fix_after"] {
            match location.get(key) {
                Some(Value::Number(number)) if key == "end_line" => {
                    normalized.insert(key.to_owned(), json!(number));
                }
                Some(Value::String(value)) if !value.trim().is_empty() => {
                    normalized.insert(key.to_owned(), json!(value.trim_matches('\n')));
                }
                _ => {}
            }
        }
        cleaned.push(Value::Object(normalized));
    }
    (!cleaned.is_empty()).then_some(cleaned)
}

fn validate_locations(locations: &[Value]) -> Vec<String> {
    let mut errors = Vec::new();
    for (index, location) in locations.iter().enumerate() {
        let Some(file) = location.get("file").and_then(Value::as_str) else {
            continue;
        };
        if file.starts_with('/') || file.split('/').any(|part| part == "..") {
            errors.push(format!(
                "code_locations[{index}]: file must be relative and contain no '..'"
            ));
        }
        let start = location
            .get("start_line")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let end = location.get("end_line").and_then(Value::as_i64);
        if start < 1 {
            errors.push(format!(
                "code_locations[{index}]: start_line must be positive"
            ));
        }
        if end.is_none() {
            errors.push(format!("code_locations[{index}]: end_line is required"));
        }
        if let Some(end) = end {
            if end < start {
                errors.push(format!(
                    "code_locations[{index}]: end_line must be >= start_line"
                ));
            }
        }
    }
    errors
}

/// Calculate the CVSS 3.1 base score and severity from the eight metrics.
fn cvss_score(breakdown: &Value) -> Result<(f64, String), String> {
    let Some(metrics) = breakdown.as_object() else {
        return Err("cvss_breakdown: must be an object with the 8 CVSS metrics".to_owned());
    };
    let mut values = Vec::new();
    for (name, valid) in CVSS_METRICS {
        let Some(value) = metrics.get(name).and_then(Value::as_str) else {
            return Err(format!("Invalid {name}: missing"));
        };
        if !valid.contains(&value) {
            return Err(format!("Invalid {name}: {value}"));
        }
        values.push(value);
    }
    let av = metric(
        values[0],
        &[("N", 0.85), ("A", 0.62), ("L", 0.55), ("P", 0.2)],
    );
    let ac = metric(values[1], &[("L", 0.77), ("H", 0.44)]);
    let scope_changed = values[4] == "C";
    let pr = if scope_changed {
        metric(values[2], &[("N", 0.85), ("L", 0.68), ("H", 0.5)])
    } else {
        metric(values[2], &[("N", 0.85), ("L", 0.62), ("H", 0.27)])
    };
    let ui = metric(values[3], &[("N", 0.85), ("R", 0.62)]);
    let c = impact(values[5]);
    let i = impact(values[6]);
    let a = impact(values[7]);
    let iss = 1.0 - (1.0 - c) * (1.0 - i) * (1.0 - a);
    let impact_score = if scope_changed {
        7.52 * (iss - 0.029) - 3.25 * (iss - 0.02).powf(15.0)
    } else {
        6.42 * iss
    };
    let exploitability = 8.22 * av * ac * pr * ui;
    let base = if impact_score <= 0.0 {
        0.0
    } else if scope_changed {
        ((1.08 * (impact_score + exploitability)).min(10.0) * 10.0).ceil() / 10.0
    } else {
        ((impact_score + exploitability).min(10.0) * 10.0).ceil() / 10.0
    };
    Ok((base, severity_for_score(base)))
}

fn metric(value: &str, table: &[(&str, f64)]) -> f64 {
    table
        .iter()
        .find(|(key, _)| *key == value)
        .map_or(0.0, |(_, weight)| *weight)
}

fn impact(value: &str) -> f64 {
    match value {
        "H" => 0.56,
        "L" => 0.22,
        _ => 0.0,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn breakdown() -> Value {
        json!({
            "attack_vector": "N",
            "attack_complexity": "L",
            "privileges_required": "N",
            "user_interaction": "N",
            "scope": "U",
            "confidentiality": "H",
            "integrity": "H",
            "availability": "H"
        })
    }

    #[test]
    fn a_network_critical_vector_is_9_8() {
        let (score, severity) = cvss_score(&breakdown()).expect("score");
        assert!((score - 9.8).abs() < 0.001, "score was {score}");
        assert_eq!(severity, "critical");
    }

    #[test]
    fn an_invalid_metric_is_rejected() {
        let mut value = breakdown();
        value["attack_vector"] = json!("Z");
        assert!(cvss_score(&value).is_err());
    }

    #[test]
    fn ids_are_normalized() {
        assert_eq!(normalize_id(Some("CWE-79"), "CWE").unwrap(), "CWE-79");
        assert_eq!(
            normalize_id(Some("CVE-2024-12345"), "CVE").unwrap(),
            "CVE-2024-12345"
        );
        assert!(normalize_id(Some("79"), "CVE").is_err());
    }

    #[test]
    fn the_toolset_exposes_the_six_report_tools() {
        let state = ReportState::new(
            "test",
            std::env::temp_dir().join(format!("strix-report-tools-{}", std::process::id())),
        );
        let toolset = ReportToolset::new(state);
        let names = toolset.registry().names();
        for name in TOOL_NAMES {
            assert!(
                names.iter().any(|candidate| candidate == name),
                "{name} missing"
            );
        }
    }
}
