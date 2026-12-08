//! Local HTTP capture and the six proxy-facing tools.
//!
//! Python talks to Caido over its GraphQL API. For local deployments this crate
//! provides the same tool surface over an in-process capture store: any call
//! made through `send_request` (or repeated through `repeat_request`) becomes a
//! captured exchange that `list_requests`, `view_request` and the sitemap tools
//! can inspect. A Caido-backed transport can replace the store later without
//! changing the schemas.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use strix_memory::{HttpExchangeRecord, MemoryEvent, MemorySink};
use strix_tools::fixture::fixture_spec;
use strix_tools::{Tool, ToolContext, ToolRegistry, ToolResponse, ToolSpec};

const MAX_BODY_CHARS: usize = 20_000;
const MAX_EXCHANGES: usize = 5_000;

/// One captured HTTP exchange.
#[derive(Debug, Clone)]
struct Exchange {
    id: String,
    method: String,
    url: String,
    request_headers: BTreeMap<String, String>,
    request_body: String,
    status: Option<u16>,
    response_headers: BTreeMap<String, String>,
    response_body: String,
    timestamp: String,
    elapsed_ms: u128,
}

#[derive(Debug, Clone, Default)]
struct Scope {
    id: String,
    name: String,
    allowlist: Vec<String>,
    denylist: Vec<String>,
}

#[derive(Default)]
struct ProxyState {
    exchanges: Vec<Exchange>,
    scopes: BTreeMap<String, Scope>,
    next_request: u64,
    next_scope: u64,
}

/// Where the captured exchanges are mirrored, and the run they belong to.
pub type MemorySlot = (Arc<dyn MemorySink>, String);

/// A capture store shared by all proxy tools.
#[derive(Clone)]
pub struct ProxyTools {
    state: Arc<Mutex<ProxyState>>,
    client: reqwest::Client,
    /// Where the captured exchanges are mirrored, when memory is enabled.
    memory: Arc<Mutex<Option<MemorySlot>>>,
}

impl ProxyTools {
    /// Create an empty capture store.
    #[must_use]
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .user_agent("strix-rust/0.1")
            .build()
            .unwrap_or_default();
        Self {
            state: Arc::new(Mutex::new(ProxyState::default())),
            client,
            memory: Arc::new(Mutex::new(None)),
        }
    }

    /// Mirror the captured exchanges into the memory store.
    pub fn set_memory(&self, sink: Arc<dyn MemorySink>, run_id: impl Into<String>) {
        if let Ok(mut slot) = self.memory.lock() {
            *slot = Some((sink, run_id.into()));
        }
    }

    /// Add the proxy tools to a registry.
    pub fn register_into(&self, registry: &mut ToolRegistry) {
        for name in [
            "list_requests",
            "view_request",
            "repeat_request",
            "list_sitemap",
            "view_sitemap_entry",
            "scope_rules",
        ] {
            if let Some(spec) = fixture_spec(name) {
                registry.register(Arc::new(ProxyTool {
                    spec,
                    kind: ProxyToolKind::from_name(name),
                    tools: self.clone(),
                }));
            }
        }
        registry.register(Arc::new(ProxyTool {
            spec: send_request_spec(),
            kind: ProxyToolKind::Send,
            tools: self.clone(),
        }));
    }

    /// The capture tools as a registry.
    #[must_use]
    pub fn registry(&self) -> ToolRegistry {
        let mut registry = ToolRegistry::core();
        self.register_into(&mut registry);
        registry
    }

    fn record(&self, exchange: Exchange) {
        self.mirror(&exchange);
        if let Ok(mut state) = self.state.lock() {
            if state.exchanges.len() >= MAX_EXCHANGES {
                state.exchanges.remove(0);
            }
            state.exchanges.push(exchange);
        }
    }

    /// Mirror one exchange into the memory store.
    fn mirror(&self, exchange: &Exchange) {
        let slot = self.memory.lock().ok().and_then(|slot| slot.clone());
        let Some((sink, run_id)) = slot else {
            return;
        };
        let headers = |map: &BTreeMap<String, String>| {
            serde_json::Value::Object(
                map.iter()
                    .map(|(key, value)| (key.clone(), serde_json::Value::String(value.clone())))
                    .collect(),
            )
        };
        sink.record(MemoryEvent::HttpExchange(HttpExchangeRecord {
            run_id,
            exchange_id: exchange.id.clone(),
            method: exchange.method.clone(),
            url: exchange.url.clone(),
            status: exchange.status,
            request_headers: Some(headers(&exchange.request_headers)),
            request_body: Some(exchange.request_body.clone()),
            response_headers: Some(headers(&exchange.response_headers)),
            response_body: Some(exchange.response_body.clone()),
            duration_ms: u64::try_from(exchange.elapsed_ms).ok(),
            created_at: exchange.timestamp.clone(),
        }));
    }
}

