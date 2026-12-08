//! Stateful tools ported from Python: todos, notes, coverage, threat model and
//! skill loading.
//!
//! Each agent owns one [`AgentToolsState`] behind a mutex; the tools share it,
//! so they see each other's writes without a global registry.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{json, Value};

use strix_memory::{MemoryEvent, MemorySink, NoteRecord, ThreatModelRecord};

use crate::core::{Tool, ToolContext, ToolResponse};
use crate::fixture::{fixture_specs, STATEFUL_TOOL_NAMES};
use crate::spec::ToolSpec;

const PRIORITIES: [&str; 4] = ["low", "normal", "high", "critical"];
const STATUSES: [&str; 3] = ["pending", "in_progress", "done"];
const COVERAGE_OUTCOMES: [&str; 5] = [
    "reported",
    "no_issue_found",
    "ruled_out",
    "not_applicable",
    "needs_follow_up",
];
const EVIDENCE_REQUIRED_OUTCOMES: [&str; 3] = ["ruled_out", "not_applicable", "needs_follow_up"];
const MAX_SKILLS: usize = 5;
const MAX_SKILL_CHARS: usize = 50_000;

#[derive(Debug, Clone)]
struct Todo {
    id: String,
    title: String,
    description: String,
    priority: String,
    status: String,
    created_at: u64,
}

#[derive(Debug, Clone)]
struct Note {
    id: String,
    title: String,
    content: String,
    category: String,
    tags: Vec<String>,
    created_at: u64,
}

#[derive(Debug, Clone)]
struct CoverageEntry {
    id: String,
    surface: String,
    risk_area: String,
    outcome: String,
    evidence: String,
}

#[derive(Default)]
pub struct AgentToolsState {
    todos: BTreeMap<String, Todo>,
    notes: BTreeMap<String, Note>,
    coverage: Vec<CoverageEntry>,
    threat_models: BTreeMap<String, String>,
    counter: u64,
    /// Where the notes, todos and threat models are mirrored.
    ///
    /// The sink is held here rather than in the tool, because every state
    /// tool shares one state and the memory must see them all.
    memory: Option<(Arc<dyn MemorySink>, String)>,
}

impl AgentToolsState {
    /// Mirror the state into the memory store.
    pub fn set_memory(&mut self, sink: Arc<dyn MemorySink>, run_id: impl Into<String>) {
        self.memory = Some((sink, run_id.into()));
    }

    /// Record one event, when memory is enabled.
    fn record(&self, event: MemoryEvent) {
        if let Some((sink, _run_id)) = &self.memory {
            sink.record(event);
        }
    }

    /// The run the state belongs to.
    fn run_id(&self) -> String {
        self.memory
            .as_ref()
            .map(|(_, run_id)| run_id.clone())
            .unwrap_or_default()
    }

    /// The current time, in the store's format.
    fn now() -> String {
        chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    }
}

impl AgentToolsState {
    fn snapshot(&self) -> Value {
        json!({
            "todos": self.todos.values().map(|todo| json!({
                "id": todo.id,
                "title": todo.title,
                "description": todo.description,
                "priority": todo.priority,
                "status": todo.status,
            })).collect::<Vec<_>>(),
            "notes": self.notes.values().map(|note| json!({
                "id": note.id,
                "title": note.title,
                "content": note.content,
                "category": note.category,
                "tags": note.tags,
            })).collect::<Vec<_>>(),
            "coverage": self.coverage.iter().map(|entry| json!({
                "id": entry.id,
                "surface": entry.surface,
                "risk_area": entry.risk_area,
                "outcome": entry.outcome,
                "evidence": entry.evidence,
            })).collect::<Vec<_>>(),
            "threat_models": self.threat_models,
        })
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.counter += 1;
        format!("{prefix}-{:06x}", self.counter)
    }

    fn next_note_id(&mut self) -> String {
        self.counter += 1;
        format!("{:06x}", self.counter)
    }
}

/// A tool whose behavior is implemented here and whose schema comes from the
/// Python golden fixture.
pub(crate) struct StatefulTool {
    spec: ToolSpec,
    state: Arc<Mutex<AgentToolsState>>,
    skills: Arc<SkillIndex>,
}

