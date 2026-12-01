#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(clippy::missing_panics_doc, clippy::missing_errors_doc)]

//! The 20 golden scenarios exported from the Python engine.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value};
use strix_report::ReportState;

const TIMESTAMP: &str = "<TIMESTAMP>";
const RUN_ID: &str = "<RUN_ID>";
const END_TIME: &str = "<END_TIME>";

struct Scenario {
    name: &'static str,
    findings: Vec<Value>,
    coverage: Vec<(&'static str, &'static str, &'static str, &'static str)>,
}

fn cvss(severity: &str) -> Value {
    match severity {
        "critical" => json!({"AV":"N","AC":"L","PR":"N","UI":"N","S":"C","C":"H","I":"H","A":"H"}),
        "high" => json!({"AV":"N","AC":"L","PR":"N","UI":"N","S":"U","C":"H","I":"H","A":"N"}),
        "medium" => json!({"AV":"N","AC":"L","PR":"L","UI":"N","S":"U","C":"H","I":"N","A":"N"}),
        "low" => json!({"AV":"L","AC":"H","PR":"L","UI":"N","S":"U","C":"L","I":"N","A":"N"}),
        _ => json!({"AV":"L","AC":"H","PR":"H","UI":"R","S":"U","C":"N","I":"N","A":"N"}),
    }
}

fn finding(title: &str, severity: &str) -> Map<String, Value> {
    let mut fields = Map::new();
    for (key, value) in [
        ("title", json!(title)),
        ("severity", json!(severity)),
        ("description", json!(format!("Description of {title}."))),
        ("impact", json!(format!("Impact of {title}."))),
        ("target", json!("https://example.test/app")),
        (
            "technical_analysis",
            json!(format!("Technical analysis of {title}.")),
        ),
        (
            "poc_description",
            json!(format!("Proof of concept for {title}.")),
        ),
        (
            "poc_script_code",
            json!("```bash\ncurl https://example.test/app\n```"),
        ),
        (
            "remediation_steps",
            json!(format!("Remediate {title} by validating input.")),
        ),
        ("evidence", json!(format!("Observed evidence for {title}."))),
        ("assumptions", json!("The target is in scope.")),
        ("counterevidence", json!("No counterevidence was found.")),
        ("confidence", json!("high")),
        ("confidence_rationale", json!("Reproduced twice.")),
        (
            "severity_change_conditions",
            json!("Severity drops once the fix ships."),
        ),
        ("fix_effort", json!("medium")),
        ("cvss_breakdown", cvss(severity)),
    ] {
        fields.insert(key.to_owned(), value);
    }
    fields
}

fn with(fields: impl Into<Value>, key: &str, value: Value) -> Value {
    let mut fields = fields.into();
    if let Some(object) = fields.as_object_mut() {
        object.insert(key.to_owned(), value);
    }
    fields
}

fn cwe(fields: Map<String, Value>, value: &str) -> Value {
    with(fields, "cwe", json!(value))
}

#[allow(clippy::too_many_arguments)]
fn dependency(
    title: &str,
    severity: &str,
    cve_id: &str,
    package: &str,
    ecosystem: &str,
    installed: &str,
    fixed: &str,
    introduced: &str,
    path: &str,
) -> Value {
    let mut fields = finding(title, severity);
    fields.insert("cwe".to_owned(), json!("CWE-1395"));
    fields.insert("cve".to_owned(), json!(cve_id));
    fields.insert("finding_class".to_owned(), json!("dependency_cve"));
    fields.insert(
        "dependency_metadata".to_owned(),
        json!({
            "package_name": package,
            "package_ecosystem": ecosystem,
            "installed_version": installed,
            "fixed_version": fixed,
            "introduced_by": introduced,
            "dependency_path": path
        }),
    );
    Value::Object(fields)
}