impl Default for ProxyTools {
    fn default() -> Self {
        Self::new()
    }
}

fn send_request_spec() -> ToolSpec {
    ToolSpec::new(
        "send_request",
        "Send one HTTP request through the local capture store. Captured exchanges \
         are visible to list_requests, view_request and the sitemap tools.",
        json!({
            "type": "object",
            "properties": {
                "method": {"type": "string", "description": "HTTP method (GET, POST, ...)."},
                "url": {"type": "string", "description": "Absolute http(s) URL."},
                "headers": {"type": "object", "description": "Request headers."},
                "body": {"type": ["string", "null"], "description": "Request body."},
                "timeout_seconds": {"type": "integer", "description": "Per-request timeout."}
            },
            "required": ["method", "url", "headers"],
            "additionalProperties": false
        }),
    )
}

#[derive(Debug, Clone, Copy)]
enum ProxyToolKind {
    List,
    View,
    Repeat,
    Sitemap,
    SitemapEntry,
    Scope,
    Send,
}

impl ProxyToolKind {
    fn from_name(name: &str) -> Self {
        match name {
            "list_requests" => Self::List,
            "view_request" => Self::View,
            "repeat_request" => Self::Repeat,
            "list_sitemap" => Self::Sitemap,
            "view_sitemap_entry" => Self::SitemapEntry,
            "scope_rules" => Self::Scope,
            _ => Self::Send,
        }
    }
}

struct ProxyTool {
    spec: ToolSpec,
    kind: ProxyToolKind,
    tools: ProxyTools,
}

#[async_trait]
impl Tool for ProxyTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, args: &Value, _context: &ToolContext) -> ToolResponse {
        let result = match self.kind {
            ProxyToolKind::List => self.list(args),
            ProxyToolKind::View => self.view(args),
            ProxyToolKind::Repeat => self.repeat(args).await,
            ProxyToolKind::Sitemap => self.sitemap(args),
            ProxyToolKind::SitemapEntry => self.sitemap_entry(args),
            ProxyToolKind::Scope => self.scope(args),
            ProxyToolKind::Send => self.send(args).await,
        };
        match result {
            Ok(value) => ToolResponse::success(value.to_string()),
            Err(error) => {
                ToolResponse::error(json!({"success": false, "error": error}).to_string())
            }
        }
    }
}

impl ProxyTool {
    fn list(&self, args: &Value) -> Result<Value, String> {
        let first = usize::try_from(args.get("first").and_then(Value::as_u64).unwrap_or(50))
            .unwrap_or(50)
            .clamp(1, 200);
        let after = args.get("after").and_then(Value::as_str);
        let filter = args.get("httpql_filter").and_then(Value::as_str);
        let descending = args
            .get("sort_order")
            .and_then(Value::as_str)
            .unwrap_or("desc")
            == "desc";
        let state = self
            .tools
            .state
            .lock()
            .map_err(|_| "proxy state is poisoned")?;
        let mut exchanges: Vec<&Exchange> = state
            .exchanges
            .iter()
            .filter(|exchange| filter.is_none_or(|filter| matches_filter(exchange, filter)))
            .collect();
        exchanges.sort_by(|left, right| {
            if descending {
                right.id.cmp(&left.id)
            } else {
                left.id.cmp(&right.id)
            }
        });
        let start = after
            .and_then(|after| exchanges.iter().position(|exchange| exchange.id == after))
            .map_or(0, |index| index + 1);
        let page: Vec<Value> = exchanges
            .into_iter()
            .skip(start)
            .take(first)
            .map(summary)
            .collect();
        Ok(json!({
            "success": true,
            "requests": page,
            "count": page.len(),
            "has_more": false,
        }))
    }

