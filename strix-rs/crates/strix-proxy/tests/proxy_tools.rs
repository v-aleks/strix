#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![allow(
    clippy::missing_panics_doc,
    clippy::missing_errors_doc,
    clippy::needless_pass_by_value
)]

use std::io::{Read, Write};

use serde_json::{json, Value};
use strix_proxy::ProxyTools;
use strix_tools::{ToolContext, ToolRegistry};

fn invoke(
    registry: &ToolRegistry,
    runtime: &tokio::runtime::Runtime,
    name: &str,
    args: Value,
) -> Value {
    runtime
        .block_on(registry.execute(name, &args, &ToolContext::default()))
        .content
        .parse()
        .expect("json")
}

#[test]
fn every_proxy_schema_matches_the_fixture() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../strix-contracts/tests/fixtures/golden/tool-schemas.json");
    let fixture: Value =
        serde_json::from_str(&std::fs::read_to_string(path).expect("fixture")).expect("json");
    let registry = ProxyTools::new().registry();
    let schemas = registry.schemas();
    let mut checked = 0;
    for tool in fixture["tools"].as_array().expect("tools") {
        let name = tool["name"].as_str().unwrap_or_default();
        if ![
            "list_requests",
            "view_request",
            "repeat_request",
            "list_sitemap",
            "view_sitemap_entry",
            "scope_rules",
        ]
        .contains(&name)
        {
            continue;
        }
        let actual = schemas
            .iter()
            .find(|candidate| candidate["function"]["name"] == name)
            .expect("registered");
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
    assert_eq!(checked, 6);
}

#[test]
fn a_request_is_captured_listed_viewed_and_repeated() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listener");
    let address = listener.local_addr().expect("addr");
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buffer = [0_u8; 4096];
            let _ = stream.read(&mut buffer);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\n\r\nhello",
            );
        }
    });

    let registry = ProxyTools::new().registry();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let sent = invoke(
        &registry,
        &runtime,
        "send_request",
        json!({"method": "GET", "url": format!("http://{address}/login"), "headers": {"Accept": "text/plain"}}),
    );
    assert_eq!(sent["success"], true, "{sent}");
    assert_eq!(sent["status"], 200);
    let id = sent["id"].as_str().expect("id").to_owned();

    let listed = invoke(
        &registry,
        &runtime,
        "list_requests",
        json!({"httpql_filter": null, "first": 10, "after": null, "sort_by": "timestamp", "sort_order": "desc", "scope_id": null}),
    );
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["requests"][0]["id"], id);

    let viewed = invoke(
        &registry,
        &runtime,
        "view_request",
        json!({"request_id": id, "part": "both", "search_pattern": null, "page": 1, "page_size": 50}),
    );
    assert_eq!(viewed["success"], true);
    assert!(viewed["request"]["request_raw"]
        .as_str()
        .expect("raw")
        .contains("GET /login"));

    let repeated = invoke(
        &registry,
        &runtime,
        "repeat_request",
        json!({"request_id": id, "modifications": {"method": "POST"}}),
    );
    assert_eq!(repeated["success"], true, "{repeated}");
    assert_eq!(repeated["status"], 200);

    let sitemap = invoke(
        &registry,
        &runtime,
        "list_sitemap",
        json!({"scope_id": null, "parent_id": null, "depth": "DIRECT", "page": 1}),
    );
    assert_eq!(sitemap["success"], true);
    assert_eq!(sitemap["total_count"], 1);
    let entry = sitemap["entries"][0]["id"].as_str().expect("entry");
    let viewed_entry = invoke(
        &registry,
        &runtime,
        "view_sitemap_entry",
        json!({"entry_id": entry}),
    );
    assert_eq!(viewed_entry["success"], true);

    let _ = server.join();
}

#[test]
#[ignore = "requires outbound network and the live lab target"]
fn the_live_lab_can_be_requested_and_replayed() {
    let registry = ProxyTools::new().registry();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    let sent = invoke(
        &registry,
        &runtime,
        "send_request",
        json!({"method": "GET", "url": "https://lab.lemara.tech/", "headers": {"Accept": "text/html"}}),
    );
    assert_eq!(sent["success"], true, "{sent}");
    assert_eq!(sent["status"], 200);
    let id = sent["id"].as_str().expect("id");
    let listed = invoke(
        &registry,
        &runtime,
        "list_requests",
        json!({"httpql_filter": "req.host.eq:\"lab.lemara.tech\"", "first": 10, "after": null, "sort_by": "timestamp", "sort_order": "desc", "scope_id": null}),
    );
    assert_eq!(listed["count"], 1);
    let repeated = invoke(
        &registry,
        &runtime,
        "repeat_request",
        json!({"request_id": id, "modifications": null}),
    );
    assert_eq!(repeated["success"], true, "{repeated}");
    assert_eq!(repeated["status"], 200);
}