impl StatefulTool {
    pub(crate) fn new(
        spec: ToolSpec,
        state: Arc<Mutex<AgentToolsState>>,
        skills: Arc<SkillIndex>,
    ) -> Self {
        Self {
            spec,
            state,
            skills,
        }
    }
}

/// The shared state of the stateful tools.
pub type SharedToolsState = Arc<Mutex<AgentToolsState>>;

/// Build the stateful tool instances for one agent.
pub(crate) fn stateful_tools() -> Vec<Arc<dyn Tool>> {
    let (tools, _) = stateful_tools_with_state();
    tools
}

/// Build the stateful tools and hand back their shared state.
///
/// The state is what the memory is attached to, so the caller can mirror the
/// notes, todos and threat models the agents write.
pub fn stateful_tools_with_state() -> (Vec<Arc<dyn Tool>>, SharedToolsState) {
    let state: SharedToolsState = Arc::new(Mutex::new(AgentToolsState::default()));
    let skills = Arc::new(SkillIndex::discover());
    let specs = fixture_specs();
    let mut tools: Vec<Arc<dyn Tool>> = Vec::new();
    for name in STATEFUL_TOOL_NAMES {
        if let Some(spec) = specs.get(*name) {
            tools.push(Arc::new(StatefulTool::new(
                spec.clone(),
                Arc::clone(&state),
                Arc::clone(&skills),
            )));
        }
    }
    (tools, state)
}

#[async_trait]
impl Tool for StatefulTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn state_snapshot(&self) -> Option<Value> {
        if self.spec.name != "create_todo" {
            return None;
        }
        self.state.lock().ok().map(|state| state.snapshot())
    }

    fn state_handle(&self) -> Option<SharedToolsState> {
        Some(Arc::clone(&self.state))
    }

    async fn invoke(&self, args: &Value, context: &ToolContext) -> ToolResponse {
        let response = {
            let Ok(mut state) = self.state.lock() else {
                return ToolResponse::error("state tools are poisoned");
            };
            let result = match self.spec.name.as_str() {
                "load_skill" => self.load_skill(args),
                "create_todo" => create_todo(&mut state, args),
                "list_todos" => Ok(list_todos(&state, args)),
                "update_todo" => update_todo(&mut state, args),
                "mark_todo_done" => mark_todos(&mut state, args, "done"),
                "mark_todo_pending" => mark_todos(&mut state, args, "pending"),
                "delete_todo" => delete_todos(&mut state, args),
                "create_note" => create_note(&mut state, args),
                "list_notes" => Ok(list_notes(&state, args)),
                "get_note" => get_note(&state, args),
                "update_note" => update_note(&mut state, args),
                "delete_note" => delete_note(&mut state, args),
                "record_coverage" => record_coverage(&mut state, args),
                "update_coverage" => update_coverage(&mut state, args),
                "list_coverage" => Ok(list_coverage(&state, args)),
                "get_threat_model" => get_threat_model(&state, args),
                "save_threat_model" => save_threat_model(&mut state, args),
                "amend_threat_model" => amend_threat_model(&mut state, args),
                other => Err(format!("unknown stateful tool {other}")),
            };
            match result {
                Ok(value) => ToolResponse::success(value.to_string()),
                Err(error) => {
                    ToolResponse::error(json!({"success": false, "error": error}).to_string())
                }
            }
        };
        // The state lock is released before the mirror, which takes it again.
        self.mirror(args, &response, context);
        response
    }
}

impl StatefulTool {
    /// Mirror one state tool call into the memory store.
    ///
    /// The caller is known here, so the note, todo or threat model carries
    /// the agent that wrote it.
    fn mirror(&self, args: &Value, response: &ToolResponse, context: &ToolContext) {
        let Ok(state) = self.state.lock() else {
            return;
        };
        if !response.success {
            return;
        }
        let agent_id = context
            .agent_id
            .clone()
            .unwrap_or_else(|| "unknown".to_owned());
        let run_id = state.run_id();
        let now = AgentToolsState::now();
        let text = |key: &str| {
            args.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        match self.spec.name.as_str() {
            "create_note" => {
                let id = serde_json::from_str::<Value>(&response.content)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("note_id")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                    })
                    .unwrap_or_default();
                state.record(MemoryEvent::Note(NoteRecord {
                    run_id,
                    note_id: id,
                    agent_id,
                    title: text("title").unwrap_or_default(),
                    content: text("content").unwrap_or_default(),
                    category: text("category").unwrap_or_else(|| "general".to_owned()),
                    tags: args
                        .get("tags")
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect()
                        })
                        .unwrap_or_default(),
                    created_at: now,
                }));
            }
            "save_threat_model" | "amend_threat_model" => {
                let Some(target) = text("target") else {
                    return;
                };
                state.record(MemoryEvent::ThreatModel(ThreatModelRecord {
                    run_id,
                    target,
                    content: text("content").unwrap_or_default(),
                    amendments: None,
                    updated_at: now,
                }));
            }
            _ => {}
        }
    }
}

