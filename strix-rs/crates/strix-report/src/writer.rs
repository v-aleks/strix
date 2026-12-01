//! Artifact writers: markdown findings, CSV/JSON indexes, run record and the
//! executive report.

use std::path::Path;

use serde_json::{Map, Value};

use crate::ReportError;

const SEVERITY_ORDER: [&str; 5] = ["critical", "high", "medium", "low", "info"];
const CSV_HEADER: &str = "id,title,severity,timestamp,file\r\n";
const FORMULA_PREFIXES: [char; 6] = ['=', '+', '-', '@', '\t', '\r'];

fn severity_rank(severity: &str) -> usize {
    SEVERITY_ORDER
        .iter()
        .position(|value| *value == severity)
        .unwrap_or(5)
}

fn string_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn csv_safe(text: &str) -> String {
    if text.starts_with(FORMULA_PREFIXES) {
        format!("'{text}")
    } else {
        text.to_owned()
    }
}

fn csv_field(text: &str) -> String {
    let escaped = text.replace('"', "\"\"");
    if escaped.contains([',', '"', '\r', '\n']) {
        format!("\"{escaped}\"")
    } else {
        escaped
    }
}

/// Render one finding as markdown.
#[must_use]
pub fn render_vulnerability_md(report: &Value) -> String {
    let title = string_field(report, "title").unwrap_or("Untitled Vulnerability");
    let id = string_field(report, "id").unwrap_or("unknown");
    let severity = string_field(report, "severity")
        .unwrap_or("unknown")
        .to_uppercase();
    let timestamp = string_field(report, "timestamp").unwrap_or("unknown");
    let mut lines: Vec<String> = vec![
        format!("# {title}\n"),
        format!("**ID:** {id}"),
        format!("**Severity:** {severity}"),
        format!("**Found:** {timestamp}"),
    ];

    let dependency = report.get("dependency_metadata").and_then(Value::as_object);
    let mut metadata: Vec<(String, String)> = Vec::new();
    let dep = |key: &str| -> Option<String> {
        dependency
            .and_then(|map| map.get(key))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    };
    if let Some(value) = label(report, "target") {
        metadata.push(("Target".to_owned(), value));
    }
    for (key, label_text) in [
        ("package_name", "Package"),
        ("package_ecosystem", "Ecosystem"),
        ("installed_version", "Installed Version"),
        ("fixed_version", "Fixed Version"),
        ("introduced_by", "Introduced By"),
        ("dependency_path", "Dependency Chain"),
    ] {
        if let Some(value) = dep(key) {
            metadata.push((label_text.to_owned(), value));
        }
    }
    for (key, label_text) in [
        ("endpoint", "Endpoint"),
        ("method", "Method"),
        ("cve", "CVE"),
        ("cwe", "CWE"),
    ] {
        if let Some(value) = label(report, key) {
            metadata.push((label_text.to_owned(), value));
        }
    }
    if let Some(value) = report.get("cvss").and_then(Value::as_f64) {
        metadata.push(("CVSS".to_owned(), format!("{value}")));
    }
    if let Some(value) = dep("advisory_cvss") {
        metadata.push(("Advisory CVSS".to_owned(), value));
    }
    if let Some(value) = dep("contextual_cvss_vector") {
        metadata.push(("Contextual CVSS Vector".to_owned(), value));
    }
    if let Some(value) = label(report, "confidence") {
        metadata.push(("Confidence".to_owned(), title_case(&value)));
    }
    if let Some(value) = label(report, "fix_effort") {
        metadata.push(("Fix Effort".to_owned(), title_case(&value)));
    }
    for (label, value) in metadata {
        if !value.is_empty() {
            lines.push(format!("**{label}:** {value}"));
        }
    }

    lines.push(String::new());
    lines.push("## Description\n".to_owned());
    lines.push(
        string_field(report, "description")
            .unwrap_or("No description provided.")
            .to_owned(),
    );
    lines.push(String::new());

    for (key, heading) in [
        ("evidence", "## Evidence\n"),
        ("impact", "## Impact\n"),
        ("counterevidence", "## Counterevidence\n"),
        ("confidence_rationale", "## Confidence Rationale\n"),
        (
            "severity_change_conditions",
            "## What Would Change This Severity\n",
        ),
        ("technical_analysis", "## Technical Analysis\n"),
        ("contextual_cvss_reasoning", "## Contextual CVSS\n"),
    ] {
        let value = if key == "contextual_cvss_reasoning" {
            dep(key)
        } else {
            label(report, key)
        };
        if let Some(value) = value {
            lines.push(heading.to_owned());
            lines.push(value);
            lines.push(String::new());
        }
    }

    let poc_description = label(report, "poc_description");
    let poc_code = label(report, "poc_script_code");
    if poc_description.is_some() || poc_code.is_some() {
        lines.push("## Proof of Concept\n".to_owned());
        if let Some(description) = poc_description {
            lines.push(description);
            lines.push(String::new());
        }
        if let Some(raw) = poc_code {
            let (language, code) = parse_fenced_code(&raw);
            let fence_lang = language.unwrap_or_else(|| "python".to_owned());
            let fence = safe_fence(&code);
            lines.push(format!("{fence}{fence_lang}"));
            lines.push(code);
            lines.push(fence);
            lines.push(String::new());
        }
    }

    if let Some(locations) = report.get("code_locations").and_then(Value::as_array) {
        if !locations.is_empty() {
            lines.push("## Code Analysis\n".to_owned());
            for (index, location) in locations.iter().enumerate() {
                let file = string_field(location, "file").unwrap_or("unknown");
                let mut line_ref = String::new();
                if let Some(start) = location.get("start_line").and_then(Value::as_i64) {
                    if let Some(end) = location.get("end_line").and_then(Value::as_i64) {
                        if end == start {
                            line_ref = format!(" (line {start})");
                        } else {
                            line_ref = format!(" (lines {start}-{end})");
                        }
                    } else {
                        line_ref = format!(" (line {start})");
                    }
                }
                lines.push(format!("**Location {}:** `{file}`{line_ref}", index + 1));
                if let Some(label) = string_field(location, "label") {
                    lines.push(format!("  {label}"));
                }
                if let Some(snippet) = string_field(location, "snippet") {
                    let fence = safe_fence(snippet);
                    lines.push(format!("  {fence}"));
                    lines.extend(snippet.split('\n').map(|line| format!("  {line}")));
                    lines.push(format!("  {fence}"));
                }
                let before = string_field(location, "fix_before");
                let after = string_field(location, "fix_after");
                if before.is_some() || after.is_some() {
                    lines.push(String::new());
                    lines.push("  **Suggested Fix:**".to_owned());
                    lines.push("```diff".to_owned());
                    if let Some(before) = before {
                        lines.extend(before.split('\n').map(|line| format!("- {line}")));
                    }
                    if let Some(after) = after {
                        lines.extend(after.split('\n').map(|line| format!("+ {line}")));
                    }
                    lines.push("```".to_owned());
                }
                lines.push(String::new());
            }
        }
    }

    for (key, heading) in [
        ("remediation_steps", "## Remediation\n"),
        ("fix_verification", "## Fix Verification\n"),
        ("assumptions", "## Assumptions\n"),
    ] {
        if let Some(value) = label(report, key) {
            lines.push(heading.to_owned());
            lines.push(value);
            lines.push(String::new());
        }
    }

    lines.join("\n")
}