fn scenarios() -> Vec<Scenario> {
    let mut single_high = cwe(finding("SQL injection in login", "high"), "CWE-89");
    single_high["code_locations"] = json!([{
        "file": "app/login.py", "start_line": 42, "end_line": 44,
        "snippet": "cursor.execute(query % user_input)", "label": "sink"
    }]);
    let endpoint_one = with(
        cwe(
            finding(
                "Broken object level authorization on /api/users/{id}",
                "high",
            ),
            "CWE-639",
        ),
        "endpoint",
        json!("/api/users/{id}"),
    );
    let mut endpoint_one = endpoint_one;
    endpoint_one["method"] = json!("GET");
    let mut endpoint_two = with(
        cwe(
            finding("Missing rate limit on /api/login", "low"),
            "CWE-770",
        ),
        "endpoint",
        json!("/api/login"),
    );
    endpoint_two["method"] = json!("POST");
    vec![
        Scenario {
            name: "empty-scan",
            findings: vec![],
            coverage: vec![],
        },
        Scenario {
            name: "single-critical",
            findings: vec![cwe(
                finding("Unauthenticated RCE in upload handler", "critical"),
                "CWE-94",
            )],
            coverage: vec![],
        },
        Scenario {
            name: "single-high-with-code-location",
            findings: vec![single_high],
            coverage: vec![],
        },
        Scenario {
            name: "two-findings-same-cwe",
            findings: vec![
                cwe(finding("SQL injection in login", "high"), "CWE-89"),
                cwe(finding("SQL injection in search", "medium"), "CWE-89"),
            ],
            coverage: vec![],
        },
        Scenario {
            name: "endpoint-findings",
            findings: vec![endpoint_one, endpoint_two],
            coverage: vec![],
        },
        Scenario {
            name: "all-severities",
            findings: ["critical", "high", "medium", "low", "info"]
                .iter()
                .enumerate()
                .map(|(index, severity)| {
                    cwe(
                        finding(&format!("Finding with severity {severity}"), severity),
                        &format!("CWE-{}", 100 + index),
                    )
                })
                .collect(),
            coverage: vec![],
        },
        Scenario {
            name: "dependency-cve",
            findings: vec![dependency(
                "Vulnerable dependency: requests 2.19.0",
                "high",
                "CVE-2018-18074",
                "requests",
                "PyPI",
                "2.19.0",
                "2.20.0",
                "app/api.py",
                "app > requirements.txt > requests",
            )],
            coverage: vec![],
        },
        Scenario {
            name: "title-with-formula-prefix",
            findings: vec![cwe(
                finding("=cmd|'/C calc'!A1 in report title", "medium"),
                "CWE-79",
            )],
            coverage: vec![],
        },
        Scenario {
            name: "title-with-backticks",
            findings: vec![cwe(
                finding("Reflected XSS via ``code`` marker", "medium"),
                "CWE-79",
            )],
            coverage: vec![],
        },
        Scenario {
            name: "coverage-reported",
            findings: vec![cwe(finding("Stored XSS in comment body", "high"), "CWE-79")],
            coverage: vec![(
                "comment_body",
                "xss",
                "reported",
                "Payload stored and rendered unescaped.",
            )],
        },
        Scenario {
            name: "coverage-ruled-out",
            findings: vec![],
            coverage: vec![(
                "admin_panel",
                "access_control",
                "ruled_out",
                "All endpoints require a session with the admin role.",
            )],
        },
        Scenario {
            name: "coverage-not-applicable",
            findings: vec![],
            coverage: vec![(
                "graphql",
                "injection",
                "not_applicable",
                "The target exposes no GraphQL endpoint.",
            )],
        },
        Scenario {
            name: "coverage-needs-follow-up",
            findings: vec![],
            coverage: vec![(
                "websocket",
                "authn",
                "needs_follow_up",
                "Token expiry behaviour could not be observed.",
            )],
        },
        Scenario {
            name: "coverage-no-issue-found",
            findings: vec![],
            coverage: vec![(
                "static_assets",
                "info_disclosure",
                "no_issue_found",
                "No secrets found in served assets.",
            )],
        },
        Scenario {
            name: "coverage-mixed",
            findings: vec![cwe(finding("Open redirect on /logout", "low"), "CWE-601")],
            coverage: vec![
                (
                    "logout",
                    "open_redirect",
                    "reported",
                    "The next parameter accepts an absolute URL.",
                ),
                (
                    "password_reset",
                    "authn",
                    "ruled_out",
                    "Reset tokens are single use and expire in 15 minutes.",
                ),
                (
                    "file_upload",
                    "path_traversal",
                    "needs_follow_up",
                    "Upload path sanitization needs a second look.",
                ),
            ],
        },
        Scenario {
            name: "code-locations-with-fix",
            findings: vec![with(
                cwe(
                    finding("Command injection in ping utility", "critical"),
                    "CWE-78",
                ),
                "code_locations",
                json!([{
                    "file": "app/net/ping.py", "start_line": 10, "end_line": 12,
                    "snippet": "subprocess.run(f'ping {host}', shell=True)", "label": "sink",
                    "fix_before": "subprocess.run(f'ping {host}', shell=True)",
                    "fix_after": "subprocess.run(['ping', host], shell=False)"
                }]),
            )],
            coverage: vec![],
        },
        Scenario {
            name: "multiple-code-locations",
            findings: vec![with(
                cwe(
                    finding("Path traversal in download handler", "high"),
                    "CWE-22",
                ),
                "code_locations",
                json!([
                    {"file":"app/files/download.py","start_line":21,"end_line":23,"snippet":"open(os.path.join(root, name))","label":"sink"},
                    {"file":"app/files/preview.py","start_line":55,"end_line":57,"snippet":"open(os.path.join(root, name))","label":"sink"}
                ]),
            )],
            coverage: vec![],
        },
        Scenario {
            name: "no-cwe-no-location",
            findings: vec![Value::Object(finding(
                "Informational observation about headers",
                "info",
            ))],
            coverage: vec![],
        },
        Scenario {
            name: "mixed-classes",
            findings: vec![
                cwe(finding("SQL injection in orders", "high"), "CWE-89"),
                dependency(
                    "Vulnerable dependency: lodash 4.17.15",
                    "medium",
                    "CVE-2020-8203",
                    "lodash",
                    "npm",
                    "4.17.15",
                    "4.17.19",
                    "package.json",
                    "app > package.json > lodash",
                ),
                cwe(finding("Missing security headers", "low"), "CWE-693"),
            ],
            coverage: vec![],
        },
        Scenario {
            name: "long-title",
            findings: vec![cwe(
                finding(
                    &format!(
                        "A very long finding title {}",
                        "describing the impact in detail ".repeat(8)
                    ),
                    "medium",
                ),
                "CWE-400",
            )],
            coverage: vec![],
        },
    ]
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
fn every_golden_scenario_matches_the_python_artifacts() {
    let root =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../strix-contracts/tests/fixtures/golden");
    let temp = std::env::temp_dir().join(format!("strix-report-golden-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp);

    for scenario in scenarios() {
        let run_dir = temp.join(scenario.name);
        let mut state = ReportState::new(scenario.name, run_dir.clone());
        state.set_targets(json!([{"target": "https://example.test/app", "type": "url"}]));
        state.set_scan_mode("quick");
        state.set_scope_mode("auto");
        state.set_final_scan_result("# Executive Summary\n\nNo critical issues remain open.\n\n# Methodology\n\nAutomated review of every reachable surface.\n\n# Technical Analysis\n\nSee the individual findings.\n\n# Recommendations\n\nFix the findings above.\n");
        let mut timestamps = BTreeSet::new();
        for finding in scenario.findings {
            let id = state.add_finding(finding).expect("a finding");
            let filed = state
                .findings()
                .iter()
                .find(|finding| finding["id"] == id)
                .and_then(|finding| finding["timestamp"].as_str())
                .expect("timestamp")
                .to_owned();
            timestamps.insert(filed);
        }
        for (surface, risk_area, outcome, evidence) in scenario.coverage {
            state.record_coverage(surface, risk_area, outcome, evidence, "Root Agent");
        }
        state.save(true).expect("artifacts");

        let fixture = root.join(format!("scenario-{}", scenario.name));
        for name in [
            "run.json",
            "vulnerabilities.json",
            "findings.sarif",
            "coverage.json",
        ] {
            let actual = run_dir.join(name);
            let expected = fixture.join(name);
            if !expected.is_file() {
                assert!(
                    !actual.is_file(),
                    "{name} must not exist for {}",
                    scenario.name
                );
                continue;
            }
            let mut actual_value = read_json(&actual);
            normalize(&mut actual_value);
            assert_eq!(
                actual_value,
                read_json(&expected),
                "{name} differs in {}",
                scenario.name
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
                    "vulnerabilities/{file} differs in {}",
                    scenario.name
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
                "vulnerabilities.csv differs in {}",
                scenario.name
            );
        }
    }

    let _ = std::fs::remove_dir_all(temp);
}