impl StatefulTool {
    fn load_skill(&self, args: &Value) -> Result<Value, String> {
        let raw = args
            .get("skills")
            .ok_or_else(|| "skills is required".to_owned())?;
        let names = string_list(raw);
        if names.is_empty() {
            return Err("skills must contain at least one name".to_owned());
        }
        if names.len() > MAX_SKILLS {
            return Err(format!("at most {MAX_SKILLS} skills may be loaded"));
        }
        let mut loaded = Vec::new();
        let mut budget = MAX_SKILL_CHARS;
        for name in names {
            let Some(content) = self.skills.load(&name) else {
                return Err(format!(
                    "skill `{name}` was not found under {}",
                    self.skills
                        .root
                        .as_ref()
                        .map_or_else(|| "<unset>".to_owned(), |root| root.display().to_string())
                ));
            };
            let section = format!("## {name}\n\n{content}");
            if section.len() > budget {
                loaded.push(section.chars().take(budget).collect::<String>());
                break;
            }
            budget -= section.len();
            loaded.push(section);
        }
        Ok(json!({"success": true, "skills": loaded.join("\n\n")}))
    }
}

/// Locate the `strix/skills` tree.
#[derive(Debug, Default)]
pub(crate) struct SkillIndex {
    root: Option<PathBuf>,
}

impl SkillIndex {
    fn discover() -> Self {
        if let Ok(raw) = std::env::var("STRIX_SKILLS_DIR") {
            let path = PathBuf::from(raw);
            if path.is_dir() {
                return Self { root: Some(path) };
            }
        }
        let candidates = [
            "strix/skills",
            "../strix/skills",
            "../../strix/skills",
            "../../../strix/skills",
        ];
        for candidate in candidates {
            let path = PathBuf::from(candidate);
            if path.is_dir() {
                return Self { root: Some(path) };
            }
        }
        Self { root: None }
    }

    fn load(&self, name: &str) -> Option<String> {
        let wanted = name.trim().to_ascii_lowercase();
        if let Some(root) = self.root.as_ref() {
            let mut stack = vec![root.clone()];
            while let Some(path) = stack.pop() {
                let entries = std::fs::read_dir(&path).ok()?;
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.is_dir() {
                        stack.push(path);
                        continue;
                    }
                    if path.extension().and_then(|value| value.to_str()) == Some("md")
                        && path
                            .file_stem()
                            .and_then(|value| value.to_str())
                            .is_some_and(|stem| stem.eq_ignore_ascii_case(&wanted))
                    {
                        if let Ok(content) = std::fs::read_to_string(&path) {
                            return Some(content);
                        }
                    }
                }
            }
        }
        strix_skills::load(&wanted).map(|skill| skill.content)
    }
}

// --- argument helpers -------------------------------------------------------

fn string_arg(args: &Value, key: &str) -> Option<String> {
    args.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn required_string(args: &Value, key: &str) -> Result<String, String> {
    string_arg(args, key)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{key} is required"))
}

fn bool_arg(args: &Value, key: &str) -> Option<bool> {
    args.get(key).and_then(Value::as_bool)
}

fn string_list(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(Value::as_str)
            .map(|item| item.trim().to_owned())
            .filter(|item| !item.is_empty())
            .collect(),
        Value::String(text) => {
            if let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) {
                return string_list(&Value::Array(items));
            }
            text.split(',')
                .map(|item| item.trim().to_owned())
                .filter(|item| !item.is_empty())
                .collect()
        }
        _ => Vec::new(),
    }
}