fn label(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn title_case(value: &str) -> String {
    let mut chars = value.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().collect::<String>() + chars.as_str()
    })
}

fn safe_fence(content: &str) -> String {
    let mut longest = 0;
    let mut current = 0;
    for character in content.chars() {
        if character == '`' {
            current += 1;
            longest = longest.max(current);
        } else {
            current = 0;
        }
    }
    "`".repeat((longest + 1).max(3))
}

fn parse_fenced_code(raw: &str) -> (Option<String>, String) {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return (None, raw.to_owned());
    };
    let Some(newline) = rest.find('\n') else {
        return (None, raw.to_owned());
    };
    let language = rest[..newline].trim();
    let body = &rest[newline + 1..];
    let Some(body) = body.strip_suffix("```") else {
        return (None, raw.to_owned());
    };
    let code = body.strip_suffix('\n').unwrap_or(body);
    (
        (!language.is_empty()).then(|| language.split_whitespace().next().unwrap_or("").to_owned()),
        code.to_owned(),
    )
}

/// Write the CSV/JSON indexes and one markdown file per finding.
///
/// # Errors
///
/// Returns [`ReportError::Io`] when a write fails.
#[allow(clippy::implicit_hasher)]
pub fn write_vulnerabilities(
    run_dir: &Path,
    findings: &[Value],
    saved: &mut std::collections::HashSet<String>,
) -> Result<(), ReportError> {
    let vuln_dir = run_dir.join("vulnerabilities");
    std::fs::create_dir_all(&vuln_dir)?;
    for finding in findings {
        let Some(id) = finding.get("id").and_then(Value::as_str) else {
            continue;
        };
        if !saved.contains(id) {
            std::fs::write(
                vuln_dir.join(format!("{id}.md")),
                render_vulnerability_md(finding),
            )?;
            saved.insert(id.to_owned());
        }
    }

    let mut sorted: Vec<&Value> = findings.iter().collect();
    sorted.sort_by_key(|finding| {
        (
            severity_rank(
                finding
                    .get("severity")
                    .and_then(Value::as_str)
                    .unwrap_or("info"),
            ),
            finding
                .get("timestamp")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
        )
    });

    let mut csv = String::from(CSV_HEADER);
    for finding in sorted {
        let id = finding.get("id").and_then(Value::as_str).unwrap_or("");
        let title = finding.get("title").and_then(Value::as_str).unwrap_or("");
        let severity = finding
            .get("severity")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_uppercase();
        let timestamp = finding
            .get("timestamp")
            .and_then(Value::as_str)
            .unwrap_or("");
        let file = format!("vulnerabilities/{id}.md");
        let line = format!(
            "{},{},{},{},{}\r\n",
            csv_field(&csv_safe(id)),
            csv_field(&csv_safe(title)),
            csv_field(&csv_safe(&severity)),
            csv_field(&csv_safe(timestamp)),
            csv_field(&csv_safe(&file)),
        );
        csv.push_str(&line);
    }
    std::fs::write(run_dir.join("vulnerabilities.csv"), csv)?;

    let json = serde_json::to_string_pretty(findings).map_err(std::io::Error::other)?;
    std::fs::write(run_dir.join("vulnerabilities.json"), json)?;
    Ok(())
}

/// Write `run.json`.
///
/// # Errors
///
/// Returns [`ReportError::Io`] when the write fails.
pub fn write_run_record(run_dir: &Path, record: &Value) -> Result<(), ReportError> {
    let json = serde_json::to_string_pretty(record).map_err(std::io::Error::other)?;
    std::fs::write(run_dir.join("run.json"), json)?;
    Ok(())
}

/// Write `penetration_test_report.md`.
///
/// # Errors
///
/// Returns [`ReportError::Io`] when the write fails.
pub fn write_executive_report(run_dir: &Path, final_result: &str) -> Result<(), ReportError> {
    let generated = chrono::Utc::now().format("%Y-%m-%d %H:%M:%S UTC");
    let body = format!(
        "# Security Penetration Test Report\n\n**Generated:** {generated}\n\n{final_result}\n"
    );
    std::fs::write(run_dir.join("penetration_test_report.md"), body)?;
    Ok(())
}

/// Add a metadata key only when the value is a non-empty string.
pub fn insert_text(map: &mut Map<String, Value>, key: &str, value: Option<String>) {
    if let Some(value) = value.filter(|text| !text.is_empty()) {
        map.insert(key.to_owned(), Value::String(value));
    }
}
