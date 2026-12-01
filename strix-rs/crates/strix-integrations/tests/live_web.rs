#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use serde_json::{json, Value};
use strix_integrations::WebTools;
use strix_tools::ToolContext;

#[allow(clippy::needless_pass_by_value)]
fn invoke(registry: &strix_tools::ToolRegistry, name: &str, args: Value) -> Value {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
        .block_on(registry.execute(name, &args, &ToolContext::default()))
        .content
        .parse()
        .expect("json")
}

#[test]
fn html_to_text_drops_scripts_and_keeps_readable_text() {
    let text = strix_integrations::web::html_to_text(
        "<html><head><style>x{}</style><title>T</title></head><body><h1>Hello</h1><script>alert(1)</script><p>World &amp; more</p></body></html>",
    );
    assert!(text.contains("Hello"));
    assert!(text.contains("World & more"));
    assert!(!text.contains("alert(1)"));
}

#[test]
#[ignore = "requires outbound network and the live lab target"]
fn the_live_lab_target_is_fetchable() {
    let mut registry = strix_tools::ToolRegistry::core();
    WebTools::new().register_into(&mut registry);
    let page = invoke(
        &registry,
        "web_get_contents",
        json!({"urls": ["https://lab.lemara.tech/"]}),
    );
    assert_eq!(page["success"], true);
    let content = page["pages"][0]["content"].as_str().expect("content");
    assert!(content.contains("IC LAB"), "content was: {content}");
    assert!(page["pages"][0]["error"].is_null());
}