fn array_arg(value: &Value) -> Result<Vec<Value>, String> {
    match value {
        Value::Array(items) => Ok(items.clone()),
        Value::Object(_) => Ok(vec![value.clone()]),
        Value::String(text) => {
            let parsed: Value =
                serde_json::from_str(text).map_err(|error| format!("expected JSON: {error}"))?;
            match parsed {
                Value::Array(items) => Ok(items),
                Value::Object(_) => Ok(vec![parsed]),
                _ => Err("expected a JSON array".to_owned()),
            }
        }
        _ => Err("expected a JSON array".to_owned()),
    }
}

fn normalize_priority(value: Option<&str>) -> Result<String, String> {
    let candidate = value.unwrap_or("normal").trim().to_ascii_lowercase();
    if PRIORITIES.contains(&candidate.as_str()) {
        Ok(candidate)
    } else {
        Err(format!("invalid priority; use one of {PRIORITIES:?}"))
    }
}

fn normalize_status(value: Option<&str>, default: &str) -> Result<String, String> {
    let candidate = value.unwrap_or(default).trim().to_ascii_lowercase();
    if STATUSES.contains(&candidate.as_str()) {
        Ok(candidate)
    } else {
        Err(format!("invalid status; use one of {STATUSES:?}"))
    }
}

// --- todos ------------------------------------------------------------------

fn create_todo(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let entries = array_arg(args.get("todos").ok_or("todos is required")?)?;
    let mut created = Vec::new();
    for entry in entries {
        let title = entry
            .get("title")
            .and_then(Value::as_str)
            .filter(|title| !title.trim().is_empty())
            .ok_or("every todo needs a non-empty title")?;
        let priority = normalize_priority(entry.get("priority").and_then(Value::as_str))
            .unwrap_or_else(|_| "normal".to_owned());
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let id = state.next_id("todo");
        let created_at = state.counter;
        state.todos.insert(
            id.clone(),
            Todo {
                id: id.clone(),
                title: title.trim().to_owned(),
                description,
                priority,
                status: "pending".to_owned(),
                created_at,
            },
        );
        created.push(id);
    }
    Ok(json!({"success": true, "created": created}))
}

fn todo_json(todo: &Todo) -> Value {
    json!({
        "todo_id": todo.id,
        "title": todo.title,
        "description": todo.description,
        "priority": todo.priority,
        "status": todo.status,
    })
}

fn list_todos(state: &AgentToolsState, args: &Value) -> Value {
    let status_filter = string_arg(args, "status").filter(|value| !value.trim().is_empty());
    let priority_filter = string_arg(args, "priority").filter(|value| !value.trim().is_empty());
    let mut todos: Vec<&Todo> = state.todos.values().collect();
    let rank_status = |status: &str| match status {
        "done" => 0,
        "in_progress" => 1,
        _ => 2,
    };
    let rank_priority = |priority: &str| match priority {
        "critical" => 0,
        "high" => 1,
        "normal" => 2,
        _ => 3,
    };
    todos.sort_by_key(|todo| {
        (
            rank_status(&todo.status),
            rank_priority(&todo.priority),
            todo.created_at,
        )
    });
    let filtered: Vec<Value> = todos
        .into_iter()
        .filter(|todo| {
            status_filter
                .as_deref()
                .is_none_or(|value| todo.status == value)
        })
        .filter(|todo| {
            priority_filter
                .as_deref()
                .is_none_or(|value| todo.priority == value)
        })
        .map(todo_json)
        .collect();
    json!({"success": true, "todos": filtered})
}

fn update_todo(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let updates = array_arg(args.get("updates").ok_or("updates is required")?)?;
    let mut touched = Vec::new();
    for update in updates {
        let id = update
            .get("todo_id")
            .or_else(|| update.get("id"))
            .and_then(Value::as_str)
            .ok_or("every update needs todo_id")?
            .to_owned();
        let Some(todo) = state.todos.get_mut(&id) else {
            return Err(format!("todo {id} was not found"));
        };
        if let Some(title) = update.get("title").and_then(Value::as_str) {
            if !title.trim().is_empty() {
                title.trim().clone_into(&mut todo.title);
            }
        }
        if let Some(description) = update.get("description").and_then(Value::as_str) {
            description.clone_into(&mut todo.description);
        }
        if let Some(priority) = update.get("priority").and_then(Value::as_str) {
            todo.priority = normalize_priority(Some(priority))?;
        }
        if let Some(status) = update.get("status").and_then(Value::as_str) {
            todo.status = normalize_status(Some(status), "pending")?;
        }
        touched.push(id);
    }
    Ok(json!({"success": true, "updated": touched}))
}