    fn view(&self, args: &Value) -> Result<Value, String> {
        let request_id = required(args, "request_id")?;
        let part = args
            .get("part")
            .and_then(Value::as_str)
            .unwrap_or("request");
        let state = self
            .tools
            .state
            .lock()
            .map_err(|_| "proxy state is poisoned")?;
        let exchange = state
            .exchanges
            .iter()
            .find(|exchange| exchange.id == request_id)
            .ok_or_else(|| format!("request {request_id} not found"))?;
        let mut value = summary(exchange);
        if part == "request" || part == "both" {
            value["request_raw"] = json!(render_request(exchange));
            value["request_headers"] = json!(exchange.request_headers);
            value["request_body"] = json!(truncate(&exchange.request_body));
        }
        if part == "response" || part == "both" {
            value["response_raw"] = json!(render_response(exchange));
            value["response_headers"] = json!(exchange.response_headers);
            value["response_body"] = json!(truncate(&exchange.response_body));
        }
        Ok(json!({"success": true, "request": value}))
    }

    async fn repeat(&self, args: &Value) -> Result<Value, String> {
        let request_id = required(args, "request_id")?;
        let modifications = args
            .get("modifications")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        let original = {
            let state = self
                .tools
                .state
                .lock()
                .map_err(|_| "proxy state is poisoned")?;
            state
                .exchanges
                .iter()
                .find(|exchange| exchange.id == request_id)
                .cloned()
                .ok_or_else(|| format!("request {request_id} not found"))?
        };
        let method = modifications
            .get("method")
            .and_then(Value::as_str)
            .unwrap_or(&original.method)
            .to_uppercase();
        let url = modifications
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or(&original.url)
            .to_owned();
        let body = modifications
            .get("body")
            .and_then(Value::as_str)
            .map_or_else(|| original.request_body.clone(), str::to_owned);
        let headers = modifications
            .get("headers")
            .and_then(Value::as_object)
            .map_or_else(|| original.request_headers.clone(), header_map);
        self.send_raw(&method, &url, &headers, &body).await
    }

    fn sitemap(&self, args: &Value) -> Result<Value, String> {
        let page = usize::try_from(args.get("page").and_then(Value::as_u64).unwrap_or(1))
            .unwrap_or(1)
            .max(1);
        let page_size = 50;
        let state = self
            .tools
            .state
            .lock()
            .map_err(|_| "proxy state is poisoned")?;
        let mut entries: BTreeMap<String, Value> = BTreeMap::new();
        for exchange in &state.exchanges {
            let site_id = format!("site-{:08x}", stable_hash(&exchange.url));
            entries.entry(site_id.clone()).or_insert_with(|| {
                json!({
                    "id": site_id,
                    "kind": "request",
                    "label": exchange.url,
                    "has_descendants": false,
                    "request": {
                        "method": exchange.method,
                        "path": url_path(&exchange.url),
                        "status_code": exchange.status,
                    }
                })
            });
        }
        let total = entries.len();
        let start = (page - 1) * page_size;
        let page_entries: Vec<Value> = entries.into_values().skip(start).take(page_size).collect();
        let total_pages = total.div_ceil(page_size);
        Ok(json!({
            "success": true,
            "entries": page_entries,
            "page": page,
            "page_size": page_size,
            "total_pages": total_pages,
            "total_count": total,
            "has_more": page < total_pages,
        }))
    }

    fn sitemap_entry(&self, args: &Value) -> Result<Value, String> {
        let entry_id = required(args, "entry_id")?;
        let state = self
            .tools
            .state
            .lock()
            .map_err(|_| "proxy state is poisoned")?;
        let mut matches = Vec::new();
        for exchange in &state.exchanges {
            let site_id = format!("site-{:08x}", stable_hash(&exchange.url));
            if site_id == entry_id {
                matches.push(exchange);
            }
        }
        let Some(first) = matches.first() else {
            return Ok(
                json!({"success": false, "error": format!("sitemap entry {entry_id} not found")}),
            );
        };
        Ok(json!({
            "success": true,
            "entry": {
                "id": entry_id,
                "kind": "request",
                "label": first.url,
                "has_descendants": false,
                "request": {
                    "method": first.method,
                    "path": url_path(&first.url),
                    "response": {"status_code": first.status, "length": first.response_body.len()},
                },
                "related_requests": {
                    "requests": matches.iter().map(|exchange| summary(exchange)).collect::<Vec<_>>(),
                    "total_count": matches.len(),
                }
            }
        }))
    }

