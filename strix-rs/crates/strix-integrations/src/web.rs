//! Web research tools: search and full-text fetch.
//!
//! Local deployments default to `DuckDuckGo` HTML search and a direct HTTP
//! fetch; no API key is required. The Python engine can use Exa/Perplexity,
//! whose integrations are configured separately.

use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use strix_tools::fixture::fixture_spec;
use strix_tools::{Tool, ToolContext, ToolRegistry, ToolResponse, ToolSpec};

const MAX_URLS: usize = 10;
const MAX_BODY_BYTES: usize = 2_000_000;
const MAX_CONTENT_CHARS: usize = 40_000;

/// Web tools share one HTTP client.
#[derive(Clone)]
pub struct WebTools {
    client: reqwest::Client,
}

impl WebTools {
    /// Create the tools with a bounded HTTP client.
    #[must_use]
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(25))
            .user_agent("strix-rust/0.1")
            .build()
            .unwrap_or_default();
        Self { client }
    }

    /// Add `web_search` and `web_get_contents` to a registry.
    pub fn register_into(&self, registry: &mut ToolRegistry) {
        for name in ["web_search", "web_get_contents"] {
            if let Some(spec) = fixture_spec(name) {
                registry.register(std::sync::Arc::new(WebTool {
                    spec,
                    kind: if name == "web_search" {
                        WebToolKind::Search
                    } else {
                        WebToolKind::Contents
                    },
                    client: self.client.clone(),
                }));
            }
        }
    }

    /// The web tools as a registry.
    #[must_use]
    pub fn registry(&self) -> ToolRegistry {
        let mut registry = ToolRegistry::core();
        self.register_into(&mut registry);
        registry
    }
}

impl Default for WebTools {
    fn default() -> Self {
        Self::new()
    }
}

enum WebToolKind {
    Search,
    Contents,
}

struct WebTool {
    spec: ToolSpec,
    kind: WebToolKind,
    client: reqwest::Client,
}

#[async_trait]
impl Tool for WebTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn invoke(&self, args: &Value, _context: &ToolContext) -> ToolResponse {
        let result = match self.kind {
            WebToolKind::Search => self.search(args).await,
            WebToolKind::Contents => self.contents(args).await,
        };
        match result {
            Ok(value) => ToolResponse::success(value.to_string()),
            Err(error) => {
                ToolResponse::error(json!({"success": false, "error": error}).to_string())
            }
        }
    }
}

impl WebTool {
    async fn search(&self, args: &Value) -> Result<Value, String> {
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or("query is required")?;
        let response = self
            .client
            .post("https://html.duckduckgo.com/html/")
            .form(&[("q", query)])
            .send()
            .await
            .map_err(|error| format!("search request failed: {error}"))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|error| format!("search response failed: {error}"))?;
        if !status.is_success() {
            return Err(format!("search provider returned HTTP {status}"));
        }
        let results = parse_duckduckgo(&body);
        Ok(json!({
            "success": true,
            "provider": "duckduckgo",
            "query": query,
            "results": results,
        }))
    }

    async fn contents(&self, args: &Value) -> Result<Value, String> {
        let urls: Vec<String> = args
            .get("urls")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|url| !url.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if urls.is_empty() {
            return Err("urls must contain at least one URL".to_owned());
        }
        if urls.len() > MAX_URLS {
            return Err(format!("at most {MAX_URLS} URLs per call"));
        }
        let mut pages = Vec::new();
        for url in urls {
            if !(url.starts_with("http://") || url.starts_with("https://")) {
                pages.push(json!({"url": url, "error": "only http(s) URLs are supported"}));
                continue;
            }
            match self.fetch(&url).await {
                Ok((title, content)) => pages.push(json!({
                    "url": url,
                    "title": title,
                    "content": content,
                })),
                Err(error) => pages.push(json!({"url": url, "error": error})),
            }
        }
        Ok(json!({"success": true, "pages": pages}))
    }

    async fn fetch(&self, url: &str) -> Result<(Option<String>, String), String> {
        let response = self
            .client
            .get(url)
            .send()
            .await
            .map_err(|error| format!("request failed: {error}"))?;
        let status = response.status();
        if !status.is_success() {
            return Err(format!("HTTP {status}"));
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|error| format!("body failed: {error}"))?;
        if bytes.len() > MAX_BODY_BYTES {
            return Err(format!("body exceeds {MAX_BODY_BYTES} bytes"));
        }
        let html = String::from_utf8_lossy(&bytes);
        let title = extract_title(&html);
        let mut content = html_to_text(&html);
        content.truncate(MAX_CONTENT_CHARS);
        Ok((title, content))
    }
}

fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let open = lower[start..].find('>')? + start + 1;
    let end = lower[open..].find("</title>")? + open;
    let title = html[open..end].trim();
    (!title.is_empty()).then(|| html_unescape(title))
}

fn parse_duckduckgo(html: &str) -> Vec<Value> {
    let mut results = Vec::new();
    let mut rest = html;
    while let Some(index) = rest.find("class=\"result__a\"") {
        let before = &rest[..index];
        let Some(href_start) = before.rfind("href=\"") else {
            rest = &rest[index + 1..];
            continue;
        };
        let href = &before[href_start + 6..];
        let Some(href_end) = href.find('"') else {
            rest = &rest[index + 1..];
            continue;
        };
        let raw_url = &href[..href_end];
        let after = &rest[index..];
        let Some(title_start) = after.find('>') else {
            break;
        };
        let Some(title_end) = after[title_start + 1..].find("</a>") else {
            break;
        };
        let title = html_to_text(&after[title_start + 1..title_start + 1 + title_end]);
        let url = decode_duckduckgo_url(raw_url);
        if !title.is_empty() && !url.is_empty() {
            results.push(json!({"title": title, "url": url}));
        }
        rest = &after[title_start + 1 + title_end..];
        if results.len() >= 10 {
            break;
        }
    }
    results
}

fn decode_duckduckgo_url(raw: &str) -> String {
    let raw = raw.replace("&amp;", "&");
    let Some(query) = raw.split("uddg=").nth(1) else {
        return raw;
    };
    let encoded = query.split('&').next().unwrap_or(query);
    percent_decode(encoded)
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = &input[index + 1..index + 3];
            if let Ok(value) = u8::from_str_radix(hex, 16) {
                output.push(value);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

/// Strip scripts, styles and tags into readable text.
#[must_use]
pub fn html_to_text(html: &str) -> String {
    let mut output = String::with_capacity(html.len().min(MAX_CONTENT_CHARS));
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        output.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = &rest[start + 1..start + end];
        let name = tag
            .trim_start_matches('/')
            .split_whitespace()
            .next()
            .unwrap_or("")
            .split('/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        rest = &rest[start + end + 1..];
        match name.as_str() {
            "script" | "style" | "noscript" | "svg" => {
                let close = format!("</{name}");
                let lower = rest.to_ascii_lowercase();
                if let Some(close_start) = lower.find(&close) {
                    if let Some(close_end) = rest[close_start..].find('>') {
                        rest = &rest[close_start + close_end + 1..];
                    }
                }
            }
            "p" | "br" | "div" | "li" | "h1" | "h2" | "h3" | "h4" | "tr" => {
                output.push('\n');
            }
            _ => {}
        }
    }
    output.push_str(rest);
    let decoded = html_unescape(&output);
    decoded
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn html_unescape(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}