fn mark_todos(state: &mut AgentToolsState, args: &Value, status: &str) -> Result<Value, String> {
    let ids = args.get("todo_ids").map(string_list).unwrap_or_default();
    if ids.is_empty() {
        return Err("todo_ids is required".to_owned());
    }
    let mut updated = Vec::new();
    for id in ids {
        let Some(todo) = state.todos.get_mut(&id) else {
            return Err(format!("todo {id} was not found"));
        };
        status.clone_into(&mut todo.status);
        updated.push(id);
    }
    Ok(json!({"success": true, "updated": updated, "status": status}))
}

fn delete_todos(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let ids = args.get("todo_ids").map(string_list).unwrap_or_default();
    if ids.is_empty() {
        return Err("todo_ids is required".to_owned());
    }
    let mut deleted = Vec::new();
    for id in ids {
        if state.todos.remove(&id).is_some() {
            deleted.push(id);
        }
    }
    Ok(json!({"success": true, "deleted": deleted}))
}

// --- notes ------------------------------------------------------------------

fn create_note(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let title = required_string(args, "title")?;
    let content = required_string(args, "content")?;
    let category = string_arg(args, "category")
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| "general".to_owned());
    let tags = args.get("tags").map(string_list).unwrap_or_default();
    let id = state.next_note_id();
    let created_at = state.counter;
    state.notes.insert(
        id.clone(),
        Note {
            id: id.clone(),
            title: title.trim().to_owned(),
            content: content.clone(),
            category: category.clone(),
            tags: tags.clone(),
            created_at,
        },
    );
    Ok(json!({"success": true, "note_id": id}))
}

fn note_json(note: &Note, include_content: bool) -> Value {
    let content = if include_content {
        note.content.clone()
    } else {
        note.content.chars().take(200).collect()
    };
    json!({
        "note_id": note.id,
        "title": note.title,
        "category": note.category,
        "tags": note.tags,
        "content": content,
    })
}

fn list_notes(state: &AgentToolsState, args: &Value) -> Value {
    let category = string_arg(args, "category").filter(|value| !value.trim().is_empty());
    let search = string_arg(args, "search")
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.to_lowercase());
    let tags = args.get("tags").map(string_list).unwrap_or_default();
    let include_content = bool_arg(args, "include_content").unwrap_or(false);
    let mut notes: Vec<&Note> = state.notes.values().collect();
    notes.sort_by_key(|note| std::cmp::Reverse(note.created_at));
    let filtered: Vec<Value> = notes
        .into_iter()
        .filter(|note| {
            category
                .as_deref()
                .is_none_or(|value| note.category == value)
        })
        .filter(|note| {
            search.as_deref().is_none_or(|needle| {
                note.title.to_lowercase().contains(needle)
                    || note.content.to_lowercase().contains(needle)
            })
        })
        .filter(|note| tags.is_empty() || note.tags.iter().any(|tag| tags.contains(tag)))
        .map(|note| note_json(note, include_content))
        .collect();
    json!({"success": true, "notes": filtered})
}

fn get_note(state: &AgentToolsState, args: &Value) -> Result<Value, String> {
    let id = required_string(args, "note_id")?;
    let note = state
        .notes
        .get(&id)
        .ok_or_else(|| format!("note {id} was not found"))?;
    Ok(json!({"success": true, "note": note_json(note, true)}))
}

fn update_note(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let id = required_string(args, "note_id")?;
    let Some(note) = state.notes.get_mut(&id) else {
        return Err(format!("note {id} was not found"));
    };
    if let Some(title) = args.get("title").and_then(Value::as_str) {
        if !title.trim().is_empty() {
            title.trim().clone_into(&mut note.title);
        }
    }
    if let Some(content) = args.get("content").and_then(Value::as_str) {
        content.clone_into(&mut note.content);
    }
    if let Some(tags) = args.get("tags").filter(|value| !value.is_null()) {
        note.tags = string_list(tags);
    }
    Ok(json!({"success": true, "note_id": id}))
}

fn delete_note(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let id = required_string(args, "note_id")?;
    if state.notes.remove(&id).is_none() {
        return Err(format!("note {id} was not found"));
    }
    Ok(json!({"success": true, "deleted": id}))
}