    fn scope(&self, args: &Value) -> Result<Value, String> {
        let action = required(args, "action")?.to_lowercase();
        let allowlist = string_list(args.get("allowlist"));
        let denylist = string_list(args.get("denylist"));
        let scope_id = args
            .get("scope_id")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let scope_name = args
            .get("scope_name")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let mut state = self
            .tools
            .state
            .lock()
            .map_err(|_| "proxy state is poisoned")?;
        match action.as_str() {
            "list" => Ok(json!({
                "success": true,
                "scopes": state.scopes.values().map(scope_json).collect::<Vec<_>>(),
            })),
            "get" => {
                let id = scope_id.ok_or("scope_id required for get")?;
                let scope = state.scopes.get(&id).ok_or("scope not found")?;
                Ok(json!({"success": true, "scope": scope_json(scope)}))
            }
            "create" => {
                let name = scope_name.ok_or("scope_name required for create")?;
                state.next_scope += 1;
                let id = format!("scope-{:04}", state.next_scope);
                state.scopes.insert(
                    id.clone(),
                    Scope {
                        id: id.clone(),
                        name,
                        allowlist,
                        denylist,
                    },
                );
                Ok(json!({"success": true, "scope": scope_json(&state.scopes[&id])}))
            }
            "update" => {
                let id = scope_id.ok_or("scope_id required for update")?;
                let name = scope_name.ok_or("scope_name required for update")?;
                let scope = state.scopes.get_mut(&id).ok_or("scope not found")?;
                scope.name = name;
                scope.allowlist = allowlist;
                scope.denylist = denylist;
                Ok(json!({"success": true, "scope": scope_json(scope)}))
            }
            "delete" => {
                let id = scope_id.ok_or("scope_id required for delete")?;
                state.scopes.remove(&id).ok_or("scope not found")?;
                Ok(json!({"success": true, "deleted": id}))
            }
            other => Err(format!("unknown action `{other}`")),
        }
    }

    async fn send(&self, args: &Value) -> Result<Value, String> {
        let method = required(args, "method")?.to_uppercase();
        let url = required(args, "url")?;
        let headers = args
            .get("headers")
            .and_then(Value::as_object)
            .map_or_else(BTreeMap::new, header_map);
        let body = args
            .get("body")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        self.send_raw(&method, &url, &headers, &body).await
    }

    async fn send_raw(
        &self,
        method: &str,
        url: &str,
        headers: &BTreeMap<String, String>,
        body: &str,
    ) -> Result<Value, String> {
        if !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err("url must start with http:// or https://".to_owned());
        }
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|error| format!("invalid method: {error}"))?;
        let mut request = self.tools.client.request(method.clone(), url);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        if !body.is_empty() {
            request = request.body(body.to_owned());
        }
        let started = Instant::now();
        let response = request
            .send()
            .await
            .map_err(|error| format!("request failed: {error}"))?;
        let status = response.status().as_u16();
        let response_headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.to_string(), value.to_owned()))
            })
            .collect::<BTreeMap<_, _>>();
        let response_body = response
            .text()
            .await
            .map_err(|error| format!("body failed: {error}"))?;
        let id = {
            let mut state = self
                .tools
                .state
                .lock()
                .map_err(|_| "proxy state is poisoned")?;
            state.next_request += 1;
            format!("req-{:04}", state.next_request)
        };
        let exchange = Exchange {
            id: id.clone(),
            method: method.as_str().to_owned(),
            url: url.to_owned(),
            request_headers: headers.clone(),
            request_body: body.to_owned(),
            status: Some(status),
            response_headers: response_headers.clone(),
            response_body: truncate(&response_body),
            timestamp: chrono::Utc::now()
                .format("%Y-%m-%d %H:%M:%S UTC")
                .to_string(),
            elapsed_ms: started.elapsed().as_millis(),
        };
        self.tools.record(exchange);
        Ok(json!({
            "success": true,
            "id": id,
            "status": status,
            "elapsed_ms": started.elapsed().as_millis(),
            "response_headers": response_headers,
            "response_body": truncate(&response_body),
            "response_body_truncated": response_body.len() > MAX_BODY_CHARS,
        }))
    }
}

