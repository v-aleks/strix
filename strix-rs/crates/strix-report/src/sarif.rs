//! SARIF 2.1.0 output, ported from `strix/report/sarif.py`.

use std::collections::HashMap;
use std::path::Path;

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::ReportError;

/// The SARIF schema URL.
pub const SARIF_SCHEMA: &str = "https://json.schemastore.org/sarif-2.1.0.json";
/// The SARIF version.
pub const SARIF_VERSION: &str = "2.1.0";
/// The tool name.
pub const TOOL_NAME: &str = "Strix";
/// The tool information URI.
pub const TOOL_INFORMATION_URI: &str = "https://strix.ai";
const SYNTHETIC_LOCATION_URI: &str = "SECURITY.md";

const DEFAULT_STRIDE_LEGS: [&str; 2] = ["T", "I"];

const CWE_TO_STRIDE: &[(&str, &[&str])] = &[
    ("287", &["S"]),
    ("290", &["S"]),
    ("294", &["S"]),
    ("306", &["S", "E"]),
    ("345", &["S", "T"]),
    ("346", &["S"]),
    ("352", &["T", "S"]),
    ("384", &["S"]),
    ("521", &["S"]),
    ("613", &["S"]),
    ("640", &["S"]),
    ("259", &["S", "I"]),
    ("798", &["S", "I"]),
    ("1391", &["S"]),
    ("20", &["T"]),
    ("73", &["T", "I"]),
    ("78", &["T", "E"]),
    ("79", &["T", "I"]),
    ("89", &["T"]),
    ("91", &["T"]),
    ("94", &["T", "E"]),
    ("434", &["T"]),
    ("502", &["T", "E"]),
    ("915", &["E", "T"]),
    ("918", &["T", "I"]),
    ("1336", &["T", "E"]),
    ("117", &["R"]),
    ("223", &["R"]),
    ("778", &["R"]),
    ("200", &["I"]),
    ("201", &["I"]),
    ("209", &["I"]),
    ("256", &["I"]),
    ("311", &["I"]),
    ("319", &["I"]),
    ("327", &["I"]),
    ("328", &["I"]),
    ("522", &["I"]),
    ("525", &["I"]),
    ("532", &["I"]),
    ("538", &["I"]),
    ("598", &["I"]),
    ("400", &["D"]),
    ("770", &["D"]),
    ("1333", &["D"]),
    ("269", &["E"]),
    ("284", &["E"]),
    ("285", &["E"]),
    ("639", &["E"]),
    ("732", &["E"]),
    ("862", &["E"]),
    ("863", &["E"]),
    ("1220", &["E"]),
    ("22", &["T", "I"]),
    ("611", &["I", "T"]),
];

const VULN_CLASS_KEYWORDS: &[&str] = &[
    "missing authentication",
    "missing authorization",
    "broken access control",
    "incorrect authorization",
    "default credentials",
    "hardcoded credentials",
    "hardcoded secret",
    "hardcoded password",
    "default admin",
    "default password",
    "session fixation",
    "open redirect",
    "path traversal",
    "directory traversal",
    "command injection",
    "sql injection",
    "code injection",
    "template injection",
    "xpath injection",
    "ldap injection",
    "log injection",
    "header injection",
    "csv injection",
    "prompt injection",
    "deserialization",
    "ssrf",
    "xss",
    "csrf",
    "xxe",
    "race condition",
    "toctou",
    "information disclosure",
    "insecure direct object reference",
    "idor",
    "bola",
    "bfla",
    "cross-tenant",
    "cross-project",
    "tenant bypass",
    "auth bypass",
    "rate limiting",
    "rate limit",
    "weak cryptography",
    "weak hash",
    "weak random",
    "insecure random",
    "tls verification",
    "certificate verification",
    "denial of service",
    "regex denial of service",
    "redos",
    "supply chain",
];

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn severity_level(severity: Option<&str>) -> &'static str {
    match severity.unwrap_or("").to_lowercase().as_str() {
        "critical" | "high" => "error",
        "medium" => "warning",
        _ => "note",
    }
}

