#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]
#![allow(clippy::too_many_lines)]

//! The six report tools: schemas, filing, revision, deletion and reading.

use std::path::PathBuf;

use serde_json::{json, Value};
use strix_report::{ReportState, ReportToolset};
use strix_tools::{ToolContext, ToolRegistry};

fn run_dir() -> PathBuf {
    std::env::temp_dir().join(format!(
        "strix-report-tools-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ))
}

fn registry() -> (ToolRegistry, PathBuf) {
    let dir = run_dir();
    let _ = std::fs::remove_dir_all(&dir);
    let toolset = ReportToolset::new(ReportState::new("report-tools", dir.clone()));
    (toolset.registry(), dir)
}

#[allow(clippy::needless_pass_by_value)]
fn invoke(registry: &ToolRegistry, name: &str, args: Value) -> Value {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(registry.execute(name, &args, &ToolContext::default()))
        .content
        .parse()
        .expect("json")
}

fn dynamic_args() -> Value {
    json!({
        "title": "SQL injection in login",
        "description": "Input is concatenated into a query.",
        "impact": "Authentication bypass.",
        "target": "https://example.test/app",
        "technical_analysis": "The login handler concatenates the username.",
        "poc_description": "Send a quote in the username.",
        "poc_script_code": "curl -d \"user=' OR 1=1 --\" https://example.test/login",
        "remediation_steps": "Use parameterized queries.",
        "evidence": "A 200 response with an admin session.",
        "assumptions": "The target is in scope.",
        "counterevidence": "No WAF was observed.",
        "confidence": "high",
        "severity_change_conditions": "Severity drops if the input is parameterized.",
        "fix_effort": "medium",
        "cwe": "CWE-89",
        "cvss_breakdown": {
            "attack_vector": "N",
            "attack_complexity": "L",
            "privileges_required": "N",
            "user_interaction": "N",
            "scope": "U",
            "confidentiality": "H",
            "integrity": "H",
            "availability": "H"
        }
    })
}

fn dependency_args() -> Value {
    json!({
        "title": "CVE-2018-18074 in requests 2.19.0",
        "description": "The pinned version leaks credentials on redirect.",
        "target": "https://example.test/app",
        "cve": "CVE-2018-18074",
        "package_name": "requests",
        "package_ecosystem": "PyPI",
        "installed_version": "2.19.0",
        "fixed_version": "2.20.0",
        "advisory_cvss": 7.5,
        "impact": "Credentials leak to an attacker-controlled host.",
        "remediation_steps": "Upgrade to requests 2.20.0 or newer.",
        "assumptions": "Redirects are followed with credentials.",
        "manifest_path": "requirements.txt",
        "contextual_cvss_breakdown": {
            "attack_vector": "N",
            "attack_complexity": "L",
            "privileges_required": "N",
            "user_interaction": "R",
            "scope": "U",
            "confidentiality": "H",
            "integrity": "N",
            "availability": "N"
        },
        "contextual_cvss_reasoning": "Reachable through the login redirect."
    })
}

#[test]
fn every_report_tool_schema_matches_the_fixture() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../strix-contracts/tests/fixtures/golden/tool-schemas.json");
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json");
    let (registry, dir) = registry();
    let schemas = registry.schemas();
    let mut checked = 0;
    for tool in fixture["tools"].as_array().expect("tools") {
        let name = tool["name"].as_str().unwrap_or_default();
        if !name.contains("report") {
            continue;
        }
        if let Some(actual) = schemas
            .iter()
            .find(|candidate| candidate["function"]["name"] == name)
        {
            assert_eq!(
                actual["function"]["description"], tool["description"],
                "{name}"
            );
            assert_eq!(
                actual["function"]["parameters"], tool["parameters"],
                "{name}"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 6);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn creating_dynamic_and_dependency_reports_writes_the_artifacts() {
    let (registry, dir) = registry();
    let created = invoke(&registry, "create_vulnerability_report", dynamic_args());
    assert_eq!(created["success"], true, "{created}");
    assert_eq!(created["severity"], "critical");
    let id = created["report_id"].as_str().expect("id").to_owned();
    assert!(dir.join(format!("vulnerabilities/{id}.md")).is_file());
    let index: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("vulnerabilities.json")).expect("index"),
    )
    .expect("json");
    assert_eq!(index[0]["cwe"], "CWE-89");
    assert!(dir.join("findings.sarif").is_file());
    assert!(dir.join("coverage.json").is_file());

    let dependency = invoke(&registry, "create_dependency_report", dependency_args());
    assert_eq!(dependency["success"], true, "{dependency}");
    let listed = invoke(
        &registry,
        "list_reports",
        json!({"include_details": false, "severity": null, "finding_class": null, "target": null, "search": null}),
    );
    assert_eq!(listed["total_count"], 2);
    let got = invoke(&registry, "get_report", json!({"report_id": id}));
    assert_eq!(got["success"], true);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_revision_rerates_and_drops_stale_reasoning() {
    let (registry, dir) = registry();
    let created = invoke(&registry, "create_vulnerability_report", dynamic_args());
    let id = created["report_id"].as_str().expect("id").to_owned();
    let updated = invoke(
        &registry,
        "update_vulnerability_report",
        json!({
            "report_id": id,
            "update_reason": "Lower severity after review.",
            "cvss_breakdown": {
                "attack_vector": "N", "attack_complexity": "H", "privileges_required": "L",
                "user_interaction": "R", "scope": "U", "confidentiality": "L",
                "integrity": "N", "availability": "N"
            }
        }),
    );
    assert_eq!(updated["success"], true, "{updated}");
    let got = invoke(&registry, "get_report", json!({"report_id": id}));
    assert_eq!(got["report"]["severity"], "low");
    assert!(got["report"].get("severity_change_conditions").is_none());
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_withdrawn_report_leaves_the_index_clean() {
    let (registry, dir) = registry();
    let created = invoke(&registry, "create_vulnerability_report", dynamic_args());
    let id = created["report_id"].as_str().expect("id").to_owned();
    let deleted = invoke(
        &registry,
        "delete_vulnerability_report",
        json!({"report_id": id, "delete_reason": "Disproved by a manual check."}),
    );
    assert_eq!(deleted["success"], true, "{deleted}");
    let listed = invoke(
        &registry,
        "list_reports",
        json!({"include_details": true, "severity": null, "finding_class": null, "target": null, "search": null}),
    );
    assert_eq!(listed["total_count"], 0);
    let _ = std::fs::remove_dir_all(dir);
}