fn summary(exchange: &Exchange) -> Value {
    json!({
        "id": exchange.id,
        "method": exchange.method,
        "url": exchange.url,
        "host": url_host(&exchange.url),
        "path": url_path(&exchange.url),
        "status": exchange.status,
        "timestamp": exchange.timestamp,
        "request_length": exchange.request_body.len(),
        "response_length": exchange.response_body.len(),
        "elapsed_ms": exchange.elapsed_ms,
    })
}

fn render_request(exchange: &Exchange) -> String {
    let mut lines = vec![format!(
        "{} {} HTTP/1.1",
        exchange.method,
        url_path(&exchange.url)
    )];
    for (name, value) in &exchange.request_headers {
        lines.push(format!("{name}: {value}"));
    }
    lines.push(String::new());
    lines.push(exchange.request_body.clone());
    lines.join("\r\n")
}

fn render_response(exchange: &Exchange) -> String {
    let mut lines = vec![format!("HTTP/1.1 {}", exchange.status.unwrap_or(0))];
    for (name, value) in &exchange.response_headers {
        lines.push(format!("{name}: {value}"));
    }
    lines.push(String::new());
    lines.push(exchange.response_body.clone());
    lines.join("\r\n")
}

fn matches_filter(exchange: &Exchange, filter: &str) -> bool {
    let lower = filter.to_lowercase();
    let mut clauses = lower.split(" and ");
    clauses.all(|clause| {
        let clause = clause.trim();
        if clause.contains("req.method") {
            clause.contains(&exchange.method.to_lowercase())
        } else if clause.contains("resp.code") {
            clause.contains(&exchange.status.unwrap_or(0).to_string())
        } else if clause.contains("req.path") {
            clause.contains(&url_path(&exchange.url).to_lowercase())
        } else if clause.contains("req.host") {
            clause.contains(&url_host(&exchange.url).to_lowercase())
        } else {
            true
        }
    })
}

fn scope_json(scope: &Scope) -> Value {
    json!({
        "id": scope.id,
        "name": scope.name,
        "allowlist": scope.allowlist,
        "denylist": scope.denylist,
    })
}

fn header_map(map: &Map<String, Value>) -> BTreeMap<String, String> {
    map.iter()
        .filter_map(|(name, value)| value.as_str().map(|value| (name.clone(), value.to_owned())))
        .collect()
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn required(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{key} is required"))
}

fn truncate(value: &str) -> String {
    value.chars().take(MAX_BODY_CHARS).collect()
}

fn url_host(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.split('/').next())
        .unwrap_or(url)
        .to_owned()
}

fn url_path(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|rest| rest.find('/').map(|index| &rest[index..]))
        .unwrap_or("/")
        .to_owned()
}

fn stable_hash(value: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    #[test]
    fn paths_and_hosts_are_split() {
        assert_eq!(url_host("https://lab.lemara.tech/a/b"), "lab.lemara.tech");
        assert_eq!(url_path("https://lab.lemara.tech/a/b"), "/a/b");
        assert_eq!(url_path("https://lab.lemara.tech"), "/");
    }

    #[test]
    fn a_scope_round_trips_through_the_store() {
        let tools = ProxyTools::new();
        let registry = tools.registry();
        let context = ToolContext::default();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let created: Value = runtime
            .block_on(registry.execute(
                "scope_rules",
                &json!({"action": "create", "scope_name": "lab", "allowlist": ["lab.lemara.tech"], "denylist": null, "scope_id": null}),
                &context,
            ))
            .content
            .parse()
            .expect("json");
        assert_eq!(created["success"], true);
        let listed: Value = runtime
            .block_on(registry.execute(
                "scope_rules",
                &json!({"action": "list", "allowlist": null, "denylist": null, "scope_id": null, "scope_name": null}),
                &context,
            ))
            .content
            .parse()
            .expect("json");
        assert_eq!(listed["scopes"].as_array().expect("scopes").len(), 1);
    }
}