fn security_severity(report: &Value) -> String {
    if let Some(cvss) = report.get("cvss").and_then(Value::as_f64) {
        return format!("{cvss:.1}");
    }
    match report
        .get("severity")
        .and_then(Value::as_str)
        .unwrap_or("info")
        .to_lowercase()
        .as_str()
    {
        "critical" => "9.5",
        "high" => "8.0",
        "medium" => "5.5",
        "low" => "3.0",
        _ => "1.0",
    }
    .to_owned()
}

fn normalise_cwe(value: &str) -> Option<String> {
    let digits: String = value.chars().filter(char::is_ascii_digit).collect();
    (!digits.is_empty()).then(|| format!("CWE-{digits}"))
}

fn slugify(value: &str) -> String {
    let mut slug = String::new();
    for character in value.chars() {
        if character.is_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-').to_owned();
    if slug.is_empty() {
        "strix-finding".to_owned()
    } else {
        slug
    }
}

fn rule_id(report: &Value) -> String {
    if let Some(cwe) = text(report, "cwe") {
        if let Some(normalised) = normalise_cwe(&cwe) {
            return normalised;
        }
    }
    if let Some(cve) = text(report, "cve") {
        return cve;
    }
    if let Some(id) = text(report, "id") {
        return id;
    }
    slugify(&text(report, "title").unwrap_or_else(|| "strix-finding".to_owned()))
}

fn stride_legs(cwe: Option<&str>) -> Vec<String> {
    let Some(cwe) = cwe else {
        return DEFAULT_STRIDE_LEGS
            .iter()
            .map(|leg| (*leg).to_owned())
            .collect();
    };
    let digits: String = cwe.chars().filter(char::is_ascii_digit).collect();
    CWE_TO_STRIDE
        .iter()
        .find(|(key, _)| *key == digits)
        .map_or_else(
            || {
                DEFAULT_STRIDE_LEGS
                    .iter()
                    .map(|leg| (*leg).to_owned())
                    .collect()
            },
            |(_, legs)| legs.iter().map(|leg| (*leg).to_owned()).collect(),
        )
}

fn rule_tags(rule_id: &str, report: &Value) -> Vec<String> {
    let mut tags = vec!["security".to_owned()];
    if rule_id.starts_with("CWE-") {
        tags.push(rule_id.to_owned());
    }
    if let Some(cve) = text(report, "cve") {
        if !tags.contains(&cve) {
            tags.push(cve);
        }
    }
    for leg in stride_legs(text(report, "cwe").as_deref()) {
        let tag = format!("stride:{leg}");
        if !tags.contains(&tag) {
            tags.push(tag);
        }
    }
    tags
}

fn help_uri(rule_id: &str) -> Option<String> {
    rule_id
        .strip_prefix("CWE-")
        .map(|digits| format!("https://cwe.mitre.org/data/definitions/{digits}.html"))
}

fn help_text(report: &Value, fallback: &str) -> String {
    let parts: Vec<String> = ["description", "impact", "remediation_steps"]
        .iter()
        .filter_map(|key| text(report, key))
        .collect();
    if parts.is_empty() {
        fallback.to_owned()
    } else {
        parts.join("\n\n")
    }
}

fn build_rule(rule_id: &str, report: &Value) -> Value {
    let title = text(report, "title").unwrap_or_else(|| rule_id.to_owned());
    let full_description = text(report, "description").unwrap_or_else(|| title.clone());
    let help = help_text(report, &full_description);
    let mut rule = json!({
        "id": rule_id,
        "name": title,
        "shortDescription": {"text": title},
        "fullDescription": {"text": full_description},
        "defaultConfiguration": {"level": severity_level(text(report, "severity").as_deref())},
        "help": {"text": help, "markdown": help},
        "properties": {
            "security-severity": security_severity(report),
            "tags": rule_tags(rule_id, report),
        },
    });
    if let Some(uri) = help_uri(rule_id) {
        rule["helpUri"] = json!(uri);
    }
    rule
}

fn sarif_uri(file_path: &str) -> Option<String> {
    let normalised = file_path.replace('\\', "/");
    if normalised.is_empty() || normalised.starts_with('/') {
        return None;
    }
    let parts: Vec<&str> = normalised.split('/').collect();
    if parts.contains(&"..") || parts[0].contains(':') {
        return None;
    }
    Some(normalised)
}

fn build_physical_locations(raw: Option<&Value>) -> (Vec<Value>, usize) {
    let Some(locations) = raw.and_then(Value::as_array) else {
        return (Vec::new(), 0);
    };
    let mut built = Vec::new();
    let mut dropped = 0;
    for location in locations {
        let Some(file) = text(location, "file") else {
            dropped += 1;
            continue;
        };
        let Some(start) = location.get("start_line").and_then(Value::as_i64) else {
            dropped += 1;
            continue;
        };
        if start < 1 {
            dropped += 1;
            continue;
        }
        let Some(uri) = sarif_uri(&file) else {
            dropped += 1;
            continue;
        };
        let mut region = json!({"startLine": start});
        if let Some(end) = location.get("end_line").and_then(Value::as_i64) {
            if end >= start {
                region["endLine"] = json!(end);
            }
        }
        if let Some(snippet) = text(location, "snippet") {
            region["snippet"] = json!({"text": snippet});
        }
        let mut entry = json!({
            "physicalLocation": {
                "artifactLocation": {"uri": uri},
                "region": region,
            }
        });
        if let Some(label) = text(location, "label") {
            entry["message"] = json!({"text": label});
        }
        built.push(entry);
    }
    (built, dropped)
}

fn build_locations(report: &Value) -> (Vec<Value>, bool, usize) {
    let (physical, dropped) = build_physical_locations(report.get("code_locations"));
    let is_synthetic = physical.is_empty();
    let mut locations = if physical.is_empty() {
        vec![json!({"physicalLocation": {"artifactLocation": {"uri": SYNTHETIC_LOCATION_URI}}})]
    } else {
        physical
    };
    if let Some(endpoint) = text(report, "endpoint") {
        locations.push(json!({
            "logicalLocations": [{"fullyQualifiedName": endpoint, "kind": "endpoint"}]
        }));
    } else if is_synthetic {
        if let Some(resource) = text(report, "target").or_else(|| text(report, "title")) {
            locations.push(json!({
                "logicalLocations": [{"fullyQualifiedName": resource, "kind": "resource"}]
            }));
        }
    }
    (locations, is_synthetic, dropped)
}

fn build_fixes(report: &Value) -> Option<Vec<Value>> {
    let locations = report.get("code_locations")?.as_array()?;
    let mut changes = Vec::new();
    for location in locations {
        let (Some(file), Some(before), Some(after)) = (
            text(location, "file"),
            text(location, "fix_before"),
            text(location, "fix_after"),
        ) else {
            continue;
        };
        let Some(start) = location.get("start_line").and_then(Value::as_i64) else {
            continue;
        };
        if start < 1 {
            continue;
        }
        let Some(uri) = sarif_uri(&file) else {
            continue;
        };
        let mut deleted = json!({"startLine": start});
        if let Some(end) = location.get("end_line").and_then(Value::as_i64) {
            if end >= start {
                deleted["endLine"] = json!(end);
            }
        }
        changes.push(json!({
            "artifactLocation": {"uri": uri},
            "replacements": [{
                "deletedRegion": deleted,
                "insertedContent": {"text": after},
            }],
        }));
        let _ = before;
    }
    if changes.is_empty() {
        return None;
    }
    let mut fix = json!({"artifactChanges": changes});
    if let Some(remediation) = text(report, "remediation_steps") {
        fix["description"] = json!({"text": remediation, "markdown": remediation});
    }
    Some(vec![fix])
}

fn class_keyword(title: &str) -> String {
    let lower = title.to_lowercase();
    for keyword in VULN_CLASS_KEYWORDS {
        if lower.contains(keyword) {
            return (*keyword).to_owned();
        }
    }
    lower
        .split(|character: char| !character.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .take(5)
        .collect::<Vec<_>>()
        .join(" ")
}

fn sha256(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    format!("{digest:x}")
}

fn first_physical_location(locations: &[Value]) -> Option<&Value> {
    locations
        .iter()
        .find_map(|location| location.get("physicalLocation"))
}

fn primary_fingerprint(
    rule_id: &str,
    report: &Value,
    locations: &[Value],
    is_synthetic: bool,
) -> Option<String> {
    let physical = first_physical_location(locations);
    let mut uri = String::new();
    let mut start_line = None;
    if let Some(physical) = physical {
        let location_uri = physical
            .get("artifactLocation")
            .and_then(|value| value.get("uri"))
            .and_then(Value::as_str)
            .unwrap_or("");
        uri.push_str(location_uri);
        start_line = physical
            .get("region")
            .and_then(|value| value.get("startLine"))
            .and_then(Value::as_i64);
    }
    let method = text(report, "method").unwrap_or_default();
    let endpoint = text(report, "endpoint").unwrap_or_default();
    let route = if method.is_empty() && endpoint.is_empty() {
        String::new()
    } else {
        format!("{} {}", method.to_uppercase(), endpoint)
            .trim()
            .to_owned()
    };
    if uri.is_empty() && route.is_empty() {
        return None;
    }
    let mut parts = vec![format!("rule:{rule_id}")];
    if !uri.is_empty() {
        parts.push(format!("uri:{uri}"));
        if let Some(line) = start_line {
            parts.push(format!("line:{line}"));
        }
    }
    if !route.is_empty() {
        parts.push(format!("route:{route}"));
    }
    if is_synthetic {
        if let Some(title) = text(report, "title") {
            parts.push(format!("synth_class:{}", class_keyword(&title)));
        }
    }
    Some(sha256(&parts.join("|")))
}

fn class_fingerprint(rule_id: &str, report: &Value) -> Option<String> {
    let title = text(report, "title")?;
    let keyword = class_keyword(&title);
    if keyword.is_empty() {
        return None;
    }
    Some(sha256(&format!("rule:{rule_id}|class:{keyword}")))
}

fn result_properties(report: &Value, class_hash: Option<&str>, synthetic: bool) -> Value {
    let mut properties = json!({"security-severity": security_severity(report)});
    if let Some(hash) = class_hash {
        properties["strix_vuln_class_hash"] = json!(hash);
    }
    if synthetic {
        properties["synthetic_location"] = json!(true);
    }
    let mut strix = Map::new();
    for key in [
        "id",
        "severity",
        "cvss",
        "timestamp",
        "target",
        "endpoint",
        "method",
        "cve",
        "cwe",
        "impact",
        "technical_analysis",
        "remediation_steps",
        "counterevidence",
        "confidence",
        "confidence_rationale",
        "severity_change_conditions",
        "fix_verification",
    ] {
        if let Some(value) = report.get(key) {
            if !value.is_null() && value.as_str() != Some("") {
                strix.insert(key.to_owned(), value.clone());
            }
        }
    }
    if let Some(dependency) = report.get("dependency_metadata") {
        if dependency.as_object().is_some_and(|map| !map.is_empty()) {
            strix.insert("dependency_metadata".to_owned(), dependency.clone());
        }
    }
    let poc_description = text(report, "poc_description");
    let poc_script = text(report, "poc_script_code");
    if poc_description.is_some() || poc_script.is_some() {
        let mut poc = Map::new();
        if let Some(description) = poc_description {
            poc.insert("description".to_owned(), json!(description));
        }
        if poc_script.is_some() {
            poc.insert("script_available".to_owned(), json!(true));
        }
        strix.insert("poc".to_owned(), Value::Object(poc));
    }
    if !strix.is_empty() {
        properties["strix"] = Value::Object(strix);
    }
    properties
}

fn build_result(
    rule_id: &str,
    rule_index: usize,
    report: &Value,
    locations: &[Value],
    synthetic: bool,
) -> Value {
    let title = text(report, "title").unwrap_or_else(|| rule_id.to_owned());
    let message = text(report, "description").map_or_else(
        || title.clone(),
        |description| format!("{title}\n\n{description}"),
    );
    let mut result = json!({
        "ruleId": rule_id,
        "ruleIndex": rule_index,
        "level": severity_level(text(report, "severity").as_deref()),
        "message": {"text": message},
    });
    if !locations.is_empty() {
        result["locations"] = Value::Array(locations.to_vec());
    }
    if let Some(fixes) = build_fixes(report) {
        result["fixes"] = Value::Array(fixes);
    }
    if let Some(fingerprint) = primary_fingerprint(rule_id, report, locations, synthetic) {
        result["partialFingerprints"] = json!({"primaryLocationLineHash": fingerprint});
    }
    let class_hash = class_fingerprint(rule_id, report);
    result["properties"] = result_properties(report, class_hash.as_deref(), synthetic);
    result
}

fn coverage_rule_id(risk_area: &str) -> String {
    let slug = slugify(risk_area);
    format!("strix-coverage/{slug}")
}

fn coverage_rule(rule_id: &str, risk_area: &str) -> Value {
    let description = format!("Coverage of {risk_area} across the assessed attack surface.");
    json!({
        "id": rule_id,
        "name": risk_area,
        "shortDescription": {"text": format!("Coverage: {risk_area}")},
        "fullDescription": {"text": description},
        "defaultConfiguration": {"level": "none"},
        "help": {"text": description, "markdown": description},
        "properties": {"tags": ["coverage"]},
    })
}

fn coverage_kind(outcome: &str) -> Option<&'static str> {
    match outcome {
        "no_issue_found" | "ruled_out" => Some("pass"),
        "not_applicable" => Some("notApplicable"),
        "needs_follow_up" => Some("open"),
        _ => None,
    }
}

fn append_coverage(
    coverage: &Value,
    rules: &mut Vec<Value>,
    indexes: &mut HashMap<String, usize>,
    results: &mut Vec<Value>,
) {
    let Some(entries) = coverage.get("entries").and_then(Value::as_array) else {
        return;
    };
    for entry in entries {
        let outcome = entry.get("outcome").and_then(Value::as_str).unwrap_or("");
        let Some(kind) = coverage_kind(outcome) else {
            continue;
        };
        let risk_area = entry.get("risk_area").and_then(Value::as_str).unwrap_or("");
        let rule_id = coverage_rule_id(risk_area);
        if !indexes.contains_key(&rule_id) {
            indexes.insert(rule_id.clone(), rules.len());
            rules.push(coverage_rule(&rule_id, risk_area));
        }
        let index = indexes[&rule_id];
        let surface = entry.get("surface").and_then(Value::as_str).unwrap_or("");
        let label = entry
            .get("outcome_label")
            .and_then(Value::as_str)
            .unwrap_or("");
        let mut message = format!("{risk_area} — {label}: {surface}");
        if let Some(evidence) = entry.get("evidence").and_then(Value::as_str) {
            if !evidence.is_empty() {
                message.push_str("\n\n");
                message.push_str(evidence);
            }
        }
        results.push(json!({
            "ruleId": rule_id,
            "ruleIndex": index,
            "kind": kind,
            "level": "none",
            "message": {"text": message},
            "locations": [{"logicalLocations": [{"fullyQualifiedName": surface}]}],
            "properties": {"strix": {
                "coverage_outcome": outcome,
                "risk_area": risk_area,
                "surface": surface,
                "recorded_by": entry.get("recorded_by").cloned().unwrap_or_else(|| json!("")),
                "source": entry.get("source").cloned().unwrap_or_else(|| json!("agent_reported")),
            }},
        }));
    }
}

fn coverage_invocation(coverage: &Value) -> Value {
    let completeness = coverage
        .get("completeness")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut invocation = json!({
        "executionSuccessful": completeness.get("complete").and_then(Value::as_bool).unwrap_or(true),
    });
    if let Some(caveats) = completeness.get("caveats").and_then(Value::as_array) {
        if !caveats.is_empty() {
            invocation["toolExecutionNotifications"] = Value::Array(
                caveats
                    .iter()
                    .map(|caveat| json!({"level": "warning", "message": {"text": caveat}}))
                    .collect(),
            );
        }
    }
    invocation
}

/// Build a SARIF 2.1.0 document.
#[must_use]
pub fn build_sarif_document(
    findings: &[Value],
    tool_version: Option<&str>,
    _repository_context: Option<&Value>,
    coverage: Option<&Value>,
) -> Value {
    let mut rules: Vec<Value> = Vec::new();
    let mut indexes: HashMap<String, usize> = HashMap::new();
    let mut results: Vec<Value> = Vec::new();
    let mut synthetic_count = 0_u32;

    for report in findings {
        let (locations, synthetic, _dropped) = build_locations(report);
        if synthetic {
            synthetic_count += 1;
        }
        let rule_id = rule_id(report);
        if !indexes.contains_key(&rule_id) {
            indexes.insert(rule_id.clone(), rules.len());
            rules.push(build_rule(&rule_id, report));
        }
        let index = indexes[&rule_id];
        results.push(build_result(&rule_id, index, report, &locations, synthetic));
    }

    if let Some(coverage) = coverage {
        append_coverage(coverage, &mut rules, &mut indexes, &mut results);
    }

    let mut driver = json!({
        "name": TOOL_NAME,
        "informationUri": TOOL_INFORMATION_URI,
        "rules": rules,
    });
    if let Some(version) = tool_version {
        driver["version"] = json!(version);
    }
    let mut run = json!({
        "tool": {"driver": driver},
        "results": results,
    });
    if let Some(coverage) = coverage {
        run["invocations"] = json!([coverage_invocation(coverage)]);
    }
    if synthetic_count > 0 {
        run["properties"] = json!({"syntheticLocationCount": synthetic_count});
    }

    json!({
        "version": SARIF_VERSION,
        "$schema": SARIF_SCHEMA,
        "runs": [run],
    })
}

/// Write `findings.sarif`.
///
/// # Errors
///
/// Returns [`ReportError::Io`] when the write fails.
pub fn write_sarif(run_dir: &Path, document: &Value) -> Result<(), ReportError> {
    let json = serde_json::to_string_pretty(document).map_err(std::io::Error::other)?;
    std::fs::write(run_dir.join("findings.sarif"), json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn a_cwe_becomes_the_rule_id_and_a_stride_tag() {
        let report = json!({
            "id": "vuln-0001",
            "title": "RCE",
            "severity": "critical",
            "cwe": "cwe: 94"
        });
        assert_eq!(rule_id(&report), "CWE-94");
        assert!(rule_tags("CWE-94", &report).contains(&"stride:E".to_owned()));
    }

    #[test]
    fn a_synthetic_fingerprint_distinguishes_classes() {
        let locations =
            vec![json!({"physicalLocation": {"artifactLocation": {"uri": "SECURITY.md"}}})];
        let xss = json!({"title": "XSS in search", "severity": "high", "target": "t"});
        let sqli = json!({"title": "SQL injection in search", "severity": "high", "target": "t"});
        assert_ne!(
            primary_fingerprint("CWE-79", &xss, &locations, true),
            primary_fingerprint("CWE-89", &sqli, &locations, true)
        );
    }
}