// --- coverage ---------------------------------------------------------------

fn validate_coverage(outcome: &str, evidence: &str) -> Result<(), String> {
    if !COVERAGE_OUTCOMES.contains(&outcome) {
        return Err(format!("invalid outcome; use one of {COVERAGE_OUTCOMES:?}"));
    }
    if EVIDENCE_REQUIRED_OUTCOMES.contains(&outcome) && evidence.trim().is_empty() {
        return Err(format!("evidence is required for outcome `{outcome}`"));
    }
    Ok(())
}

fn coverage_json(entry: &CoverageEntry) -> Value {
    json!({
        "entry_id": entry.id,
        "surface": entry.surface,
        "risk_area": entry.risk_area,
        "outcome": entry.outcome,
        "evidence": entry.evidence,
    })
}

fn record_coverage(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let surface = required_string(args, "surface")?;
    let risk_area = required_string(args, "risk_area")?;
    let outcome = required_string(args, "outcome")?.to_ascii_lowercase();
    let evidence = string_arg(args, "evidence").unwrap_or_default();
    validate_coverage(&outcome, &evidence)?;
    let id = state.next_id("cov");
    state.coverage.push(CoverageEntry {
        id: id.clone(),
        surface,
        risk_area,
        outcome,
        evidence,
    });
    Ok(json!({"success": true, "entry_id": id}))
}

fn update_coverage(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let id = required_string(args, "entry_id")?;
    let outcome = required_string(args, "outcome")?.to_ascii_lowercase();
    let evidence = string_arg(args, "evidence").unwrap_or_default();
    validate_coverage(&outcome, &evidence)?;
    let Some(entry) = state.coverage.iter_mut().find(|entry| entry.id == id) else {
        return Err(format!("coverage entry {id} was not found"));
    };
    entry.outcome = outcome;
    entry.evidence = evidence;
    Ok(json!({"success": true, "entry_id": id}))
}

fn list_coverage(state: &AgentToolsState, args: &Value) -> Value {
    let outcome = string_arg(args, "outcome").filter(|value| !value.trim().is_empty());
    let surface = string_arg(args, "surface")
        .filter(|value| !value.trim().is_empty())
        .map(|value| value.to_lowercase());
    let entries: Vec<Value> = state
        .coverage
        .iter()
        .filter(|entry| {
            outcome
                .as_deref()
                .is_none_or(|value| entry.outcome == value)
        })
        .filter(|entry| {
            surface
                .as_deref()
                .is_none_or(|needle| entry.surface.to_lowercase().contains(needle))
        })
        .map(coverage_json)
        .collect();
    json!({"success": true, "entries": entries, "count": entries.len()})
}

// --- threat model -----------------------------------------------------------

fn get_threat_model(state: &AgentToolsState, args: &Value) -> Result<Value, String> {
    let target = required_string(args, "target")?;
    match state.threat_models.get(&target) {
        Some(content) => Ok(json!({"success": true, "target": target, "content": content})),
        None => Err(format!("no threat model saved for `{target}`")),
    }
}

fn save_threat_model(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let target = required_string(args, "target")?;
    let content = required_string(args, "content")?;
    state.threat_models.insert(target.clone(), content);
    Ok(json!({"success": true, "target": target, "message": "Threat model saved"}))
}

fn amend_threat_model(state: &mut AgentToolsState, args: &Value) -> Result<Value, String> {
    let target = required_string(args, "target")?;
    let addendum = required_string(args, "addendum")?;
    let Some(content) = state.threat_models.get_mut(&target) else {
        return Err(format!("no threat model saved for `{target}`"));
    };
    content.push_str("\n\n---\n\n## Amendment\n\n");
    content.push_str(&addendum);
    Ok(json!({"success": true, "target": target, "message": "Threat model amended"}))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

    use super::*;

    fn state() -> Arc<Mutex<AgentToolsState>> {
        Arc::new(Mutex::new(AgentToolsState::default()))
    }

    #[allow(clippy::needless_pass_by_value)]
    fn call_with(name: &str, args: Value, state: &Arc<Mutex<AgentToolsState>>) -> Value {
        let spec = fixture_specs().remove(name).expect("a schema");
        let tool = StatefulTool::new(spec, Arc::clone(state), Arc::new(SkillIndex::default()));
        let response = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(tool.invoke(&args, &ToolContext::default()));
        serde_json::from_str(&response.content).expect("json")
    }

    #[test]
    fn todos_can_be_created_listed_and_updated() {
        let state = state();
        let created = call_with(
            "create_todo",
            json!({"todos": "[{\"title\":\"probe\",\"priority\":\"high\"}]"}),
            &state,
        );
        assert_eq!(created["success"], true);
        let id = created["created"][0].as_str().expect("id").to_owned();
        let updated = call_with(
            "update_todo",
            json!({"updates": format!("[{{\"todo_id\":\"{id}\",\"status\":\"done\"}}]")}),
            &state,
        );
        assert_eq!(updated["success"], true);
        let listed = call_with(
            "list_todos",
            json!({"status": "done", "priority": "high"}),
            &state,
        );
        assert_eq!(listed["todos"].as_array().expect("todos").len(), 1);
    }

    #[test]
    fn notes_round_trip_and_filter() {
        let state = state();
        let created = call_with(
            "create_note",
            json!({"title":"n","content":"body","category":"general","tags":["x"]}),
            &state,
        );
        let id = created["note_id"].as_str().expect("id").to_owned();
        let got = call_with("get_note", json!({"note_id": id}), &state);
        assert_eq!(got["note"]["content"], "body");
        let listed = call_with(
            "list_notes",
            json!({"category": "general", "tags": ["x"], "search": "body", "include_content": true}),
            &state,
        );
        assert_eq!(listed["notes"].as_array().expect("notes").len(), 1);
    }

    #[test]
    fn coverage_requires_evidence_for_a_negative_outcome() {
        let state = state();
        let rejected = call_with(
            "record_coverage",
            json!({"surface":"/admin","risk_area":"IDOR","outcome":"ruled_out","evidence":""}),
            &state,
        );
        assert_eq!(rejected["success"], false);
        let accepted = call_with(
            "record_coverage",
            json!({"surface":"/admin","risk_area":"IDOR","outcome":"no_issue_found","evidence":"checked"}),
            &state,
        );
        assert_eq!(accepted["success"], true);
    }

    #[test]
    fn a_threat_model_can_be_saved_and_amended() {
        let state = state();
        let _ = call_with(
            "save_threat_model",
            json!({"target":"example.com","content":"base"}),
            &state,
        );
        let amended = call_with(
            "amend_threat_model",
            json!({"target":"example.com","addendum":"updated"}),
            &state,
        );
        assert_eq!(amended["success"], true);
        let got = call_with("get_threat_model", json!({"target":"example.com"}), &state);
        assert!(got["content"]
            .as_str()
            .expect("content")
            .contains("updated"));
    }

    #[test]
    fn an_embedded_skill_loads_without_disk_files() {
        let spec = fixture_specs().remove("load_skill").expect("schema");
        let tool = StatefulTool::new(spec, state(), Arc::new(SkillIndex::default()));
        let response = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(tool.invoke(&json!({"skills": ["xss"]}), &ToolContext::default()));
        let loaded: Value = serde_json::from_str(&response.content).expect("json");
        assert_eq!(loaded["success"], true);
        assert!(loaded["skills"].as_str().expect("skills").contains("XSS"));
    }

    #[test]
    fn a_skill_is_loaded_from_the_skills_tree() {
        let root = std::env::temp_dir().join(format!("strix-skills-{}", std::process::id()));
        let directory = root.join("vulnerabilities");
        std::fs::create_dir_all(&directory).expect("dir");
        std::fs::write(directory.join("xss.md"), "# XSS\n\npayload").expect("file");
        let spec = fixture_specs().remove("load_skill").expect("schema");
        let tool = StatefulTool::new(
            spec,
            state(),
            Arc::new(SkillIndex {
                root: Some(root.clone()),
            }),
        );
        let response = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("runtime")
            .block_on(tool.invoke(&json!({"skills": ["xss"]}), &ToolContext::default()));
        let loaded: Value = serde_json::from_str(&response.content).expect("json");
        assert_eq!(loaded["success"], true);
        assert!(loaded["skills"]
            .as_str()
            .expect("skills")
            .contains("payload"));
        let _ = std::fs::remove_dir_all(root);
    }
}
