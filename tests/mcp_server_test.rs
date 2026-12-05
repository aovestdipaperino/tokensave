//! Integration tests for the MCP server (`McpServer`) exercising the full
//! JSON-RPC 2.0 protocol via `ChannelTransport`.
//!
//! Run with: `cargo test --features test-transport --test integration mcp_server_test::`

#![cfg(feature = "test-transport")]

use serde_json::{json, Value};
use std::fs;
use std::path::Path;
use std::process::Command as ProcessCommand;
use std::sync::Arc;
use std::time::SystemTime;
use tempfile::TempDir;
use tokensave::branch_meta;
use tokensave::db::{migrations::latest_version, Database};
use tokensave::mcp::transport::ChannelTransport;
use tokensave::mcp::McpServer;
use tokensave::tokensave::TokenSave;

use crate::common::{json_escaped, qualified_test_name, reported_root};

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

/// Creates a temporary Rust project, indexes it, and returns a ready server.
async fn setup_server() -> (TempDir, Arc<McpServer>) {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("main.rs"),
        "fn main() { let x = helper(); }\nfn helper() -> i32 { 42 }\n",
    )
    .unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let server = McpServer::new(cg, None).await;
    (dir, server)
}

/// Reopens `cg`'s project with `report_savings = true` written to its config.
///
/// Reporting is off by default (#561), so every test that inspects the
/// `tokensave_metrics:` line turns it on explicitly rather than relying on
/// the default.
async fn with_report_savings(cg: TokenSave) -> TokenSave {
    let project = cg.project_root().to_path_buf();
    drop(cg);
    let mut config = tokensave::config::load_config(&project).unwrap();
    config.report_savings = true;
    tokensave::config::save_config(&project, &config).unwrap();
    TokenSave::open(&project).await.unwrap()
}

async fn setup_named_project(function_name: &str) -> (TempDir, TokenSave) {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("main.rs"),
        format!("fn {function_name}() -> i32 {{ 42 }}\n"),
    )
    .unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    (dir, cg)
}

async fn setup_fallback_project(function_name: &str) -> (TempDir, TokenSave) {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("main.rs"),
        format!("fn {function_name}() -> i32 {{ 42 }}\n"),
    )
    .unwrap();
    for args in [
        vec!["init", "-q", "-b", "main"],
        vec!["add", "."],
        vec![
            "-c",
            "user.name=TokenSave Test",
            "-c",
            "user.email=tokensave@example.invalid",
            "commit",
            "-qm",
            "initial",
        ],
    ] {
        let status = ProcessCommand::new("git")
            .args(args)
            .current_dir(project)
            .status()
            .unwrap();
        assert!(status.success());
    }
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let status = ProcessCommand::new("git")
        .args(["checkout", "-qb", "feature"])
        .current_dir(project)
        .status()
        .unwrap();
    assert!(status.success());
    (dir, cg)
}

fn run_git(project: &Path, args: &[&str]) {
    let output = ProcessCommand::new("git")
        .args(args)
        .current_dir(project)
        .env("GIT_AUTHOR_NAME", "TokenSave Test")
        .env("GIT_AUTHOR_EMAIL", "tokensave@example.invalid")
        .env("GIT_COMMITTER_NAME", "TokenSave Test")
        .env("GIT_COMMITTER_EMAIL", "tokensave@example.invalid")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {} failed: {}",
        args.join(" "),
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn setup_selected_branch_project() -> TempDir {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    run_git(project, &["init", "-b", "main"]);
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("lib.rs"),
        "pub fn main_only() {}\n",
    )
    .unwrap();
    run_git(project, &["add", "src/lib.rs"]);
    run_git(project, &["commit", "-m", "main"]);

    let graph = TokenSave::init(project).await.unwrap();
    graph.index_all().await.unwrap();
    graph.checkpoint().await.unwrap();
    drop(graph);

    run_git(project, &["checkout", "-b", "feature"]);
    fs::write(
        project.join("src").join("lib.rs"),
        "pub fn feature_only() {}\n",
    )
    .unwrap();
    run_git(project, &["add", "src/lib.rs"]);
    run_git(project, &["commit", "-m", "feature"]);

    let tokensave_dir = tokensave::config::get_tokensave_dir(&project);
    fs::create_dir_all(tokensave_dir.join("branches")).unwrap();
    fs::copy(
        tokensave_dir.join("tokensave.db"),
        tokensave_dir.join("branches").join("feature.db"),
    )
    .unwrap();
    let mut meta = branch_meta::load_branch_meta(&tokensave_dir).unwrap();
    meta.add_branch("feature", "branches/feature.db", "main");
    branch_meta::save_branch_meta(&tokensave_dir, &meta).unwrap();

    let feature = TokenSave::open_branch(project, "feature").await.unwrap();
    feature.index_all().await.unwrap();
    feature.checkpoint().await.unwrap();
    drop(feature);

    dir
}

async fn setup_colliding_project() -> TempDir {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    run_git(project, &["init", "-b", "main"]);
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("lib.rs"),
        "pub fn shared_caller() { shared_target(); }\npub fn shared_target() {}\n",
    )
    .unwrap();
    run_git(project, &["add", "src/lib.rs"]);
    run_git(project, &["commit", "-m", "main"]);

    let graph = TokenSave::init(project).await.unwrap();
    graph.index_all().await.unwrap();
    graph.checkpoint().await.unwrap();
    drop(graph);

    let tokensave_dir = tokensave::config::get_tokensave_dir(&project);
    fs::create_dir_all(tokensave_dir.join("branches")).unwrap();
    fs::copy(
        tokensave_dir.join("tokensave.db"),
        tokensave_dir.join("branches").join("feature.db"),
    )
    .unwrap();
    let mut meta = branch_meta::load_branch_meta(&tokensave_dir).unwrap();
    meta.add_branch("feature", "branches/feature.db", "main");
    branch_meta::save_branch_meta(&tokensave_dir, &meta).unwrap();

    dir
}

async fn call_server(server: &Arc<McpServer>, id: i64, name: &str, arguments: Value) -> Value {
    let (mut transport, _sender, mut receiver) = ChannelTransport::new();
    let request = jsonrpc_request(
        json!(id),
        "tools/call",
        json!({ "name": name, "arguments": arguments }),
    );
    server.handle_and_write(&request, &mut transport).await;
    let response = receiver.recv().await.expect("expected tool response");
    parse_response(response.trim())
}

fn response_text(response: &Value) -> String {
    response["result"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

async fn read_cache_row_count(db_path: &std::path::Path) -> i64 {
    let db = Database::open_read_only(db_path).await.unwrap();
    let mut rows = db
        .conn()
        .query("SELECT COUNT(*) FROM read_cache", ())
        .await
        .unwrap();
    rows.next().await.unwrap().unwrap().get(0).unwrap()
}

fn first_graph_id(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => value
            .split(|character: char| {
                !(character.is_ascii_alphanumeric() || character == '_' || character == ':')
            })
            .find(|token| {
                let parts = token.split(':').collect::<Vec<_>>();
                parts.len() == 4
                    && parts[0] == "graph"
                    && parts[1].len() == 32
                    && parts[3].len() == 32
            })
            .map(ToString::to_string),
        Value::Array(values) => values.iter().find_map(first_graph_id),
        Value::Object(values) => values.values().find_map(first_graph_id),
        _ => None,
    }
}

fn raw_graph_id(qualified: &str) -> &str {
    qualified
        .split_once(':')
        .and_then(|(_, rest)| rest.split_once(':'))
        .map(|(_, raw)| raw)
        .unwrap()
}

fn collect_structured_ids(value: &Value, ids: &mut Vec<String>) {
    match value {
        Value::Array(values) => {
            for value in values {
                collect_structured_ids(value, ids);
            }
        }
        Value::Object(values) => {
            for (key, value) in values {
                if key == "id"
                    || key.ends_with("_id")
                    || key.ends_with("_ids")
                    || key == "dispatch_from"
                {
                    collect_reference_values(value, ids);
                } else {
                    collect_structured_ids(value, ids);
                }
            }
        }
        _ => {}
    }
}

fn collect_reference_values(value: &Value, ids: &mut Vec<String>) {
    match value {
        Value::String(value) => ids.push(value.clone()),
        Value::Array(values) => {
            for value in values {
                collect_reference_values(value, ids);
            }
        }
        _ => {}
    }
}

fn response_structured_ids(response: &Value) -> Vec<String> {
    response["result"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["text"].as_str())
        .filter_map(|text| serde_json::from_str::<Value>(text).ok())
        .fold(Vec::new(), |mut ids, value| {
            collect_structured_ids(&value, &mut ids);
            ids
        })
}

/// A status response's text with the `sibling_projects` list removed from its
/// JSON payload, so path checks see only what describes the answered graph.
fn status_text_without_siblings(response: &Value) -> String {
    response["result"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["text"].as_str())
        .map(|text| match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(mut payload)) => {
                payload.remove("sibling_projects");
                serde_json::to_string_pretty(&payload).unwrap()
            }
            _ => text.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn response_payload(response: &Value) -> Value {
    response["result"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["text"].as_str())
        .find_map(|text| serde_json::from_str(text).ok())
        .unwrap_or_else(|| panic!("response contains no JSON payload: {response}"))
}

#[derive(Debug, PartialEq)]
struct SemanticGraphSnapshot {
    nodes: Vec<String>,
    edges: Vec<String>,
    files: Vec<String>,
    metadata: Vec<String>,
    user_version: i64,
}

#[derive(Debug, PartialEq)]
struct ProjectSnapshot {
    source: Vec<u8>,
    source_mtime: SystemTime,
    graph: SemanticGraphSnapshot,
    config: Vec<u8>,
    branch_meta: Option<Vec<u8>>,
    last_sync: i64,
}

async fn query_snapshot_rows(database: &Database, sql: &str) -> Vec<String> {
    let mut rows = database.conn().query(sql, ()).await.unwrap();
    let mut snapshot = Vec::new();
    while let Some(row) = rows.next().await.unwrap() {
        snapshot.push(row.get::<String>(0).unwrap());
    }
    snapshot
}

async fn semantic_graph_snapshot(database: &Database) -> SemanticGraphSnapshot {
    let nodes = query_snapshot_rows(
        database,
        "SELECT json_array(
            id, kind, name, qualified_name, file_path, start_line, end_line,
            start_column, end_column, docstring, signature, visibility, is_async,
            branches, loops, returns, max_nesting, unsafe_blocks, unchecked_calls,
            assertions, updated_at, attrs_start_line, parent_id, cognitive_complexity,
            distinct_operators, distinct_operands, total_operators, total_operands,
            search_terms
         ) FROM nodes ORDER BY id",
    )
    .await;
    let edges = query_snapshot_rows(
        database,
        "SELECT json_array(id, source, target, kind, line) FROM edges ORDER BY id",
    )
    .await;
    let files = query_snapshot_rows(
        database,
        "SELECT json_array(path, content_hash, size, modified_at, indexed_at, node_count)
         FROM files ORDER BY path",
    )
    .await;
    let metadata = query_snapshot_rows(
        database,
        "SELECT json_array(key, value) FROM metadata ORDER BY key",
    )
    .await;
    let mut rows = database
        .conn()
        .query("PRAGMA user_version", ())
        .await
        .unwrap();
    let user_version = rows.next().await.unwrap().unwrap().get::<i64>(0).unwrap();
    SemanticGraphSnapshot {
        nodes,
        edges,
        files,
        metadata,
        user_version,
    }
}

async fn project_snapshot(root: &Path, branch: Option<&str>, source: &str) -> ProjectSnapshot {
    // Active-WAL visibility and writer-checkpoint coexistence are exercised by
    // migration_test's focused read-only tests. This MCP assertion compares
    // logical rows through the same read-only open without introducing a
    // second concurrency test.
    let graph = TokenSave::open_read_only(root, branch).await.unwrap();
    let last_sync = graph.last_sync_timestamp().await;
    let semantic_graph = semantic_graph_snapshot(graph.db()).await;

    let source_path = root.join(source);
    ProjectSnapshot {
        source: fs::read(&source_path).unwrap(),
        source_mtime: fs::metadata(source_path).unwrap().modified().unwrap(),
        graph: semantic_graph,
        config: fs::read(tokensave::config::get_tokensave_dir(&root).join("config.json")).unwrap(),
        branch_meta: fs::read(tokensave::config::get_tokensave_dir(&root).join("branch-meta.json"))
            .ok(),
        last_sync,
    }
}

fn monitor_snapshot(home: &Path) -> Option<Vec<u8>> {
    fs::read(home.join(".tokensave").join("monitor.mmap")).ok()
}

/// Sends a sequence of JSON-RPC messages to a server, runs it to completion,
/// and returns all non-empty response lines.
async fn run_server_with_messages(server: Arc<McpServer>, messages: Vec<String>) -> Vec<String> {
    let (mut transport, sender, mut receiver) = ChannelTransport::new();

    for msg in messages {
        sender.send(msg).unwrap();
    }
    drop(sender);

    let handle = tokio::spawn(async move {
        server.run(transport).await.unwrap();
    });

    let mut responses = Vec::new();
    while let Some(line) = receiver.recv().await {
        let trimmed = line.trim().to_string();
        if !trimmed.is_empty() {
            responses.push(trimmed);
        }
    }
    handle.await.unwrap();
    responses
}

/// A Windows-style scope prefix must be normalized to forward slashes so it
/// matches the `/`-separated paths stored in the DB (#242). Before the fix
/// every scoped query on Windows returned zero results.
#[tokio::test]
async fn test_scope_prefix_backslashes_normalized() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src").join("main.rs"), "fn main() {}\n").unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let server = McpServer::new(cg, Some("plugins\\obs\\my-plugin".to_string())).await;
    assert_eq!(server.scope_prefix(), Some("plugins/obs/my-plugin"));
}

/// Helper to build a JSON-RPC request string.
fn jsonrpc_request(id: Value, method: &str, params: Value) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": method,
        "params": params
    }))
    .unwrap()
}

/// Helper to build a JSON-RPC notification string (no id).
fn jsonrpc_notification(method: &str) -> String {
    serde_json::to_string(&json!({
        "jsonrpc": "2.0",
        "method": method
    }))
    .unwrap()
}

/// Parses a JSON-RPC response and returns it.
fn parse_response(s: &str) -> Value {
    serde_json::from_str(s).unwrap()
}

// ---------------------------------------------------------------------------
// 1. test_initialize
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_initialize() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(1), "initialize", json!({}))],
    )
    .await;

    assert!(!responses.is_empty(), "should have at least one response");
    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 1);
    assert!(resp["result"]["protocolVersion"].is_string());
    assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
    assert_eq!(resp["result"]["serverInfo"]["name"], "tokensave");
    assert!(resp["result"]["serverInfo"]["version"].is_string());
}

/// Negotiation (#535 plan, phase 1). `handle_initialize` used to ignore the
/// client's request entirely and always answer `2024-11-05`; a host that pins a
/// newer revision and validates the handshake strictly may treat that as an
/// unagreed downgrade and drop the connection before `tools/list`.
async fn initialize_with(requested: Value) -> Value {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(1), "initialize", requested)],
    )
    .await;
    parse_response(&responses[0])
}

#[tokio::test]
async fn initialize_echoes_a_supported_protocol_version() {
    for requested in ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"] {
        let resp = initialize_with(json!({ "protocolVersion": requested })).await;
        assert_eq!(
            resp["result"]["protocolVersion"], requested,
            "a revision we support must be echoed back, not silently downgraded"
        );
    }
}

#[tokio::test]
async fn initialize_answers_its_newest_for_an_unsupported_protocol_version() {
    let resp = initialize_with(json!({ "protocolVersion": "2099-01-01" })).await;
    assert_eq!(
        resp["result"]["protocolVersion"], "2025-11-25",
        "an unknown revision must be answered with our newest so the client can decide"
    );
}

#[tokio::test]
async fn initialize_falls_back_to_the_oldest_when_no_version_is_requested() {
    // Absent, and present-but-not-a-string: both keep today's lenient clients
    // byte-identical to the pre-negotiation behaviour.
    for params in [json!({}), json!({ "protocolVersion": 20251125 })] {
        let resp = initialize_with(params).await;
        assert_eq!(resp["result"]["protocolVersion"], "2024-11-05");
    }
}

/// The response to a replayed `initialize` must be newline-terminated.
/// `serve` consumes the first stdin line when it peeks at `initialize.roots`
/// (#331) and replays it through `handle_and_write`, which wrote the response
/// without the trailing `\n` that `run()` appends. A line-framed MCP client
/// never saw the handshake complete, so the whole roots fallback hung with a
/// live client even once the URI parsing was fixed.
#[tokio::test]
async fn test_replayed_initialize_response_is_newline_terminated() {
    let (_dir, server) = setup_server().await;
    let (mut transport, sender, mut receiver) = ChannelTransport::new();
    let request = jsonrpc_request(json!(1), "initialize", json!({}));
    server.handle_and_write(&request, &mut transport).await;

    let line = receiver.recv().await.expect("expected a response line");
    assert!(
        line.ends_with('\n'),
        "replayed response must be newline-terminated, got: {line:?}"
    );
    let resp = parse_response(line.trim());
    assert_eq!(resp["id"], 1);
    assert_eq!(resp["result"]["serverInfo"]["name"], "tokensave");

    // The replay is a real handled request and increments `total_requests`.
    // `run()` must distinguish that from the server loop having already run;
    // otherwise debug builds panic here before accepting the client's next
    // message, even though release builds appear to work.
    sender
        .send(jsonrpc_request(json!(2), "ping", json!({})))
        .unwrap();
    drop(sender);
    server.run(transport).await.unwrap();

    let line = receiver.recv().await.expect("expected a ping response");
    let resp = parse_response(line.trim());
    assert_eq!(resp["id"], 2);
    assert!(resp["result"].is_object());
}

// ---------------------------------------------------------------------------
// 2. test_initialized_notification
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_initialized_notification() {
    let (_dir, server) = setup_server().await;
    // Send "initialized" notification (no id), then a ping to verify server is alive.
    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_notification("initialized"),
            jsonrpc_request(json!(2), "ping", json!({})),
        ],
    )
    .await;

    // The notification should produce no response; we should only get the ping response.
    // Filter to find the ping response.
    let ping_responses: Vec<&String> = responses
        .iter()
        .filter(|r| {
            let v = parse_response(r);
            v["id"] == 2
        })
        .collect();
    assert_eq!(
        ping_responses.len(),
        1,
        "should get exactly one ping response"
    );
    let resp = parse_response(ping_responses[0]);
    assert!(resp["error"].is_null(), "ping should succeed");
}

// ---------------------------------------------------------------------------
// 3. test_notifications_initialized
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_notifications_initialized() {
    let (_dir, server) = setup_server().await;
    // Send "notifications/initialized" notification, then ping.
    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_notification("notifications/initialized"),
            jsonrpc_request(json!(3), "ping", json!({})),
        ],
    )
    .await;

    let ping_responses: Vec<&String> = responses
        .iter()
        .filter(|r| {
            let v = parse_response(r);
            v["id"] == 3
        })
        .collect();
    assert_eq!(
        ping_responses.len(),
        1,
        "should get exactly one ping response"
    );
}

#[tokio::test]
async fn test_notifications_roots_list_changed() {
    let (_dir, server) = setup_server().await;
    // Send "notifications/roots/list_changed" notification (no id), then ping.
    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_notification("notifications/roots/list_changed"),
            jsonrpc_request(json!(4), "ping", json!({})),
        ],
    )
    .await;

    // The notification should produce no response; we should only get the ping response.
    assert_eq!(
        responses.len(),
        1,
        "expected only 1 response, got: {responses:?}"
    );
    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 4);
    assert!(resp["error"].is_null(), "ping should succeed");
}

#[tokio::test]
async fn test_unhandled_notification_produces_no_response() {
    let (_dir, server) = setup_server().await;
    // Send unknown notification methods without id, then ping.
    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_notification("notifications/unknown_future_event"),
            jsonrpc_notification("custom/unhandled_event"),
            jsonrpc_request(json!(5), "ping", json!({})),
        ],
    )
    .await;

    // Notifications must be silently ignored per JSON-RPC 2.0 §4.1.
    assert_eq!(
        responses.len(),
        1,
        "expected only 1 response, got: {responses:?}"
    );
    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 5);
}

#[tokio::test]
async fn test_unhandled_request_with_id_produces_method_not_found() {
    let (_dir, server) = setup_server().await;
    // Send unknown method WITH an id.
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(6), "nonexistent/method", json!({}))],
    )
    .await;

    assert_eq!(responses.len(), 1);
    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 6);
    assert_eq!(resp["error"]["code"], -32601);
}

// ---------------------------------------------------------------------------
// 4. test_ping
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_ping() {
    let (_dir, server) = setup_server().await;
    let responses =
        run_server_with_messages(server, vec![jsonrpc_request(json!(10), "ping", json!({}))]).await;

    assert!(!responses.is_empty());
    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 10);
    assert!(
        resp["result"].is_object(),
        "ping result should be an object"
    );
    assert!(resp["error"].is_null(), "ping should not have an error");
}

// ---------------------------------------------------------------------------
// 5. test_tools_list
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_tools_list() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(20), "tools/list", json!({}))],
    )
    .await;

    assert!(!responses.is_empty());
    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 20);
    let tools = resp["result"]["tools"].as_array().unwrap();
    assert!(!tools.is_empty(), "tools list should not be empty");
    // Verify at least some well-known tools are present.
    let tool_names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(
        tool_names.contains(&"tokensave_search"),
        "should have tokensave_search"
    );
    assert!(
        tool_names.contains(&"tokensave_status"),
        "should have tokensave_status"
    );
    assert!(
        tool_names.contains(&"tokensave_context"),
        "should have tokensave_context"
    );
}

// ---------------------------------------------------------------------------
// 6. test_tools_call_search
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_tools_call_search() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(30),
            "tools/call",
            json!({
                "name": "tokensave_search",
                "arguments": { "query": "helper" }
            }),
        )],
    )
    .await;

    // Find the response with id=30 (skip any notifications).
    let resp_str = responses
        .iter()
        .find(|r| {
            let v = parse_response(r);
            v["id"] == 30
        })
        .expect("should have a response for id=30");
    let resp = parse_response(resp_str);
    assert!(resp["error"].is_null(), "search should not error");
    let content = resp["result"]["content"].as_array().unwrap();
    // At least one content item should contain "helper".
    let has_helper = content.iter().any(|c| {
        c["text"]
            .as_str()
            .map(|t| t.contains("helper"))
            .unwrap_or(false)
    });
    assert!(has_helper, "search results should contain 'helper'");
}

#[tokio::test]
async fn empty_graph_branch_reads_from_default_project() {
    let (_dir, server) = setup_server().await;
    let response = call_server(
        &server,
        1,
        "tokensave_read",
        json!({
            "file": "src/main.rs", "mode": "full", "lines": "", "if_digest": "",
            "force": true, "format": "text", "graph_branch": ""
        }),
    )
    .await;
    assert!(response["error"].is_null(), "{response}");
    assert!(
        response_text(&response).contains("fn helper() -> i32 { 42 }"),
        "{response}"
    );
    assert!(
        response["result"]["_meta"]["tokensave"].is_null(),
        "{response}"
    );
}

#[tokio::test]
async fn selected_search_is_stateless_and_preserves_local_default() {
    let (local_dir, local) = setup_named_project("local_only").await;
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    drop(foreign);
    let server = McpServer::new(local, None).await;
    let graph_root = foreign_dir.path().display().to_string();

    let selected = call_server(
        &server,
        33,
        "tokensave_search",
        json!({ "query": "foreign_only", "graph_root": graph_root }),
    )
    .await;
    assert!(selected["error"].is_null(), "{selected}");
    let selected_text = response_text(&selected);
    assert!(selected_text.contains("foreign_only"), "{selected_text}");
    assert!(!selected_text.contains("local_only"), "{selected_text}");
    assert_eq!(
        selected["result"]["_meta"]["tokensave"]["graph_root"],
        reported_root(foreign_dir.path())
    );
    assert_eq!(selected["result"]["_meta"]["tokensave"]["selected"], true);
    assert!(
        selected_text.contains("tokensave_graph:"),
        "{selected_text}"
    );

    let repeated = call_server(
        &server,
        34,
        "tokensave_search",
        json!({
            "query": "foreign_only",
            "graph_root": foreign_dir.path().display().to_string(),
            "graph_branch": " \t"
        }),
    )
    .await;
    assert!(repeated["error"].is_null(), "{repeated}");
    assert!(response_text(&repeated).contains("foreign_only"));

    let local = call_server(
        &server,
        35,
        "tokensave_search",
        json!({ "query": "local_only" }),
    )
    .await;
    assert!(local["error"].is_null(), "{local}");
    let local_text = response_text(&local);
    assert!(local_text.contains("local_only"), "{local_text}");
    assert!(!local_text.contains("foreign_only"), "{local_text}");
    assert!(local["result"]["_meta"]["tokensave"].is_null(), "{local}");

    drop(local_dir);
}

#[tokio::test]
async fn selected_explicit_branch_returns_branch_content_and_provenance() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let selected_dir = setup_selected_branch_project().await;
    let server = McpServer::new(local, None).await;

    let response = call_server(
        &server,
        34,
        "tokensave_search",
        json!({
            "query": "feature_only",
            "graph_root": selected_dir.path().display().to_string(),
            "graph_branch": "feature"
        }),
    )
    .await;

    assert!(response["error"].is_null(), "{response}");
    let text = response_text(&response);
    assert!(text.contains("feature_only"), "{text}");
    assert!(!text.contains("main_only"), "{text}");
    assert_eq!(
        response["result"]["_meta"]["tokensave"]["graph_branch"],
        "feature"
    );
}

#[tokio::test]
async fn selected_omitted_branch_routes_tracked_current_branch() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let selected_dir = setup_selected_branch_project().await;
    let server = McpServer::new(local, None).await;

    let response = call_server(
        &server,
        35,
        "tokensave_search",
        json!({
            "query": "feature_only",
            "graph_root": selected_dir.path().display().to_string()
        }),
    )
    .await;

    assert!(response["error"].is_null(), "{response}");
    let text = response_text(&response);
    assert!(text.contains("feature_only"), "{text}");
    assert!(!text.contains("main_only"), "{text}");
    assert!(!text.contains("fallback index"), "{text}");
    assert_eq!(
        response["result"]["_meta"]["tokensave"]["graph_branch"],
        "feature"
    );
}

#[tokio::test]
async fn selected_omitted_branch_uses_checkout_fallback_with_provenance() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let (selected_dir, selected) = setup_fallback_project("main_only").await;
    selected.checkpoint().await.unwrap();
    drop(selected);
    let server = McpServer::new(local, None).await;

    let response = call_server(
        &server,
        35,
        "tokensave_search",
        json!({
            "query": "main_only",
            "graph_root": selected_dir.path().display().to_string()
        }),
    )
    .await;

    assert!(response["error"].is_null(), "{response}");
    let text = response_text(&response);
    assert!(text.contains("main_only"), "{text}");
    assert!(text.contains("is using a fallback index"), "{text}");
    assert_eq!(
        response["result"]["_meta"]["tokensave"]["graph_branch"],
        "main"
    );
}

#[tokio::test]
async fn selected_read_bypasses_cache_and_never_returns_unchanged() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let (foreign_dir, foreign) = setup_named_project("foreign_read_source").await;
    foreign.db().checkpoint().await.unwrap();
    drop(foreign);
    let server = McpServer::new(local, None).await;
    let graph_root = foreign_dir.path().display().to_string();
    let db_path = tokensave::config::get_tokensave_dir(foreign_dir.path()).join("tokensave.db");
    let db_before = fs::read(&db_path).unwrap();
    let cache_rows_before = read_cache_row_count(&db_path).await;
    assert_eq!(cache_rows_before, 0);

    for id in [35, 36] {
        let response = call_server(
            &server,
            id,
            "tokensave_read",
            json!({
                "file": "src/main.rs",
                "mode": "full",
                "graph_root": graph_root
            }),
        )
        .await;

        assert!(response["error"].is_null(), "{response}");
        let text = response_text(&response);
        assert!(text.contains("foreign_read_source"), "{text}");
        assert!(!text.contains("\"unchanged\": true"), "{text}");
    }

    assert_eq!(read_cache_row_count(&db_path).await, cache_rows_before);
    assert_eq!(fs::read(&db_path).unwrap(), db_before);
}

#[tokio::test]
async fn selected_read_rejects_paths_outside_canonical_selected_root() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let container = TempDir::new().unwrap();
    let selected_root = container.path().join("selected");
    fs::create_dir_all(selected_root.join("src")).unwrap();
    fs::write(
        selected_root.join("src").join("main.rs"),
        "fn selected_inside() {}\n",
    )
    .unwrap();
    let selected = TokenSave::init(&selected_root).await.unwrap();
    selected.index_all().await.unwrap();
    selected.checkpoint().await.unwrap();
    drop(selected);

    let outside = container.path().join("outside-secret.txt");
    let outside_missing = container.path().join("outside-missing.txt");
    let secret = "OUTSIDE_BYTES_MUST_NOT_BE_RETURNED";
    fs::write(&outside, secret).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, selected_root.join("linked-secret.txt")).unwrap();

    #[cfg(unix)]
    std::os::unix::fs::symlink(container.path(), selected_root.join("linked-parent")).unwrap();

    let server = McpServer::new(local, None).await;
    let graph_root = selected_root.display().to_string();
    let db_path = tokensave::config::get_tokensave_dir(&selected_root).join("tokensave.db");
    let cache_rows_before = read_cache_row_count(&db_path).await;
    let mut paths = vec![
        outside.display().to_string(),
        "../outside-secret.txt".to_string(),
        outside_missing.display().to_string(),
        "../outside-missing.txt".to_string(),
    ];
    #[cfg(unix)]
    paths.extend([
        "linked-secret.txt".to_string(),
        "linked-parent/outside-missing.txt".to_string(),
    ]);

    for (index, file) in paths.into_iter().enumerate() {
        let response = call_server(
            &server,
            37 + index as i64,
            "tokensave_read",
            json!({
                "file": file,
                "mode": "full",
                "graph_root": graph_root
            }),
        )
        .await;

        assert_eq!(response["error"]["code"], -32602, "{response}");
        let serialized = serde_json::to_string(&response).unwrap();
        assert!(!serialized.contains(secret), "{serialized}");
        assert!(!serialized.contains("resolved candidate"), "{serialized}");
        assert!(!serialized.contains("tokensave_graph:"), "{serialized}");
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("selected graph root")),
            "{response}"
        );
    }

    let inside = call_server(
        &server,
        41,
        "tokensave_read",
        json!({
            "file": selected_root.join("src").join("main.rs").display().to_string(),
            "mode": "full",
            "graph_root": graph_root
        }),
    )
    .await;
    assert!(inside["error"].is_null(), "{inside}");
    assert!(
        response_text(&inside).contains("selected_inside"),
        "{inside}"
    );
    assert_eq!(read_cache_row_count(&db_path).await, cache_rows_before);
}

#[tokio::test]
async fn read_reports_missing_relative_and_absolute_files_with_recovery_guidance() {
    let (dir, project) = setup_nested_project().await;
    let root = dir.path().canonicalize().unwrap();
    let candidate = root.join("src").join("missing").join("service.rs");
    let server = McpServer::new(project, None).await;

    for (id, file) in [
        (42, "src/missing/service.rs".to_string()),
        (43, candidate.display().to_string()),
    ] {
        let response = call_server(
            &server,
            id,
            "tokensave_read",
            json!({ "file": file, "mode": "lines", "lines": "1-2" }),
        )
        .await;
        let message = response["error"]["message"].as_str().expect("read error");
        assert!(message.contains("file not found:"), "{message}");
        assert!(message.contains(&file), "{message}");
        assert!(
            message.contains(&format!("resolved candidate: '{}'", candidate.display())),
            "{message}"
        );
        assert!(
            message.contains(&format!("effective repository root: '{}'", root.display())),
            "{message}"
        );
        assert!(
            message.contains("tokensave_files") && message.contains("tokensave_more"),
            "{message}"
        );
    }

    for (id, file, expected) in [
        (44, "src/x/service.rs/child.rs", "NotADirectory"),
        (45, "src/invalid\0.rs", "nonempty file path without NUL"),
    ] {
        let response = call_server(&server, id, "tokensave_read", json!({ "file": file })).await;
        let message = response["error"]["message"].as_str().expect("read error");
        assert!(message.contains(expected), "{message}");
        assert!(!message.contains("tokensave_files"), "{message}");
    }
}

#[tokio::test]
async fn selected_read_uses_the_worktree_root_for_missing_and_existing_files() {
    let (dir, _project) = setup_nested_project().await;
    run_git(dir.path(), &["init", "-b", "main"]);
    run_git(dir.path(), &["add", "src/x/service.rs"]);
    run_git(dir.path(), &["commit", "-m", "add service"]);
    let checkout = TempDir::new().unwrap();
    let worktree = checkout.path().join("checkout");
    run_git(
        dir.path(),
        &["worktree", "add", "--detach", worktree.to_str().unwrap()],
    );

    let selected = TokenSave::init(&worktree).await.unwrap();
    selected.index_all().await.unwrap();
    selected.checkpoint().await.unwrap();
    drop(selected);

    let (_local_dir, local) = setup_named_project("local_only").await;
    let server = McpServer::new(local, None).await;
    let root = worktree.canonicalize().unwrap();
    let graph_root = worktree.display().to_string();
    let valid = call_server(
        &server,
        46,
        "tokensave_read",
        json!({ "file": "src/x/service.rs", "mode": "map", "graph_root": graph_root }),
    )
    .await;
    assert_nested_symbols(&valid, "selected worktree");

    let protected = call_server(
        &server,
        48,
        "tokensave_read",
        json!({ "file": ".git", "graph_root": graph_root }),
    )
    .await;
    assert!(
        protected["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("inside .git")),
        "{protected}"
    );

    let missing = call_server(
        &server,
        47,
        "tokensave_read",
        json!({ "file": "src/x/missing.rs", "graph_root": graph_root }),
    )
    .await;
    let message = missing["error"]["message"].as_str().expect("read error");
    assert!(message.contains("file not found:"), "{message}");
    assert!(
        message.contains(&format!("effective repository root: '{}'", root.display())),
        "{message}"
    );
}

/// #636: the primary project opens its DB read-write, and the containment
/// check used to run only for read-only (federated) graphs, so a primary-root
/// `tokensave_read` returned files from anywhere on disk and cached them.
#[tokio::test]
async fn primary_read_rejects_paths_outside_project_root() {
    let (local_dir, local) = setup_named_project("local_only").await;
    let outside_dir = TempDir::new().unwrap();
    let outside = outside_dir.path().join("outside-secret.txt");
    let secret = "OUTSIDE_BYTES_MUST_NOT_BE_RETURNED";
    fs::write(&outside, secret).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, local_dir.path().join("linked-secret.txt")).unwrap();

    let server = McpServer::new(local, None).await;
    let db_path = tokensave::config::get_tokensave_dir(local_dir.path()).join("tokensave.db");
    let cache_rows_before = read_cache_row_count(&db_path).await;
    // Both temp dirs share a parent, so `..` reaches the secret.
    let outside_name = outside_dir
        .path()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();
    let mut paths = vec![
        outside.display().to_string(),
        format!("../{outside_name}/outside-secret.txt"),
    ];
    #[cfg(unix)]
    paths.push("linked-secret.txt".to_string());

    for (index, file) in paths.into_iter().enumerate() {
        let response = call_server(
            &server,
            50 + index as i64,
            "tokensave_read",
            json!({ "file": file, "mode": "full" }),
        )
        .await;

        // Primary-graph config errors surface as -32603, not the -32602 that
        // selected graphs use, so assert on the rejection message instead.
        let serialized = serde_json::to_string(&response).unwrap();
        assert!(!serialized.contains(secret), "{serialized}");
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("resolves outside selected graph root")),
            "{response}"
        );
    }
    assert_eq!(read_cache_row_count(&db_path).await, cache_rows_before);

    let inside = call_server(
        &server,
        60,
        "tokensave_read",
        json!({ "file": "src/main.rs", "mode": "full" }),
    )
    .await;
    assert!(inside["error"].is_null(), "{inside}");
    assert!(response_text(&inside).contains("local_only"), "{inside}");
}

async fn setup_nested_project() -> (TempDir, TokenSave) {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src").join("x")).unwrap();
    fs::write(
        project.join("src").join("x").join("service.rs"),
        "pub fn nested_alpha() -> i32 { 1 }\npub fn nested_beta() -> i32 { 2 }\n",
    )
    .unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    (dir, cg)
}

/// Asserts that a `tokensave_read` map/signatures response found the indexed
/// symbols and echoes the indexer's path form (`src/x/service.rs`).
fn assert_nested_symbols(response: &Value, label: &str) {
    assert!(response["error"].is_null(), "{label}: {response}");
    let text = response_text(response);
    assert!(
        text.lines().any(|line| line == "file: src/x/service.rs"),
        "{label}: echoed path is not the indexed form: {text}"
    );
    assert!(
        text.contains("nested_alpha") && text.contains("nested_beta"),
        "{label}: indexed symbols missing: {text}"
    );
}

/// #644: `tokensave_read` map/signatures look symbols up in the DB by the
/// displayed relative path. It was derived by stripping the (possibly
/// non-canonical) root from the canonical path and formatting it with OS
/// separators, so `./`, `..`, absolute paths through a symlinked temp dir and
/// (on Windows) every nested path under a graph_root missed the indexer's
/// forward-slash key and returned `symbol_count: 0`.
#[tokio::test]
async fn read_map_and_signatures_use_indexed_path_form() {
    let (local_dir, local) = setup_nested_project().await;
    let (selected_dir, selected) = setup_nested_project().await;
    drop(selected);
    let server = McpServer::new(local, None).await;
    let graph_root = selected_dir.path().display().to_string();

    let file_forms = |root: &Path| {
        vec![
            "src/x/service.rs".to_string(),
            "./src/x/service.rs".to_string(),
            "src/../src/x/service.rs".to_string(),
            root.join("src")
                .join("x")
                .join("service.rs")
                .display()
                .to_string(),
        ]
    };

    let mut id = 70;
    for mode in ["map", "signatures"] {
        for file in file_forms(selected_dir.path()) {
            id += 1;
            let response = call_server(
                &server,
                id,
                "tokensave_read",
                json!({ "file": file, "mode": mode, "graph_root": graph_root, "force": true }),
            )
            .await;
            assert_nested_symbols(&response, &format!("graph_root {mode} {file}"));
        }
        for file in file_forms(local_dir.path()) {
            id += 1;
            let response = call_server(
                &server,
                id,
                "tokensave_read",
                json!({ "file": file, "mode": mode, "force": true }),
            )
            .await;
            assert_nested_symbols(&response, &format!("primary {mode} {file}"));
        }
    }
}

#[tokio::test]
async fn selected_context_qualifies_ids_without_rewriting_source_literals() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let selected_dir = setup_colliding_project().await;
    let server = McpServer::new(local, None).await;

    let search = call_server(
        &server,
        36,
        "tokensave_search",
        json!({
            "query": "shared_target",
            "format": "json",
            "ids": true,
            "graph_root": selected_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    let qualified = first_graph_id(&search["result"]).unwrap();
    let raw = raw_graph_id(&qualified);
    let missing = "function:ffffffffffffffffffffffffffffffff";
    fs::write(
        selected_dir.path().join("src").join("lib.rs"),
        format!(
            "pub fn shared_caller() {{ shared_target(); }}\n\
             pub fn shared_target() {{ /* real node id: {raw}; nonexistent lookalike: {missing} */ }}\n"
        ),
    )
    .unwrap();

    let context = call_server(
        &server,
        37,
        "tokensave_context",
        json!({
            "task": "Find shared_target and include its implementation",
            "include_code": true,
            "max_code_blocks": 5,
            "graph_root": selected_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    assert!(context["error"].is_null(), "{context}");
    let context_text = response_text(&context);
    assert!(context_text.contains(&qualified), "{context_text}");
    assert!(
        context_text.contains(&format!(
            "real node id: {raw}; nonexistent lookalike: {missing}"
        )),
        "{context_text}"
    );

    let full = call_server(
        &server,
        38,
        "tokensave_read",
        json!({
            "file": "src/lib.rs",
            "mode": "full",
            "format": "json",
            "graph_root": selected_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    assert!(full["error"].is_null(), "{full}");
    let full_payload = response_payload(&full);
    let source = full_payload["body"].as_str().unwrap();
    assert!(source.contains(raw), "{source}");
    assert!(source.contains(missing), "{source}");
    assert!(!source.contains(&qualified), "{source}");
}

#[tokio::test]
async fn cross_project_selected_queries_leave_both_projects_unchanged() {
    let (local_dir, local) = setup_named_project("local_only").await;
    let selected_dir = setup_colliding_project().await;
    let server = McpServer::new(local, None).await;
    assert!(
        server
            .wait_for_startup_catch_up(std::time::Duration::from_secs(30))
            .await
    );
    server
        .cg()
        .expect("default project")
        .checkpoint()
        .await
        .unwrap();

    let local_before = project_snapshot(local_dir.path(), None, "src/main.rs").await;
    let selected_before = project_snapshot(selected_dir.path(), Some("main"), "src/lib.rs").await;

    let search = call_server(
        &server,
        37,
        "tokensave_search",
        json!({
            "query": "shared_target",
            "format": "json",
            "ids": true,
            "graph_root": selected_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    assert!(search["error"].is_null(), "{search}");
    let qualified = first_graph_id(&search["result"]).unwrap();

    for (id, name, arguments) in [
        (
            38,
            "tokensave_context",
            json!({
                "task": "Find shared_target and its caller",
                "graph_root": selected_dir.path().display().to_string(),
                "graph_branch": "main"
            }),
        ),
        (
            39,
            "tokensave_callers",
            json!({
                "node_id": qualified,
                "graph_root": selected_dir.path().display().to_string(),
                "graph_branch": "main"
            }),
        ),
        (
            40,
            "tokensave_read",
            json!({
                "file": "src/lib.rs",
                "mode": "full",
                "graph_root": selected_dir.path().display().to_string(),
                "graph_branch": "main"
            }),
        ),
        // Catches: dead_code on a selected graph writing to it. Its query
        // builds TEMP tables, which a `query_only` selected connection rejects
        // with "attempt to write a readonly database".
        (
            41,
            "tokensave_dead_code",
            json!({
                "include_public": true,
                "graph_root": selected_dir.path().display().to_string(),
                "graph_branch": "main"
            }),
        ),
    ] {
        let response = call_server(&server, id, name, arguments).await;
        assert!(response["error"].is_null(), "{response}");
    }

    let local_after = project_snapshot(local_dir.path(), None, "src/main.rs").await;
    let selected_after = project_snapshot(selected_dir.path(), Some("main"), "src/lib.rs").await;
    assert_eq!(local_after, local_before);
    assert_eq!(selected_after, selected_before);
}

/// A git project on `main` whose `src/lib.rs` holds `lib_source`, indexed and
/// checkpointed, with no open handle left behind.
async fn setup_selected_main_project(lib_source: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    run_git(project, &["init", "-b", "main"]);
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("src").join("lib.rs"), lib_source).unwrap();
    run_git(project, &["add", "src/lib.rs"]);
    run_git(project, &["commit", "-m", "main"]);

    let graph = TokenSave::init(project).await.unwrap();
    graph.index_all().await.unwrap();
    graph.checkpoint().await.unwrap();
    drop(graph);
    dir
}

/// Every `node_fingerprints` row of a project's graph, read through a
/// read-only open. `project_snapshot` does not cover this cache table, and
/// `tokensave_redundancy` is the one tool that writes it.
async fn fingerprint_rows(root: &Path, branch: Option<&str>) -> Vec<String> {
    let graph = TokenSave::open_read_only(root, branch).await.unwrap();
    query_snapshot_rows(
        graph.db(),
        "SELECT json_array(node_id, ast_hash, cfg_hash, call_seq_hash, shingles,
                           body_tokens, source_hash)
         FROM node_fingerprints ORDER BY node_id",
    )
    .await
}

/// Two structurally identical functions (renamed identifiers), plus one
/// unrelated function, as in `mcp_handler_test::test_redundancy_finds_planted_duplicate`.
const SELECTED_DUPLICATE_PAIR_SOURCE: &str = r#"
pub fn compute_a(value: i32) -> i32 {
    let mut acc = 0;
    for i in 0..value {
        if i % 2 == 0 {
            acc += i;
        } else {
            acc -= i;
        }
    }
    acc
}

pub fn compute_b(input: i32) -> i32 {
    let mut total = 0;
    for j in 0..input {
        if j % 2 == 0 {
            total += j;
        } else {
            total -= j;
        }
    }
    total
}

pub fn unrelated(x: i32) -> i32 {
    x * 2
}
"#;

#[tokio::test]
async fn selected_graph_redundancy_reports_selected_project_pair_without_writing() {
    // Catches: `tokensave_redundancy` refusing `graph_root`/`graph_branch`
    // (InvalidParams "does not support graph_root"), answering from the
    // served project instead of the selected one, leaking raw node IDs that
    // the caller cannot resolve against the selected graph, or persisting its
    // fingerprint cache (or anything else) into the selected project's
    // database during a read-only selected call.
    let (local_dir, local) = setup_named_project("local_only").await;
    let selected_dir = setup_selected_main_project(SELECTED_DUPLICATE_PAIR_SOURCE).await;
    let server = McpServer::new(local, None).await;
    assert!(
        server
            .wait_for_startup_catch_up(std::time::Duration::from_secs(30))
            .await
    );
    server
        .cg()
        .expect("default project")
        .checkpoint()
        .await
        .unwrap();

    let local_before = project_snapshot(local_dir.path(), None, "src/main.rs").await;
    let selected_before = project_snapshot(selected_dir.path(), Some("main"), "src/lib.rs").await;
    let local_fingerprints_before = fingerprint_rows(local_dir.path(), None).await;
    let selected_fingerprints_before = fingerprint_rows(selected_dir.path(), Some("main")).await;

    let response = call_server(
        &server,
        60,
        "tokensave_redundancy",
        json!({
            "min_lines": 5,
            "similarity_threshold": 0.5,
            "graph_root": selected_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    assert!(response["error"].is_null(), "{response}");

    let payload = response_payload(&response);
    assert_eq!(payload["pair_count"], 1, "{payload}");
    let top = &payload["pairs"][0];
    assert_eq!(top["overlap_kind"], "ast_isomorphic", "{payload}");
    assert_eq!(top["severity"], "definite", "{payload}");
    let mut names = [
        top["a"]["name"].as_str().unwrap_or_default(),
        top["b"]["name"].as_str().unwrap_or_default(),
    ];
    names.sort_unstable();
    assert_eq!(names, ["compute_a", "compute_b"], "{payload}");
    assert_eq!(top["a"]["file"], "src/lib.rs", "{payload}");
    assert_eq!(top["b"]["file"], "src/lib.rs", "{payload}");
    let ids = response_structured_ids(&response);
    assert_eq!(ids.len(), 2, "{ids:?}");
    assert!(ids.iter().all(|id| id.starts_with("graph:")), "{ids:?}");

    let local_after = project_snapshot(local_dir.path(), None, "src/main.rs").await;
    let selected_after = project_snapshot(selected_dir.path(), Some("main"), "src/lib.rs").await;
    assert_eq!(local_after, local_before);
    assert_eq!(selected_after, selected_before);
    assert_eq!(
        fingerprint_rows(local_dir.path(), None).await,
        local_fingerprints_before
    );
    assert_eq!(
        fingerprint_rows(selected_dir.path(), Some("main")).await,
        selected_fingerprints_before
    );
}

#[tokio::test]
async fn selected_graph_simplify_scan_reports_selected_project_code() {
    // Catches: `tokensave_simplify_scan` refusing `graph_root` (InvalidParams
    // "does not support graph_root"), or scanning the served project's graph
    // instead of the selected one. Both projects hold a private, uncalled
    // function, so a scan of the wrong graph names the wrong one.
    let (local_dir, local) = setup_named_project("local_only").await;
    fs::write(
        local_dir.path().join("src").join("lib.rs"),
        "fn local_only_dead() -> i32 { 1 }\n",
    )
    .unwrap();
    local.index_all().await.unwrap();
    let selected_dir = setup_selected_main_project(
        "pub fn used() -> i32 { 0 }\nfn selected_only_dead() -> i32 { 2 }\n",
    )
    .await;
    let server = McpServer::new(local, None).await;

    let response = call_server(
        &server,
        61,
        "tokensave_simplify_scan",
        json!({
            "files": ["src/lib.rs"],
            "graph_root": selected_dir.path().display().to_string()
        }),
    )
    .await;
    assert!(response["error"].is_null(), "{response}");

    let payload = response_payload(&response);
    let dead: Vec<&str> = payload["dead_introductions"]
        .as_array()
        .unwrap_or_else(|| panic!("no dead_introductions: {payload}"))
        .iter()
        .filter_map(|entry| entry["symbol"].as_str())
        .collect();
    assert_eq!(dead, ["selected_only_dead"], "{payload}");
    assert_eq!(
        payload["dead_introductions"][0]["file"], "src/lib.rs",
        "{payload}"
    );
}

/// A git project with two tracked, indexed branches: `other` holds the
/// duplicate pair, `main` holds unrelated code and is the branch checked out
/// when this returns.
async fn setup_two_branch_project_on_main() -> TempDir {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    run_git(project, &["init", "-b", "main"]);
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("lib.rs"),
        "pub fn main_only() -> i32 { 1 }\n",
    )
    .unwrap();
    run_git(project, &["add", "src/lib.rs"]);
    run_git(project, &["commit", "-m", "main"]);

    let graph = TokenSave::init(project).await.unwrap();
    graph.index_all().await.unwrap();
    graph.checkpoint().await.unwrap();
    drop(graph);

    run_git(project, &["checkout", "-b", "other"]);
    fs::write(
        project.join("src").join("lib.rs"),
        SELECTED_DUPLICATE_PAIR_SOURCE,
    )
    .unwrap();
    run_git(project, &["add", "src/lib.rs"]);
    run_git(project, &["commit", "-m", "other"]);

    let tokensave_dir = tokensave::config::get_tokensave_dir(project);
    fs::create_dir_all(tokensave_dir.join("branches")).unwrap();
    fs::copy(
        tokensave_dir.join("tokensave.db"),
        tokensave_dir.join("branches").join("other.db"),
    )
    .unwrap();
    let mut meta = branch_meta::load_branch_meta(&tokensave_dir).unwrap();
    meta.add_branch("other", "branches/other.db", "main");
    branch_meta::save_branch_meta(&tokensave_dir, &meta).unwrap();

    let other = TokenSave::open_branch(project, "other").await.unwrap();
    other.index_all().await.unwrap();
    other.checkpoint().await.unwrap();
    drop(other);

    run_git(project, &["checkout", "main"]);
    dir
}

/// Whether `message` names `branch` as a whole word, so `main` does not match
/// inside an unrelated identifier.
fn names_branch(message: &str, branch: &str) -> bool {
    message
        .split(|character: char| !(character.is_ascii_alphanumeric() || character == '_'))
        .any(|word| word == branch)
}

#[tokio::test]
async fn selected_graph_redundancy_refuses_branch_not_checked_out() {
    // Catches: `tokensave_redundancy` on a selected branch that is not the
    // one checked out in the selected root. It reads source from the working
    // tree, so it would apply `other`'s stored line/column ranges to `main`'s
    // files and report wrong, missing or bogus pairs. It must refuse with
    // InvalidParams naming both branches, and leave both databases unchanged.
    let (local_dir, local) = setup_named_project("local_only").await;
    let selected_dir = setup_two_branch_project_on_main().await;
    let selected = selected_dir.path();
    let server = McpServer::new(local, None).await;

    let local_before = project_snapshot(local_dir.path(), None, "src/main.rs").await;
    let main_before = project_snapshot(selected, Some("main"), "src/lib.rs").await;
    let other_before = project_snapshot(selected, Some("other"), "src/lib.rs").await;
    let main_fingerprints_before = fingerprint_rows(selected, Some("main")).await;
    let other_fingerprints_before = fingerprint_rows(selected, Some("other")).await;
    // Precondition: the two branch databases hold different graphs.
    assert_ne!(main_before.graph, other_before.graph);

    let response = call_server(
        &server,
        62,
        "tokensave_redundancy",
        json!({
            "min_lines": 5,
            "similarity_threshold": 0.5,
            "graph_root": selected.display().to_string(),
            "graph_branch": "other"
        }),
    )
    .await;
    assert_eq!(response["error"]["code"], -32602, "{response}");
    let message = response["error"]["message"].as_str().unwrap_or_default();
    assert!(
        !message.contains("does not support graph_root"),
        "{response}"
    );
    assert!(names_branch(message, "other"), "{response}");
    assert!(names_branch(message, "main"), "{response}");

    assert_eq!(
        project_snapshot(local_dir.path(), None, "src/main.rs").await,
        local_before
    );
    assert_eq!(
        project_snapshot(selected, Some("main"), "src/lib.rs").await,
        main_before
    );
    assert_eq!(
        project_snapshot(selected, Some("other"), "src/lib.rs").await,
        other_before
    );
    assert_eq!(
        fingerprint_rows(selected, Some("main")).await,
        main_fingerprints_before
    );
    assert_eq!(
        fingerprint_rows(selected, Some("other")).await,
        other_fingerprints_before
    );
}

#[tokio::test]
async fn selected_graph_redundancy_refuses_parent_branch_fallback() {
    // Catches: `tokensave_redundancy` with only `graph_root`, where the
    // checked-out branch (`feature`) is untracked and the read-only open
    // falls back to the parent branch's (`main`) database. The working tree
    // is `feature`'s, so the stored ranges belong to other file contents. It
    // must refuse with InvalidParams naming both branches, and leave the
    // database unchanged.
    let (_local_dir, local) = setup_named_project("local_only").await;
    let (selected_dir, selected_graph) = setup_fallback_project("fallback_only").await;
    selected_graph.checkpoint().await.unwrap();
    drop(selected_graph);
    let selected = selected_dir.path();
    let server = McpServer::new(local, None).await;

    // Precondition: with no branch named, the read-only open really falls
    // back from the untracked `feature` checkout to `main`'s database.
    let probe = TokenSave::open_read_only(selected, None).await.unwrap();
    assert_eq!(probe.serving_branch(), Some("main"));
    assert!(probe.fallback_warning().is_some());
    drop(probe);

    let main_before = project_snapshot(selected, Some("main"), "src/main.rs").await;
    let main_fingerprints_before = fingerprint_rows(selected, Some("main")).await;

    let response = call_server(
        &server,
        63,
        "tokensave_redundancy",
        json!({
            "min_lines": 1,
            "graph_root": selected.display().to_string()
        }),
    )
    .await;
    assert_eq!(response["error"]["code"], -32602, "{response}");
    let message = response["error"]["message"].as_str().unwrap_or_default();
    assert!(
        !message.contains("does not support graph_root"),
        "{response}"
    );
    assert!(names_branch(message, "feature"), "{response}");
    assert!(names_branch(message, "main"), "{response}");

    assert_eq!(
        project_snapshot(selected, Some("main"), "src/main.rs").await,
        main_before
    );
    assert_eq!(
        fingerprint_rows(selected, Some("main")).await,
        main_fingerprints_before
    );
}

// Catches: `tokensave_dead_code` with `graph_root` failing on the selected
// graph's read-only (`query_only`) connection because the dead-code query
// creates TEMP tables, and dead_code answering from the served project
// instead of the selected one.
#[tokio::test]
async fn selected_graph_dead_code_reports_selected_project_unused_functions() {
    let (_local_dir, local) = setup_named_project("local_only_unused").await;
    let selected_dir = TempDir::new().unwrap();
    fs::create_dir_all(selected_dir.path().join("src")).unwrap();
    fs::write(
        selected_dir.path().join("src").join("lib.rs"),
        "fn selected_entry() { selected_used(); }\n\
         fn selected_used() {}\n\
         fn selected_unused() {}\n",
    )
    .unwrap();
    let selected = TokenSave::init(selected_dir.path()).await.unwrap();
    selected.index_all().await.unwrap();
    selected.checkpoint().await.unwrap();
    drop(selected);
    let server = McpServer::new(local, None).await;

    let response = call_server(
        &server,
        42,
        "tokensave_dead_code",
        json!({ "graph_root": selected_dir.path().display().to_string() }),
    )
    .await;

    assert!(response["error"].is_null(), "{response}");
    assert_ne!(response["result"]["isError"], json!(true), "{response}");
    let payload = response_payload(&response);
    let names: Vec<&str> = payload["symbols"]
        .as_array()
        .unwrap_or_else(|| panic!("dead_code payload has no symbols array: {payload}"))
        .iter()
        .filter_map(|symbol| symbol["name"].as_str())
        .collect();
    assert!(names.contains(&"selected_unused"), "{payload}");
    assert!(!names.contains(&"selected_used"), "{payload}");
    assert!(!names.contains(&"local_only_unused"), "{payload}");
}

#[tokio::test]
async fn selected_truncated_structured_output_stays_qualified() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let foreign_dir = TempDir::new().unwrap();
    fs::create_dir_all(foreign_dir.path().join("src")).unwrap();
    let source = (0..500)
        .map(|index| format!("fn huge_item_{index:03}() -> usize {{ {index} }}\n"))
        .collect::<String>();
    fs::write(foreign_dir.path().join("src").join("lib.rs"), source).unwrap();
    let foreign = TokenSave::init(foreign_dir.path()).await.unwrap();
    foreign.index_all().await.unwrap();
    drop(foreign);
    let server = McpServer::new(local, None).await;

    let response = call_server(
        &server,
        36,
        "tokensave_search",
        json!({
            "query": "huge_item",
            "limit": 500,
            // Search defaults to text output without node IDs; a truncated
            // payload with no references to qualify is returned as is, so ask
            // for the JSON shape with IDs to exercise the refusal.
            "format": "json",
            "ids": true,
            "graph_root": foreign_dir.path().display().to_string()
        }),
    )
    .await;

    // Since #673 an oversized JSON result sheds whole items and stays valid
    // JSON, so no node ID is cut in half and every one can be qualified. The
    // refusal is kept for text cut mid-ID (graph_scope unit tests).
    assert!(response["error"].is_null(), "{response}");
    let payload = response["result"]["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["text"].as_str())
        .filter_map(|text| serde_json::from_str::<Value>(text).ok())
        .find(|value| value.get("results").is_some())
        .unwrap_or_else(|| panic!("no wrapped search payload: {response}"));
    assert_eq!(payload["truncated"], true, "{payload}");
    assert!(payload["omitted"].as_u64().unwrap_or(0) > 0, "{payload}");
    let ids = response_structured_ids(&response);
    assert!(!ids.is_empty(), "{response}");
    assert!(ids.iter().all(|id| id.starts_with("graph:")), "{ids:?}");
}

#[tokio::test]
async fn selectors_are_rejected_for_non_graph_scoped_tools_before_dispatch() {
    let (local_dir, local) = setup_named_project("before_edit").await;
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    drop(foreign);
    let server = McpServer::new(local, None).await;
    let graph_root = foreign_dir.path().display().to_string();

    let calls = [
        // A read-only local-graph tool. `tokensave_status` used to stand in
        // here, but it accepts selectors since #500.
        (
            "tokensave_affected",
            json!({
                "files": ["src/main.rs"],
                "graph_root": graph_root.clone()
            }),
        ),
        (
            "tokensave_str_replace",
            json!({
                "path": "src/main.rs",
                "old_str": "before_edit",
                "new_str": "after_edit",
                "graph_root": graph_root.clone()
            }),
        ),
        (
            "tokensave_run_affected_tests",
            json!({
                "changed_paths": ["src/main.rs"],
                "graph_root": graph_root
            }),
        ),
    ];

    for (index, (name, arguments)) in calls.into_iter().enumerate() {
        let response = call_server(&server, 40 + index as i64, name, arguments).await;
        assert_eq!(response["error"]["code"], -32602, "{response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("does not support graph_root")),
            "{response}"
        );
    }

    let source = fs::read_to_string(local_dir.path().join("src").join("main.rs")).unwrap();
    assert!(source.contains("before_edit"), "{source}");
    assert!(!source.contains("after_edit"), "{source}");
    let stats = server.server_stats_json().await;
    assert_eq!(stats["tool_calls"], 3, "{stats}");
    assert_eq!(
        stats["tool_call_counts"]["tokensave_affected"], 1,
        "{stats}"
    );
    assert_eq!(
        stats["tool_call_counts"]["tokensave_str_replace"], 1,
        "{stats}"
    );
    assert_eq!(
        stats["tool_call_counts"]["tokensave_run_affected_tests"], 1,
        "{stats}"
    );
}

#[tokio::test]
async fn diagnostics_selectors_are_rejected_before_subprocess_or_target_creation() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let selected_dir = setup_selected_branch_project().await;
    fs::write(
        selected_dir.path().join("Cargo.toml"),
        "[package]\nname = \"selected-diagnostics\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    let server = McpServer::new(local, None).await;
    let graph_root = selected_dir.path().display().to_string();
    let target = tokensave::config::get_tokensave_dir(selected_dir.path()).join("target");

    for (index, arguments) in [
        json!({ "graph_root": graph_root.clone() }),
        json!({
            "graph_root": graph_root,
            "graph_branch": "feature"
        }),
    ]
    .into_iter()
    .enumerate()
    {
        let response = call_server(
            &server,
            43 + index as i64,
            "tokensave_diagnostics",
            arguments,
        )
        .await;
        assert_eq!(response["error"]["code"], -32602, "{response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("does not support graph_root")),
            "{response}"
        );
        assert!(!target.exists(), "diagnostics created {}", target.display());
    }
}

#[tokio::test]
async fn redundant_scalar_graph_root_uses_the_local_graph() {
    let (local_dir, local) = setup_named_project("local_only").await;
    let server = McpServer::new(local, None).await;
    let local_status = call_server(&server, 1, "tokensave_status", json!({})).await;
    assert!(local_status["error"].is_null(), "{local_status}");
    let expected = response_payload(&local_status);
    assert!(expected["node_count"]
        .as_u64()
        .is_some_and(|count| count > 0));

    let roots = [
        local_dir.path().to_path_buf(),
        local_dir.path().join("."),
        local_dir.path().canonicalize().unwrap(),
        #[cfg(windows)]
        std::path::PathBuf::from(local_dir.path().to_string_lossy().replace('\\', "/")),
    ];
    for (index, root) in roots.iter().enumerate() {
        let status = call_server(
            &server,
            2 + index as i64,
            "tokensave_status",
            json!({ "graph_root": root }),
        )
        .await;
        assert!(status["error"].is_null(), "{status}");
        assert!(status["result"]["_meta"]["tokensave"].is_null(), "{status}");
        let actual = response_payload(&status);
        for key in [
            "project_root",
            "node_count",
            "edge_count",
            "file_count",
            "active_branch",
        ] {
            assert_eq!(actual[key], expected[key], "{key}: {status}");
        }
    }

    let search = call_server(
        &server,
        10,
        "tokensave_search",
        json!({
            "query": "local_only",
            "graph_root": local_dir.path(),
            "format": "json",
            "ids": true
        }),
    )
    .await;
    assert!(search["error"].is_null(), "{search}");
    assert!(search["result"]["_meta"]["tokensave"].is_null(), "{search}");
    let ids = response_structured_ids(&search);
    assert!(!ids.is_empty(), "{search}");
    assert!(ids.iter().all(|id| !id.starts_with("graph:")), "{search}");
}

#[tokio::test]
async fn selected_invalid_graph_selectors_return_invalid_params() {
    let (local_dir, local) = setup_named_project("local_only").await;
    let server = McpServer::new(local, None).await;
    let uninitialized = TempDir::new().unwrap();
    let selected_dir = setup_selected_branch_project().await;
    let missing_db_dir = setup_selected_branch_project().await;
    fs::remove_file(
        tokensave::config::get_tokensave_dir(missing_db_dir.path())
            .join("branches")
            .join("feature.db"),
    )
    .unwrap();
    let cases = vec![
        (json!({ "graph_root": "relative" }), "absolute".to_string()),
        (
            json!({ "graph_root": uninitialized.path().display().to_string() }),
            "initialized".to_string(),
        ),
        (
            json!({ "graph_root": [local_dir.path().display().to_string()] }),
            "same project".to_string(),
        ),
        (
            json!({ "graph_root": local_dir.path().join("missing").display().to_string() }),
            "canonicalized".to_string(),
        ),
        (
            json!({
                "graph_root": local_dir.path().display().to_string(),
                "graph_branch": "feature"
            }),
            "not supported".to_string(),
        ),
        (
            json!({
                "graph_root": selected_dir.path().display().to_string(),
                "graph_branch": "untracked"
            }),
            "not tracked".to_string(),
        ),
        (
            json!({
                "graph_root": selected_dir.path().display().to_string(),
                "graph_branch": "untracked"
            }),
            "tokensave branch add".to_string(),
        ),
        (
            json!({
                "graph_root": missing_db_dir.path().display().to_string(),
                "graph_branch": "feature"
            }),
            "DB is missing".to_string(),
        ),
        (
            json!({ "graph_branch": "feature" }),
            "requires a matching graph_root".to_string(),
        ),
        (
            json!({ "graph_branch": "feature" }),
            "omit graph_branch".to_string(),
        ),
    ];

    for (index, (selector, expected)) in cases.into_iter().enumerate() {
        let mut arguments = json!({ "query": "anything" });
        arguments
            .as_object_mut()
            .unwrap()
            .extend(selector.as_object().unwrap().clone());
        let response = call_server(&server, 50 + index as i64, "tokensave_search", arguments).await;
        assert_eq!(response["error"]["code"], -32602, "{response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains(&expected)),
            "expected {expected:?} in {response}"
        );
    }
}

#[tokio::test]
async fn selected_database_open_failure_returns_internal_error() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    foreign.checkpoint().await.unwrap();
    drop(foreign);
    fs::write(
        tokensave::config::get_tokensave_dir(foreign_dir.path()).join("tokensave.db"),
        b"not a sqlite database",
    )
    .unwrap();
    let server = McpServer::new(local, None).await;

    let response = call_server(
        &server,
        58,
        "tokensave_search",
        json!({
            "query": "foreign_only",
            "graph_root": foreign_dir.path().display().to_string()
        }),
    )
    .await;

    assert_eq!(response["error"]["code"], -32603, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("failed to open selected graph")),
        "{response}"
    );
}

#[tokio::test]
async fn selected_schema_mismatches_return_invalid_params() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let server = McpServer::new(local, None).await;

    for (index, version) in [1, latest_version() + 1].into_iter().enumerate() {
        let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
        foreign
            .db()
            .conn()
            .execute(&format!("PRAGMA user_version = {version}"), ())
            .await
            .unwrap();
        foreign.checkpoint().await.unwrap();
        drop(foreign);

        let response = call_server(
            &server,
            59 + index as i64,
            "tokensave_search",
            json!({
                "query": "foreign_only",
                "graph_root": foreign_dir.path().display().to_string()
            }),
        )
        .await;

        assert_eq!(response["error"]["code"], -32602, "{response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("schema version")),
            "{response}"
        );
    }
}

#[tokio::test]
async fn selected_unknown_database_origin_returns_invalid_params() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let server = McpServer::new(local, None).await;
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    foreign
        .db()
        .conn()
        .execute("PRAGMA application_id = 17", ())
        .await
        .unwrap();
    foreign.checkpoint().await.unwrap();
    drop(foreign);
    let db_path = tokensave::config::get_tokensave_dir(foreign_dir.path()).join("tokensave.db");
    let before = fs::read(&db_path).unwrap();

    let response = call_server(
        &server,
        61,
        "tokensave_search",
        json!({
            "query": "foreign_only",
            "graph_root": foreign_dir.path().display().to_string()
        }),
    )
    .await;

    assert_eq!(response["error"]["code"], -32602, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("unrecognized database application ID 17")),
        "{response}"
    );
    assert_eq!(fs::read(&db_path).unwrap(), before);
}

#[tokio::test]
async fn selected_malformed_node_ids_return_invalid_params_before_dispatch() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    foreign.checkpoint().await.unwrap();
    drop(foreign);
    let server = McpServer::new(local, None).await;
    let graph_root = foreign_dir.path().display().to_string();

    for (index, (name, arguments)) in [
        (
            "tokensave_node",
            json!({
                "node_id": "function:short",
                "graph_root": graph_root.clone()
            }),
        ),
        (
            "tokensave_callers_for",
            json!({
                "node_ids": ["function:short"],
                "graph_root": graph_root
            }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let response = call_server(&server, 61 + index as i64, name, arguments).await;
        assert_eq!(response["error"]["code"], -32602, "{response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("malformed node ID")),
            "{response}"
        );
    }
}

#[tokio::test]
async fn selected_empty_node_ids_return_invalid_params_before_dispatch() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    foreign.checkpoint().await.unwrap();
    drop(foreign);
    let server = McpServer::new(local, None).await;
    let graph_root = foreign_dir.path().display().to_string();

    for (index, (name, arguments)) in [
        (
            "tokensave_node",
            json!({
                "node_id": "",
                "graph_root": graph_root.clone()
            }),
        ),
        (
            "tokensave_callers_for",
            json!({
                "node_ids": [""],
                "graph_root": graph_root
            }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let response = call_server(&server, 63 + index as i64, name, arguments).await;
        assert_eq!(response["error"]["code"], -32602, "{response}");
        assert!(
            response["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("malformed node ID")),
            "{response}"
        );
    }
}

#[tokio::test]
async fn graph_scoped_tool_without_selector_preserves_handler_argument_errors() {
    let (_dir, server) = setup_server().await;

    let response = call_server(&server, 59, "tokensave_search", Value::Null).await;

    assert_eq!(response["error"]["code"], -32603, "{response}");
    assert!(
        response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("missing required parameter: query")),
        "{response}"
    );
}

#[tokio::test]
async fn qualified_colliding_id_traversal_isolated_by_root_and_branch() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let first_dir = setup_colliding_project().await;
    let second_dir = setup_colliding_project().await;
    let server = McpServer::new(local, None).await;

    let first_search = call_server(
        &server,
        60,
        "tokensave_search",
        json!({
            "query": "shared_target",
            "format": "json",
            "ids": true,
            "graph_root": first_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    let second_search = call_server(
        &server,
        61,
        "tokensave_search",
        json!({
            "query": "shared_target",
            "format": "json",
            "ids": true,
            "graph_root": second_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    let first_qualified = first_graph_id(&first_search["result"]).unwrap_or_else(|| {
        panic!("selected response contains no qualified node ID: {first_search}")
    });
    let second_qualified = first_graph_id(&second_search["result"]).unwrap_or_else(|| {
        panic!("selected response contains no qualified node ID: {second_search}")
    });
    let raw = raw_graph_id(&first_qualified);

    assert_eq!(raw, raw_graph_id(&second_qualified));
    assert_ne!(first_qualified, second_qualified);
    let structured_ids = response_structured_ids(&first_search);
    assert!(!structured_ids.is_empty(), "{first_search}");
    assert!(
        structured_ids.iter().all(|id| id.starts_with("graph:")),
        "{structured_ids:?}"
    );
    assert!(structured_ids.contains(&first_qualified));

    let follow_up = call_server(
        &server,
        62,
        "tokensave_callers",
        json!({
            "node_id": first_qualified.clone(),
            "graph_root": first_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    assert!(follow_up["error"].is_null(), "{follow_up}");
    assert!(response_text(&follow_up).contains("shared_caller"));
    assert_eq!(follow_up["result"]["_meta"]["tokensave"]["selected"], true);

    let raw_response = call_server(
        &server,
        63,
        "tokensave_node",
        json!({
            "node_id": raw,
            "graph_root": first_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    assert_eq!(raw_response["error"]["code"], -32602, "{raw_response}");
    assert!(
        raw_response["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("graph-qualified")),
        "{raw_response}"
    );

    let wrong_graph = call_server(
        &server,
        64,
        "tokensave_node",
        json!({
            "node_id": first_qualified.clone(),
            "graph_root": second_dir.path().display().to_string(),
            "graph_branch": "main"
        }),
    )
    .await;
    assert_eq!(wrong_graph["error"]["code"], -32602, "{wrong_graph}");
    assert!(
        wrong_graph["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("does not match graph_root or graph_branch")),
        "{wrong_graph}"
    );

    let wrong_branch = call_server(
        &server,
        65,
        "tokensave_node",
        json!({
            "node_id": first_qualified.clone(),
            "graph_root": first_dir.path().display().to_string(),
            "graph_branch": "feature"
        }),
    )
    .await;
    assert_eq!(wrong_branch["error"]["code"], -32602, "{wrong_branch}");
    assert!(
        wrong_branch["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("does not match graph_root or graph_branch")),
        "{wrong_branch}"
    );

    let no_selector = call_server(
        &server,
        66,
        "tokensave_node",
        json!({ "node_id": first_qualified }),
    )
    .await;
    assert_eq!(no_selector["error"]["code"], -32602, "{no_selector}");
    assert!(
        no_selector["error"]["message"]
            .as_str()
            .is_some_and(|message| message.contains("repeat matching graph_root and graph_branch")),
        "{no_selector}"
    );
}

#[tokio::test]
async fn selected_graph_ignores_local_scope_and_local_warnings() {
    let (local_dir, local) = setup_named_project("local_only").await;
    fs::write(
        local_dir.path().join("src").join("main.rs"),
        "fn locally_stale() {}\n",
    )
    .unwrap();
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    drop(foreign);
    let server = McpServer::new(local, Some("path/that/does/not/exist".to_string())).await;

    let selected = call_server(
        &server,
        65,
        "tokensave_search",
        json!({
            "query": "foreign_only",
            "graph_root": foreign_dir.path().display().to_string()
        }),
    )
    .await;
    assert!(selected["error"].is_null(), "{selected}");
    let text = response_text(&selected);
    assert!(text.contains("foreign_only"), "{text}");
    assert!(!text.contains("were edited after the last sync"), "{text}");
    assert!(!text.contains("worktree"), "{text}");
    assert!(!text.contains("tokensave v"), "{text}");
}

#[tokio::test]
async fn selected_warnings_use_canonical_selected_root_remedies() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let (foreign_dir, foreign) = setup_fallback_project("foreign_only").await;
    foreign
        .db()
        .set_metadata("last_sync_at", "1")
        .await
        .unwrap();
    foreign.checkpoint().await.unwrap();
    drop(foreign);
    let server = McpServer::new(local, None).await;
    let canonical_root = reported_root(foreign_dir.path());

    let response = call_server(
        &server,
        66,
        "tokensave_search",
        json!({
            "query": "foreign_only",
            "graph_root": foreign_dir.path().display().to_string()
        }),
    )
    .await;

    assert!(response["error"].is_null(), "{response}");
    let text = response_text(&response);
    // Warnings quote the root as a JSON string, which doubles a Windows
    // path's backslashes.
    let quoted_root = serde_json::to_string(&canonical_root).unwrap();
    assert!(text.contains(&quoted_root), "{text}");
    assert!(
        text.contains("Run Tokensave synchronization from selected project root"),
        "{text}"
    );
    assert!(
        text.contains("Add or refresh selected branch \"feature\""),
        "{text}"
    );
    assert!(!text.contains('`'), "{text}");
    assert!(!text.contains("tokensave sync --path"), "{text}");
    assert!(!text.contains("tokensave branch add"), "{text}");
}

#[tokio::test]
async fn test_index_age_warning_dedup_and_zero_hit_suppression() {
    let (dir, server) = setup_server().await;
    let project = dir.path();

    // Backdate last_sync_at to 2 hours ago
    let two_hours_ago = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 7200;

    let (db, _migrated) =
        Database::open(&tokensave::config::get_tokensave_dir(&project).join("tokensave.db"))
            .await
            .unwrap();
    db.set_metadata("last_sync_at", &two_hours_ago.to_string())
        .await
        .unwrap();
    drop(db);

    // 1. Zero-hit query (unknown symbol): warning must be suppressed from content text,
    // but _meta.freshness must still be present.
    let zero_hit_resp = call_server(
        &server,
        101,
        "tokensave_body",
        json!({ "symbol": "nonexistent_fn_xyz" }),
    )
    .await;
    assert!(zero_hit_resp["error"].is_null());
    let zero_hit_text = response_text(&zero_hit_resp);
    assert!(
        zero_hit_text.contains("No symbol named"),
        "expected not found message: {zero_hit_text}"
    );
    assert!(
        !zero_hit_text.contains("Index last synced"),
        "zero hit query should not have staleness warning prepended: {zero_hit_text}"
    );
    assert_eq!(
        zero_hit_resp["result"]["_meta"]["freshness"]["stale"], true,
        "freshness metadata must flag stale: true"
    );
    assert_eq!(
        zero_hit_resp["result"]["_meta"]["freshness"]["warning_emitted"], false,
        "warning_emitted must be false when suppressed"
    );

    // 2. tokensave_status: diagnostic tool must never receive prepended text warning banner
    let status_resp = call_server(&server, 102, "tokensave_status", json!({})).await;
    assert!(status_resp["error"].is_null());
    let status_text = response_text(&status_resp);
    assert!(
        !status_text.contains("WARNING: Index last synced"),
        "status tool should not have text warning banner prepended: {status_text}"
    );

    // 3. Normal hit query (first emission): text warning must be emitted
    let hit_resp = call_server(
        &server,
        103,
        "tokensave_search",
        json!({ "query": "helper" }),
    )
    .await;
    assert!(hit_resp["error"].is_null());
    let hit_text = response_text(&hit_resp);
    assert!(
        hit_text.contains("WARNING: Index last synced"),
        "first stale hit should include warning banner: {hit_text}"
    );
    assert_eq!(
        hit_resp["result"]["_meta"]["freshness"]["warning_emitted"], true,
        "warning_emitted must be true on first emission"
    );

    // 4. Second call in same session: must be deduplicated (no text warning), but freshness metadata present
    let hit_resp_2 = call_server(
        &server,
        104,
        "tokensave_search",
        json!({ "query": "helper" }),
    )
    .await;
    assert!(hit_resp_2["error"].is_null());
    let hit_text_2 = response_text(&hit_resp_2);
    assert!(
        !hit_text_2.contains("WARNING: Index last synced"),
        "second call should dedup warning banner: {hit_text_2}"
    );
    assert_eq!(
        hit_resp_2["result"]["_meta"]["freshness"]["stale"], true,
        "freshness metadata remains on deduped call"
    );
    assert_eq!(
        hit_resp_2["result"]["_meta"]["freshness"]["warning_emitted"], false,
        "warning_emitted must be false on deduped call"
    );
}

#[tokio::test]
async fn selected_calls_skip_all_accounting_and_preserve_local_schema_charge() {
    let Some(home) = std::env::var_os("TOKENSAVE_SELECTED_ACCOUNTING_HOME") else {
        let home = TempDir::new().unwrap();
        let mut command = ProcessCommand::new(std::env::current_exe().unwrap());
        command
            .args([
                "--exact",
                &qualified_test_name(
                    module_path!(),
                    "selected_calls_skip_all_accounting_and_preserve_local_schema_charge",
                ),
                "--nocapture",
            ])
            .env("TOKENSAVE_SELECTED_ACCOUNTING_HOME", home.path())
            .env("HOME", home.path())
            .env("RUST_TEST_THREADS", "1");
        #[cfg(target_os = "windows")]
        command.env("USERPROFILE", home.path());
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "isolated accounting helper failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    };
    let home = std::path::PathBuf::from(home);
    let (local_dir, local) = setup_named_project("local_only").await;
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    drop(foreign);
    let server = McpServer::new(with_report_savings(local).await, None).await;
    assert!(
        server
            .wait_for_startup_catch_up(std::time::Duration::from_secs(30))
            .await
    );
    let listed = run_server_with_messages(
        Arc::clone(&server),
        vec![jsonrpc_request(json!(70), "tools/list", json!({}))],
    )
    .await;
    assert!(parse_response(&listed[0])["error"].is_null());

    let global = tokensave::global_db::GlobalDb::open().await.unwrap();
    let local_path = local_dir.path().to_string_lossy();
    let foreign_path = foreign_dir.path().to_string_lossy();
    let local_tokens_before = server
        .cg()
        .expect("default project")
        .get_tokens_saved()
        .await
        .unwrap();
    let total_ledger_before = global.sum_savings(None, 0).await.calls;
    let local_ledger_before = global.sum_savings(Some(&local_path), 0).await.calls;
    let foreign_ledger_before = global.sum_savings(Some(&foreign_path), 0).await.calls;
    let monitor_before = monitor_snapshot(&home);
    let accounting_started_before = server.accounting_tasks_started();
    let accounting_pending_before = server.accounting_tasks_pending();
    assert_eq!(accounting_started_before, 0);
    assert_eq!(accounting_pending_before, 0);

    let selected = call_server(
        &server,
        71,
        "tokensave_search",
        json!({
            "query": "foreign_only",
            "graph_root": foreign_dir.path().display().to_string()
        }),
    )
    .await;
    assert!(selected["error"].is_null(), "{selected}");
    assert!(
        !response_text(&selected).contains("tokensave_metrics:"),
        "{selected}"
    );
    assert_eq!(
        server.accounting_tasks_started(),
        accounting_started_before,
        "selected call must not spawn global ledger persistence"
    );
    assert_eq!(
        server.accounting_tasks_pending(),
        accounting_pending_before,
        "selected call must not leave accounting work pending"
    );
    assert_eq!(
        server
            .cg()
            .expect("default project")
            .get_tokens_saved()
            .await
            .unwrap(),
        local_tokens_before
    );
    assert_eq!(global.sum_savings(None, 0).await.calls, total_ledger_before);
    assert_eq!(
        global.sum_savings(Some(&local_path), 0).await.calls,
        local_ledger_before
    );
    assert_eq!(
        global.sum_savings(Some(&foreign_path), 0).await.calls,
        foreign_ledger_before
    );
    assert_eq!(monitor_snapshot(&home), monitor_before);

    let first_local = call_server(
        &server,
        72,
        "tokensave_search",
        json!({ "query": "local_only" }),
    )
    .await;
    let second_local = call_server(
        &server,
        73,
        "tokensave_search",
        json!({ "query": "local_only" }),
    )
    .await;
    assert!(first_local["error"].is_null(), "{first_local}");
    assert!(second_local["error"].is_null(), "{second_local}");
    let first_local_text = serde_json::to_string(&first_local).unwrap();
    let second_local_text = serde_json::to_string(&second_local).unwrap();
    assert!(
        extract_metrics_field(&first_local_text, "after")
            > extract_metrics_field(&second_local_text, "after"),
        "selected call must not consume the local schema charge"
    );
    assert!(
        server
            .wait_for_accounting_idle(std::time::Duration::from_secs(5))
            .await,
        "local ledger persistence did not drain"
    );
    assert!(
        global.sum_savings(None, 0).await.calls > total_ledger_before,
        "later local calls must increase the global ledger total"
    );
    assert!(
        global.sum_savings(Some(&local_path), 0).await.calls > local_ledger_before,
        "later local calls must be recorded in the global ledger"
    );
    assert!(
        monitor_snapshot(&home) != monitor_before,
        "later local calls must be recorded in the monitor"
    );
}

#[tokio::test]
async fn first_selected_call_does_not_consume_local_version_reindex_gate() {
    let (local_dir, local) = setup_named_project("local_only").await;
    let mut config = tokensave::config::load_config(local_dir.path()).unwrap();
    config.last_indexed_version = String::new();
    tokensave::config::save_config(local_dir.path(), &config).unwrap();
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    drop(foreign);
    let server = McpServer::new(local, None).await;

    let selected = call_server(
        &server,
        74,
        "tokensave_search",
        json!({
            "query": "foreign_only",
            "graph_root": foreign_dir.path().display().to_string()
        }),
    )
    .await;
    assert!(selected["error"].is_null(), "{selected}");
    assert!(
        !server.version_reindex_started(),
        "selected call must not start evaluating the local reindex gate"
    );
    assert!(
        !server.version_reindex_done(),
        "selected call must not evaluate the local reindex gate"
    );

    let local = call_server(
        &server,
        75,
        "tokensave_search",
        json!({ "query": "local_only" }),
    )
    .await;
    assert!(local["error"].is_null(), "{local}");
    assert!(
        server
            .wait_for_version_reindex(std::time::Duration::from_secs(30))
            .await,
        "later local call must trigger the version reindex"
    );
    assert_eq!(
        tokensave::config::load_config(local_dir.path())
            .unwrap()
            .last_indexed_version,
        tokensave::host::version()
    );
}

// ---------------------------------------------------------------------------
// 6b. test_tools_call_timings_flag
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_tools_call_timings_flag_off_by_default() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(31),
            "tools/call",
            json!({"name": "tokensave_search", "arguments": {"query": "helper"}}),
        )],
    )
    .await;
    let resp = parse_response(
        responses
            .iter()
            .find(|r| parse_response(r)["id"] == 31)
            .expect("response with id 31"),
    );
    assert!(
        resp["result"]["_meta"]["duration_us"].is_null(),
        "duration_us must NOT be present when timings flag is off — got {}",
        resp["result"]["_meta"]
    );
}

#[tokio::test]
async fn test_tools_call_timings_flag_on_emits_duration_us() {
    let (_dir, server) = setup_server().await;
    server.set_timings_enabled(true);
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(32),
            "tools/call",
            json!({"name": "tokensave_search", "arguments": {"query": "helper"}}),
        )],
    )
    .await;
    let resp = parse_response(
        responses
            .iter()
            .find(|r| parse_response(r)["id"] == 32)
            .expect("response with id 32"),
    );
    let dur = resp["result"]["_meta"]["duration_us"]
        .as_u64()
        .expect("duration_us must be a u64 when timings are enabled");
    // Lower-bound sanity: any real query takes at least a few microseconds.
    // Upper bound is generous so the test isn't flaky on slow CI runners.
    assert!(
        dur < 5_000_000,
        "duration_us should be well under 5 s, got {dur}"
    );
}

// ---------------------------------------------------------------------------
// 7. test_tools_call_status
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_tools_call_status() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(40),
            "tools/call",
            json!({
                "name": "tokensave_status",
                "arguments": {}
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| {
            let v = parse_response(r);
            v["id"] == 40
        })
        .expect("should have a response for id=40");
    let resp = parse_response(resp_str);
    assert!(resp["error"].is_null(), "status should not error");
    let content = resp["result"]["content"].as_array().unwrap();
    let text = content
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    assert!(
        text.contains("node_count") || text.contains("file_count"),
        "status response should contain node_count or file_count, got: {}",
        text
    );
}

// ---------------------------------------------------------------------------
// 7b. test_search_metrics_are_capped_and_net
// ---------------------------------------------------------------------------

/// `tokensave_search` is a `Reference`-policy tool: it returns file/line
/// references, not file content, so an agent would never have read every
/// touched file in full. Before the token-savings fix, `before` charged the
/// full weight of every touched file regardless — here that would be a
/// multi-hundred-line padded file. This asserts the corrected behavior: the
/// baseline is capped near what the response actually delivered, and the
/// reported `saved` is the net `before - after`, not the gross `before`.
#[tokio::test]
async fn test_search_metrics_are_capped_and_net() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    let padded_source = format!(
        "fn main() {{ let x = helper(); }}\n{}\nfn helper() -> i32 {{ 42 }}\n",
        "// padding line to inflate file size\n".repeat(500)
    );
    fs::write(project.join("src").join("main.rs"), &padded_source).unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let server = McpServer::new(with_report_savings(cg).await, None).await;

    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(70),
            "tools/call",
            json!({
                "name": "tokensave_search",
                "arguments": { "query": "helper" }
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 70)
        .expect("should have a response for id=70");
    let resp = parse_response(resp_str);
    assert!(resp["error"].is_null(), "search should not error");
    let content = resp["result"]["content"].as_array().unwrap();
    let text = content
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("");

    let metrics_line = text
        .lines()
        .find(|l| l.starts_with("tokensave_metrics:"))
        .unwrap_or_else(|| panic!("no tokensave_metrics line in response: {text}"));
    assert!(
        metrics_line.contains(" saved="),
        "metrics line should report net savings via saved=, got: {metrics_line}"
    );

    let field = |key: &str| -> u64 {
        metrics_line
            .split_whitespace()
            .find_map(|tok| tok.strip_prefix(&format!("{key}=")))
            .unwrap_or_else(|| panic!("no {key}= field in: {metrics_line}"))
            .parse()
            .unwrap_or_else(|e| panic!("{key}= field not a u64 in {metrics_line}: {e}"))
    };
    let before = field("before");
    let after = field("after");
    let saved = field("saved");

    assert_eq!(
        saved,
        before.saturating_sub(after),
        "saved must be the net before - after, not the gross before"
    );
    // The padded file alone is ~500 lines (~3000+ tokens at 4 chars/token);
    // a search response capped to a small multiple of what it returned must
    // stay far below that raw file weight.
    assert!(
        before < 2_000,
        "reference-tool baseline should be capped near the response size \
         instead of charging the full padded file, got before={before}"
    );
}

// ---------------------------------------------------------------------------
// 7c. test_schema_overhead_survives_a_failed_first_call
// ---------------------------------------------------------------------------

/// Schema overhead (the approximate cost of the `tools/list` payload) is
/// meant to be charged exactly once per session, into `after` on the first
/// *successful* `tools/call` once `tools/list` has actually been served.
/// Before the "gate on `prev_tool_calls == 0`" bug was fixed, a failing
/// first call silently burned the "first call" slot and no call that
/// session ever got charged the schema overhead. Before the "charge
/// regardless of whether `tools/list` ran" bug was fixed, the charge would
/// have landed even without the `tools/list` call this test sends first.
/// This drives `tools/list`, then an unknown-tool call (which errors),
/// then two identical successful calls, and asserts the first success's
/// `after` is strictly greater than the second's — the only possible
/// source of that gap is the one-time schema charge landing on the first
/// success rather than being lost to the earlier error or never accrued at
/// all.
#[tokio::test]
async fn test_schema_overhead_survives_a_failed_first_call() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    let padded_source = format!(
        "fn main() {{ let x = helper(); }}\n{}\nfn helper() -> i32 {{ 42 }}\n",
        "// padding line to inflate file size\n".repeat(500)
    );
    fs::write(project.join("src").join("main.rs"), &padded_source).unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let server = McpServer::new(with_report_savings(cg).await, None).await;

    let search_call = || {
        jsonrpc_request(
            json!(72),
            "tools/call",
            json!({
                "name": "tokensave_search",
                "arguments": { "query": "helper" }
            }),
        )
    };

    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_request(json!(70), "tools/list", json!({})),
            jsonrpc_request(
                json!(71),
                "tools/call",
                json!({
                    "name": "tokensave_bogus_unknown_tool_xyz",
                    "arguments": {}
                }),
            ),
            search_call(),
            search_call(),
        ],
    )
    .await;

    let err_resp = parse_response(
        responses
            .iter()
            .find(|r| parse_response(r)["id"] == 71)
            .expect("should have a response for id=71"),
    );
    assert!(
        !err_resp["error"].is_null(),
        "unknown tool name must produce a dispatch error"
    );

    // Both successful calls share id=72 (duplicated on purpose to drive two
    // identical dispatches); pull each occurrence out in order.
    let success_ids: Vec<&String> = responses
        .iter()
        .filter(|r| parse_response(r)["id"] == 72)
        .collect();
    assert_eq!(
        success_ids.len(),
        2,
        "expected two responses for the two identical search calls"
    );
    let extract_after = |resp_str: &str| -> u64 {
        let resp = parse_response(resp_str);
        assert!(resp["error"].is_null(), "search should not error");
        let content = resp["result"]["content"].as_array().unwrap();
        let text = content
            .iter()
            .filter_map(|c| c["text"].as_str())
            .collect::<Vec<_>>()
            .join("");
        let metrics_line = text
            .lines()
            .find(|l| l.starts_with("tokensave_metrics:"))
            .unwrap_or_else(|| panic!("no tokensave_metrics line in response: {text}"));
        metrics_line
            .split_whitespace()
            .find_map(|tok| tok.strip_prefix("after="))
            .unwrap_or_else(|| panic!("no after= field in: {metrics_line}"))
            .parse()
            .unwrap_or_else(|e| panic!("after= field not a u64 in {metrics_line}: {e}"))
    };

    let after_first_success = extract_after(success_ids[0]);
    let after_second_success = extract_after(success_ids[1]);

    assert!(
        after_first_success > after_second_success,
        "the first successful call (preceded by a failed dispatch) should still \
         carry the one-time schema overhead: after_first={after_first_success} \
         after_second={after_second_success}"
    );
}

// ---------------------------------------------------------------------------
// 7d. baseline policy tracks what a tool actually delivered, not its name
// ---------------------------------------------------------------------------

fn extract_metrics_field(resp_str: &str, key: &str) -> u64 {
    let resp = parse_response(resp_str);
    assert!(resp["error"].is_null(), "call should not error: {resp}");
    let content = resp["result"]["content"].as_array().unwrap();
    let text = content
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    let metrics_line = text
        .lines()
        .find(|l| l.starts_with("tokensave_metrics:"))
        .unwrap_or_else(|| panic!("no tokensave_metrics line in response: {text}"));
    metrics_line
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix(&format!("{key}=")))
        .unwrap_or_else(|| panic!("no {key}= field in: {metrics_line}"))
        .parse()
        .unwrap_or_else(|e| panic!("{key}= field not a u64 in {metrics_line}: {e}"))
}

/// A genuine, uncached `mode=full` read of a large file must not have its
/// baseline shrunk by the reference cap — the JSON-wrapped response is
/// always at least as large as the source it carries, so `before` should
/// land at (or above) the file's raw weight, not some small multiple of a
/// tiny response. Guards the invariant `accounting::baseline_policy` relies
/// on to classify every tool as `Reference` and still charge full weight
/// for a real full-file delivery.
#[tokio::test]
async fn test_uncached_full_read_baseline_matches_file_weight() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    let padded_source = format!(
        "fn main() {{ let x = helper(); }}\n{}\nfn helper() -> i32 {{ 42 }}\n",
        "// padding line to inflate file size\n".repeat(500)
    );
    fs::write(project.join("src").join("main.rs"), &padded_source).unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let server = McpServer::new(with_report_savings(cg).await, None).await;

    let file_tokens = (padded_source.len() / 4) as u64;

    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(80),
            "tools/call",
            json!({
                "name": "tokensave_read",
                "arguments": { "file": "src/main.rs", "mode": "full" }
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 80)
        .expect("should have a response for id=80");
    let before = extract_metrics_field(resp_str, "before");

    assert!(
        before >= file_tokens,
        "an uncached full-file read must not be capped below the file's raw \
         weight: before={before} file_tokens={file_tokens}"
    );
}

/// A re-read that echoes back a matching `if_digest` returns a small
/// `{"unchanged": ...}` stub, not the file content — its baseline must be
/// capped near that stub, not the full file. Before the fix, `tokensave_read`
/// was unconditionally classified `FullFile`, so a stub read of a large file
/// claimed the entire file as "saved" for a response that carried none of it.
#[tokio::test]
async fn test_cached_read_baseline_is_capped_not_full_file() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    let padded_source = format!(
        "fn main() {{ let x = helper(); }}\n{}\nfn helper() -> i32 {{ 42 }}\n",
        "// padding line to inflate file size\n".repeat(500)
    );
    fs::write(project.join("src").join("main.rs"), &padded_source).unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let digest = {
        let first = tokensave::mcp::handle_tool_call(
            &cg,
            "tokensave_read",
            json!({ "file": "src/main.rs", "mode": "full" }),
            None,
            None,
        )
        .await
        .unwrap();
        // Text format: the file exceeds the response cap, and a truncated
        // JSON payload would not parse, but the header always survives.
        first.value["content"][0]["text"]
            .as_str()
            .unwrap()
            .lines()
            .find_map(|l| l.strip_prefix("digest: "))
            .unwrap()
            .to_string()
    };
    let server = McpServer::new(with_report_savings(cg).await, None).await;

    let file_tokens = (padded_source.len() / 4) as u64;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(82),
            "tools/call",
            json!({
                "name": "tokensave_read",
                "arguments": {
                    "file": "src/main.rs",
                    "mode": "full",
                    "format": "json",
                    "if_digest": digest
                }
            }),
        )],
    )
    .await;

    let second_resp = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 82)
        .expect("should have a response for id=82");
    let text = {
        let resp = parse_response(second_resp);
        resp["result"]["content"].as_array().unwrap()[0]["text"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert!(
        text.contains("\"unchanged\""),
        "a read with a matching if_digest should be an unchanged stub, got: {text}"
    );

    let before = extract_metrics_field(second_resp, "before");
    assert!(
        before < file_tokens / 4,
        "a stub must not claim the full file's weight as its \
         baseline: before={before} file_tokens={file_tokens}"
    );
}

/// Repeated reads through the server always return the body: the server no
/// longer decides on its own that the client still holds it (#650). The
/// deprecated `force` flag is still accepted (#556).
#[tokio::test]
async fn test_repeated_read_returns_body_and_force_still_accepted() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    let source = "fn main() { let x = helper(); }\nfn helper() -> i32 { 42 }\n";
    fs::write(project.join("src").join("main.rs"), source).unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let server = McpServer::new(cg, None).await;

    let read_call = |id: i64, force: bool| {
        jsonrpc_request(
            json!(id),
            "tools/call",
            json!({
                "name": "tokensave_read",
                "arguments": {
                    "file": "src/main.rs",
                    "mode": "full",
                    "force": force
                }
            }),
        )
    };

    let responses = run_server_with_messages(
        server,
        vec![
            read_call(91, false),
            read_call(92, false),
            read_call(93, true),
        ],
    )
    .await;

    for id in [91, 92, 93] {
        let resp = responses
            .iter()
            .find(|r| parse_response(r)["id"] == id)
            .unwrap_or_else(|| panic!("should have a response for id={id}"));
        let text = {
            let resp = parse_response(resp);
            resp["result"]["content"].as_array().unwrap()[0]["text"]
                .as_str()
                .unwrap()
                .to_string()
        };
        assert!(
            text.contains("fn helper"),
            "read {id} must return the body, got: {text}"
        );
        assert!(
            !text.contains("unchanged"),
            "read {id} must not return an unchanged stub, got: {text}"
        );
    }
}

// ---------------------------------------------------------------------------
// 7e. schema overhead only accrues once tools/list is actually served
// ---------------------------------------------------------------------------

/// A client that never calls `tools/list` and instead invokes a known tool
/// name directly should never be charged for the schema payload it never
/// received. Compares a session with no `tools/list` call against the
/// existing schema-overhead behavior via `schema_overhead_tokens` directly.
#[tokio::test]
async fn test_schema_overhead_not_charged_without_tools_list() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    let padded_source = format!(
        "fn main() {{ let x = helper(); }}\n{}\nfn helper() -> i32 {{ 42 }}\n",
        "// padding line to inflate file size\n".repeat(500)
    );
    fs::write(project.join("src").join("main.rs"), &padded_source).unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let server = McpServer::new(with_report_savings(cg).await, None).await;

    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(90),
            "tools/call",
            json!({
                "name": "tokensave_search",
                "arguments": { "query": "helper" }
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 90)
        .expect("should have a response for id=90");
    let after = extract_metrics_field(resp_str, "after");

    // Without a preceding tools/list, `after` should be small — just the
    // response, request overhead, and metrics line, with no ~85-tool schema
    // payload folded in. A generous upper bound keeps this robust to minor
    // response wording changes while still catching a schema charge, which
    // would add several thousand tokens.
    assert!(
        after < 500,
        "after should not include schema overhead when tools/list was never \
         called: after={after}"
    );
}

/// Once `tools/list` has actually run, the next accounted call should carry
/// the one-time schema overhead — mirroring (but now correctly gated on) the
/// prior "first call" behavior.
#[tokio::test]
async fn test_schema_overhead_charged_after_tools_list_call() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    let padded_source = format!(
        "fn main() {{ let x = helper(); }}\n{}\nfn helper() -> i32 {{ 42 }}\n",
        "// padding line to inflate file size\n".repeat(500)
    );
    fs::write(project.join("src").join("main.rs"), &padded_source).unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let server = McpServer::new(with_report_savings(cg).await, None).await;

    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_request(json!(91), "tools/list", json!({})),
            jsonrpc_request(
                json!(92),
                "tools/call",
                json!({
                    "name": "tokensave_search",
                    "arguments": { "query": "helper" }
                }),
            ),
        ],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 92)
        .expect("should have a response for id=92");
    let after = extract_metrics_field(resp_str, "after");

    // With tools/list served first, the schema payload (~85 tool
    // definitions) should be folded into `after`, pushing it well past the
    // no-tools/list baseline asserted in the sibling test above.
    assert!(
        after > 500,
        "after should include schema overhead once tools/list has been \
         served: after={after}"
    );
}

/// `tokensave_status` never touches a file (`touched_files` is always
/// empty), so its `before` is always `0` — the case where the metrics line
/// is never appended to the response at all. Guards the invariant that a
/// `before == 0` response never carries a `tokensave_metrics` line, since
/// `after`'s token count (and what gets persisted to the ledger) is only
/// honest when it matches exactly what the response contains.
#[tokio::test]
async fn test_zero_before_call_never_gets_a_metrics_line() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("main.rs"),
        "fn main() { let x = helper(); }\nfn helper() -> i32 { 42 }\n",
    )
    .unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    // Reporting on, so the absent line is down to `before == 0` alone.
    let server = McpServer::new(with_report_savings(cg).await, None).await;

    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(93),
            "tools/call",
            json!({
                "name": "tokensave_status",
                "arguments": {}
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 93)
        .expect("should have a response for id=93");
    let resp = parse_response(resp_str);
    assert!(resp["error"].is_null(), "status should not error");
    let content = resp["result"]["content"].as_array().unwrap();
    let text = content
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    assert!(
        !text.contains("tokensave_metrics:"),
        "a before=0 call must not carry a metrics line: {text}"
    );
}

/// A single call whose `after` dwarfs its `before` — the one that absorbs
/// the one-time schema charge — must not silently discard the excess.
/// Before the fix, every call added its own saturating `before - after`
/// straight to the persisted counter, so the schema charge was mostly lost
/// on the one call that happened to carry it, and every later call's
/// savings were credited in full regardless. This drives `tools/list`, a
/// `tokensave_status` call (whose `before` is always `0`, so it absorbs the
/// whole schema charge as debt), then a few real `tokensave_search` calls
/// whose own `before` is comfortably smaller than that debt, and asserts
/// the persisted `approx_tokens_saved` stays flat while those calls'
/// displayed `saved=` figures are individually positive — proof the surplus
/// is paying down debt rather than being credited on top of it.
#[tokio::test]
async fn test_schema_debt_is_paid_down_not_discarded() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    let padded_source = format!(
        "fn main() {{ let x = helper(); }}\n{}\nfn helper() -> i32 {{ 42 }}\n",
        "// padding line to inflate file size\n".repeat(500)
    );
    fs::write(project.join("src").join("main.rs"), &padded_source).unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();
    let server = McpServer::new(with_report_savings(cg).await, None).await;

    let status_call = |id: i64| {
        jsonrpc_request(
            json!(id),
            "tools/call",
            json!({ "name": "tokensave_status", "arguments": {} }),
        )
    };
    let search_call = |id: i64| {
        jsonrpc_request(
            json!(id),
            "tools/call",
            json!({
                "name": "tokensave_search",
                "arguments": { "query": "helper" }
            }),
        )
    };

    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_request(json!(100), "tools/list", json!({})),
            status_call(101), // absorbs the schema charge as debt (before=0)
            search_call(102),
            search_call(103),
            search_call(104),
            status_call(199), // read the persisted counter afterward
        ],
    )
    .await;

    let approx_tokens_saved = |id: i64| -> u64 {
        let resp_str = responses
            .iter()
            .find(|r| parse_response(r)["id"] == id)
            .unwrap_or_else(|| panic!("should have a response for id={id}"));
        let resp = parse_response(resp_str);
        assert!(resp["error"].is_null(), "status should not error");
        let content = resp["result"]["content"].as_array().unwrap();
        let text = content
            .iter()
            .filter_map(|c| c["text"].as_str())
            .find(|t| t.contains("approx_tokens_saved"))
            .unwrap_or_else(|| panic!("no status JSON in response: {resp}"));
        let status: Value = serde_json::from_str(text).unwrap();
        status["server"]["approx_tokens_saved"].as_u64().unwrap()
    };

    let baseline = approx_tokens_saved(101);
    let after_searches = approx_tokens_saved(199);

    let mut sum_displayed_saved = 0u64;
    for id in [102, 103, 104] {
        let resp_str = responses
            .iter()
            .find(|r| parse_response(r)["id"] == id)
            .unwrap_or_else(|| panic!("should have a response for id={id}"));
        sum_displayed_saved += extract_metrics_field(resp_str, "saved");
    }

    assert!(
        sum_displayed_saved > 0,
        "the search calls should each report positive per-call savings"
    );
    assert_eq!(
        after_searches, baseline,
        "the persisted counter must not move while debt from the schema \
         charge is still being paid down, even though the calls in between \
         individually displayed saved={sum_displayed_saved} tokens: \
         baseline={baseline} after_searches={after_searches}"
    );
}

// ---------------------------------------------------------------------------
// 8. test_tools_call_missing_params
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_tools_call_missing_params() {
    let (_dir, server) = setup_server().await;
    // Send tools/call with no params at all.
    let responses = run_server_with_messages(
        server,
        vec![serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": 50,
            "method": "tools/call"
        }))
        .unwrap()],
    )
    .await;

    assert!(!responses.is_empty());
    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 50);
    assert!(resp["error"].is_object(), "should have an error");
    assert_eq!(
        resp["error"]["code"], -32602,
        "should be InvalidParams error"
    );
    assert!(
        resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("missing params"),
        "error message should mention missing params"
    );
}

// ---------------------------------------------------------------------------
// 9. test_tools_call_missing_name
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_tools_call_missing_name() {
    let (_dir, server) = setup_server().await;
    // Send tools/call with params but no "name" key.
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(60),
            "tools/call",
            json!({
                "arguments": { "query": "test" }
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| {
            let v = parse_response(r);
            v["id"] == 60
        })
        .expect("should have a response for id=60");
    let resp = parse_response(resp_str);
    assert!(resp["error"].is_object(), "should have an error");
    assert_eq!(
        resp["error"]["code"], -32602,
        "should be InvalidParams error"
    );
    assert!(
        resp["error"]["message"]
            .as_str()
            .unwrap()
            .contains("missing 'name'"),
        "error message should mention missing name"
    );
}

// ---------------------------------------------------------------------------
// 10. test_unknown_method
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_unknown_method() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(70), "some/unknown/method", json!({}))],
    )
    .await;

    assert!(!responses.is_empty());
    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 70);
    assert!(resp["error"].is_object(), "should have an error");
    assert_eq!(
        resp["error"]["code"], -32601,
        "should be MethodNotFound error"
    );
}

// ---------------------------------------------------------------------------
// 11. test_malformed_json
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_malformed_json() {
    let (_dir, server) = setup_server().await;
    // Send invalid JSON, then a valid ping to verify server continues.
    let responses = run_server_with_messages(
        server,
        vec![
            "this is not json {{{".to_string(),
            jsonrpc_request(json!(80), "ping", json!({})),
        ],
    )
    .await;

    // Should have at least 2 responses: parse error + ping response.
    assert!(
        responses.len() >= 2,
        "should have at least 2 responses (parse error + ping), got {}",
        responses.len()
    );

    // First response should be a parse error.
    let error_resp = parse_response(&responses[0]);
    assert!(
        error_resp["error"].is_object(),
        "first response should be an error"
    );
    assert_eq!(
        error_resp["error"]["code"], -32700,
        "should be ParseError (-32700)"
    );

    // Second (or later) should be the ping response.
    let ping_resp = responses
        .iter()
        .find(|r| {
            let v = parse_response(r);
            v["id"] == 80
        })
        .expect("should have a ping response after malformed JSON");
    let ping = parse_response(ping_resp);
    assert!(
        ping["error"].is_null(),
        "ping after malformed JSON should succeed"
    );
}

// ---------------------------------------------------------------------------
// 12. test_blank_lines_skipped
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_blank_lines_skipped() {
    let (_dir, server) = setup_server().await;
    // Send blank/whitespace lines, then a ping.
    let responses = run_server_with_messages(
        server,
        vec![
            "".to_string(),
            "   ".to_string(),
            "\t".to_string(),
            jsonrpc_request(json!(90), "ping", json!({})),
        ],
    )
    .await;

    // Only the ping response should come through.
    let ping_responses: Vec<&String> = responses
        .iter()
        .filter(|r| {
            let v: Value = serde_json::from_str(r).unwrap_or(json!(null));
            v["id"] == 90
        })
        .collect();
    assert_eq!(
        ping_responses.len(),
        1,
        "should get exactly 1 response (ping only), got {}",
        responses.len()
    );
}

// ---------------------------------------------------------------------------
// 13. test_multiple_tool_calls
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_multiple_tool_calls() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_request(json!(100), "initialize", json!({})),
            jsonrpc_request(json!(101), "ping", json!({})),
            jsonrpc_request(json!(102), "tools/list", json!({})),
            jsonrpc_request(
                json!(103),
                "tools/call",
                json!({
                    "name": "tokensave_search",
                    "arguments": { "query": "main" }
                }),
            ),
        ],
    )
    .await;

    // Collect response IDs (filtering out notifications which have no "id" or null id).
    let response_ids: Vec<i64> = responses
        .iter()
        .filter_map(|r| {
            let v = parse_response(r);
            v["id"].as_i64()
        })
        .collect();

    assert!(
        response_ids.contains(&100),
        "should have response for id=100 (initialize)"
    );
    assert!(
        response_ids.contains(&101),
        "should have response for id=101 (ping)"
    );
    assert!(
        response_ids.contains(&102),
        "should have response for id=102 (tools/list)"
    );
    assert!(
        response_ids.contains(&103),
        "should have response for id=103 (tools/call)"
    );
}

// ---------------------------------------------------------------------------
// 14. test_server_stats_initial
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_server_stats_initial() {
    let (_dir, server) = setup_server().await;
    let stats = server.server_stats_json().await;
    assert!(stats["uptime_secs"].is_number(), "should have uptime_secs");
    assert_eq!(
        stats["total_requests"], 0,
        "initial total_requests should be 0"
    );
    assert_eq!(stats["tool_calls"], 0, "initial tool_calls should be 0");
    assert_eq!(stats["errors"], 0, "initial errors should be 0");
}

// ---------------------------------------------------------------------------
// 15. test_server_stats_after_run (indirect via tokensave_status response)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_server_stats_after_run() {
    let (_dir, server) = setup_server().await;
    // Send several requests then a tokensave_status to check stats are embedded.
    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_request(json!(200), "initialize", json!({})),
            jsonrpc_request(json!(201), "ping", json!({})),
            jsonrpc_request(
                json!(202),
                "tools/call",
                json!({
                    "name": "tokensave_status",
                    "arguments": {}
                }),
            ),
        ],
    )
    .await;

    let status_resp_str = responses
        .iter()
        .find(|r| {
            let v = parse_response(r);
            v["id"] == 202
        })
        .expect("should have a response for id=202");
    let resp = parse_response(status_resp_str);
    assert!(resp["error"].is_null(), "status should not error");
    let content = resp["result"]["content"].as_array().unwrap();
    let text = content
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    // The server stats should be embedded in the status response and reflect
    // that requests have been processed.
    assert!(
        text.contains("server") || text.contains("total_requests") || text.contains("tool_calls"),
        "status response should contain server stats, got: {}",
        text
    );
}

// ---------------------------------------------------------------------------
// 16. test_error_tracking
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_error_tracking() {
    let (_dir, server) = setup_server().await;
    // Send an unknown method (which produces an error), then check status.
    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_request(json!(300), "unknown/method", json!({})),
            jsonrpc_request(
                json!(301),
                "tools/call",
                json!({
                    "name": "tokensave_status",
                    "arguments": {}
                }),
            ),
        ],
    )
    .await;

    // Verify the unknown method produced an error.
    let error_resp_str = responses
        .iter()
        .find(|r| {
            let v = parse_response(r);
            v["id"] == 300
        })
        .expect("should have a response for id=300");
    let error_resp = parse_response(error_resp_str);
    assert!(
        error_resp["error"].is_object(),
        "unknown method should produce error"
    );

    // Check status to verify errors count increased.
    let status_resp_str = responses
        .iter()
        .find(|r| {
            let v = parse_response(r);
            v["id"] == 301
        })
        .expect("should have a response for id=301");
    let status_resp = parse_response(status_resp_str);
    assert!(status_resp["error"].is_null(), "status should not error");
    let content = status_resp["result"]["content"].as_array().unwrap();
    let text = content
        .iter()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("");
    // Parse the server stats from the status text to verify errors > 0.
    assert!(
        text.contains("\"errors\"") || text.contains("errors"),
        "status should contain errors field, got: {}",
        text
    );
    // The error count should be at least 1 (from the unknown method).
    // The server stats JSON is embedded in the text; try to find it.
    if let Some(server_start) = text.find("\"server\"") {
        let server_section = &text[server_start..];
        assert!(
            server_section.contains("\"errors\": 1") || server_section.contains("\"errors\":1"),
            "errors should be at least 1 after sending unknown method, section: {}",
            server_section
        );
    }
}

// ---------------------------------------------------------------------------
// 17. test_initialize_has_resources_capability
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_initialize_has_resources_capability() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(1), "initialize", json!({}))],
    )
    .await;

    let resp = parse_response(&responses[0]);
    assert!(
        resp["result"]["capabilities"]["resources"].is_object(),
        "initialize should advertise resources capability"
    );
}

// ---------------------------------------------------------------------------
// 18. test_initialize_has_instructions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_initialize_has_instructions() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(1), "initialize", json!({}))],
    )
    .await;

    let resp = parse_response(&responses[0]);
    let instructions = resp["result"]["instructions"]
        .as_str()
        .expect("initialize should have instructions string");
    assert!(
        instructions.contains("tokensave_context"),
        "instructions should mention tokensave_context"
    );
}

// ---------------------------------------------------------------------------
// 19. test_resources_list
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_resources_list() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(400), "resources/list", json!({}))],
    )
    .await;

    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 400);
    assert!(resp["error"].is_null(), "resources/list should not error");
    let resources = resp["result"]["resources"]
        .as_array()
        .expect("should have resources array");
    assert_eq!(resources.len(), 5, "should expose 5 resources");

    let uris: Vec<&str> = resources.iter().filter_map(|r| r["uri"].as_str()).collect();
    assert!(
        uris.contains(&"tokensave://status"),
        "should have status resource"
    );
    assert!(
        uris.contains(&"tokensave://files"),
        "should have files resource"
    );
    assert!(
        uris.contains(&"tokensave://overview"),
        "should have overview resource"
    );
    assert!(
        uris.contains(&"tokensave://branches"),
        "should have branches resource"
    );
    assert!(
        uris.contains(&"tokensave://schema"),
        "should have schema resource"
    );

    // All resources should have name, description, and mimeType.
    for resource in resources {
        assert!(resource["name"].is_string(), "resource should have name");
        assert!(
            resource["description"].is_string(),
            "resource should have description"
        );
        assert!(
            resource["mimeType"].is_string(),
            "resource should have mimeType"
        );
    }
}

// ---------------------------------------------------------------------------
// 19a. test_resources_templates_list
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_resources_templates_list() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(405),
            "resources/templates/list",
            json!({}),
        )],
    )
    .await;

    let resp = parse_response(&responses[0]);
    assert_eq!(resp["id"], 405);
    assert!(
        resp["error"].is_null(),
        "resources/templates/list should not error"
    );
    let templates = resp["result"]["resourceTemplates"]
        .as_array()
        .expect("should have resourceTemplates array");
    assert!(templates.is_empty(), "TokenSave exposes no URI templates");
}

// ---------------------------------------------------------------------------
// 20. test_resources_read_status
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_resources_read_status() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(410),
            "resources/read",
            json!({
                "uri": "tokensave://status"
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 410)
        .expect("should have response for id=410");
    let resp = parse_response(resp_str);
    assert!(
        resp["error"].is_null(),
        "resources/read status should not error"
    );

    let contents = resp["result"]["contents"]
        .as_array()
        .expect("should have contents array");
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0]["uri"], "tokensave://status");
    assert_eq!(contents[0]["mimeType"], "application/json");

    let text = contents[0]["text"].as_str().unwrap();
    assert!(
        text.contains("node_count"),
        "status resource should contain node_count"
    );
    assert!(
        text.contains("file_count"),
        "status resource should contain file_count"
    );
}

// ---------------------------------------------------------------------------
// 21. test_resources_read_files
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_resources_read_files() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(420),
            "resources/read",
            json!({
                "uri": "tokensave://files"
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 420)
        .expect("should have response for id=420");
    let resp = parse_response(resp_str);
    assert!(
        resp["error"].is_null(),
        "resources/read files should not error"
    );

    let contents = resp["result"]["contents"]
        .as_array()
        .expect("should have contents array");
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0]["uri"], "tokensave://files");
    assert_eq!(contents[0]["mimeType"], "text/plain");

    let text = contents[0]["text"].as_str().unwrap();
    assert!(
        text.contains("indexed files"),
        "files resource should contain file count summary"
    );
    assert!(
        text.contains("main.rs"),
        "files resource should list main.rs"
    );
}

// ---------------------------------------------------------------------------
// 22. test_resources_read_overview
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_resources_read_overview() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(430),
            "resources/read",
            json!({
                "uri": "tokensave://overview"
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 430)
        .expect("should have response for id=430");
    let resp = parse_response(resp_str);
    assert!(
        resp["error"].is_null(),
        "resources/read overview should not error"
    );

    let contents = resp["result"]["contents"]
        .as_array()
        .expect("should have contents array");
    assert_eq!(contents.len(), 1);
    assert_eq!(contents[0]["uri"], "tokensave://overview");
    assert_eq!(contents[0]["mimeType"], "text/plain");

    let text = contents[0]["text"].as_str().unwrap();
    assert!(
        text.contains("Project:"),
        "overview should start with Project:"
    );
    assert!(
        text.contains("Graph:"),
        "overview should contain Graph summary"
    );
    assert!(text.contains("nodes"), "overview should mention nodes");
}

// ---------------------------------------------------------------------------
// 23. test_resources_read_unknown_uri
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_resources_read_unknown_uri() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(440),
            "resources/read",
            json!({
                "uri": "tokensave://nonexistent"
            }),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 440)
        .expect("should have response for id=440");
    let resp = parse_response(resp_str);
    assert!(
        resp["error"].is_object(),
        "unknown URI should produce error"
    );
    assert_eq!(
        resp["error"]["code"], -32602,
        "should be InvalidParams error"
    );
}

// ---------------------------------------------------------------------------
// 24. test_resources_read_missing_uri
// ---------------------------------------------------------------------------

#[tokio::test]
async fn test_resources_read_missing_uri() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(450), "resources/read", json!({}))],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 450)
        .expect("should have response for id=450");
    let resp = parse_response(resp_str);
    assert!(
        resp["error"].is_object(),
        "missing URI should produce error"
    );
    assert_eq!(
        resp["error"]["code"], -32602,
        "should be InvalidParams error"
    );
}

// ---------------------------------------------------------------------------
// Regression: logging/setLevel must be handled (not return MethodNotFound)
// ---------------------------------------------------------------------------

/// The MCP client sends `logging/setLevel` immediately after initialisation
/// whenever the server advertises the `logging` capability. Before the fix the
/// server returned -32601 (MethodNotFound), which Claude Code logged as an
/// error on every session start.
#[tokio::test]
async fn test_logging_set_level_returns_success() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(
            json!(500),
            "logging/setLevel",
            json!({"level": "info"}),
        )],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 500)
        .expect("should have response for id=500");
    let resp = parse_response(resp_str);
    assert!(
        resp["error"].is_null(),
        "logging/setLevel must not return an error, got: {resp}"
    );
    assert!(
        resp["result"].is_object(),
        "logging/setLevel must return an object result"
    );
}

/// Verify every log level accepted by RFC 5424 is handled without error.
#[tokio::test]
async fn test_logging_set_level_all_levels() {
    let levels = [
        "debug",
        "info",
        "notice",
        "warning",
        "error",
        "critical",
        "alert",
        "emergency",
    ];
    for (idx, level) in levels.iter().enumerate() {
        let id = json!(600 + idx as u64);
        let (_dir, server) = setup_server().await;
        let responses = run_server_with_messages(
            server,
            vec![jsonrpc_request(
                id.clone(),
                "logging/setLevel",
                json!({"level": level}),
            )],
        )
        .await;
        let resp_str = responses
            .iter()
            .find(|r| parse_response(r)["id"] == id)
            .unwrap_or_else(|| panic!("no response for level={level}"));
        let resp = parse_response(resp_str);
        assert!(
            resp["error"].is_null(),
            "logging/setLevel with level={level} must not error, got: {resp}"
        );
    }
}

/// `logging/setLevel` mid-session must not disrupt subsequent tool calls.
#[tokio::test]
async fn test_logging_set_level_does_not_break_session() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![
            jsonrpc_request(json!(700), "logging/setLevel", json!({"level": "warning"})),
            jsonrpc_request(json!(701), "ping", json!({})),
        ],
    )
    .await;

    let set_level = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 700)
        .expect("missing response for logging/setLevel");
    assert!(
        parse_response(set_level)["error"].is_null(),
        "logging/setLevel should succeed"
    );

    let ping = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 701)
        .expect("missing response for ping after logging/setLevel");
    assert!(
        parse_response(ping)["result"].is_object(),
        "ping after setLevel should succeed"
    );
}

/// The `initialize` response must advertise the `logging` capability so that
/// clients know they may send `logging/setLevel`.
#[tokio::test]
async fn test_initialize_advertises_logging_capability() {
    let (_dir, server) = setup_server().await;
    let responses = run_server_with_messages(
        server,
        vec![jsonrpc_request(json!(800), "initialize", json!({}))],
    )
    .await;

    let resp_str = responses
        .iter()
        .find(|r| parse_response(r)["id"] == 800)
        .expect("missing initialize response");
    let resp = parse_response(resp_str);
    assert!(
        resp["result"]["capabilities"]["logging"].is_object(),
        "initialize must advertise logging capability, got: {resp}"
    );
}

// ---------------------------------------------------------------------------
// Version-aware forced reindex on first tool call (#v11)
// ---------------------------------------------------------------------------

/// A pre-7.0 project carries an empty `last_indexed_version`. The first
/// `tools/call` must trigger a background forced reindex that, on completion,
/// advances the marker in the persisted project config to the running version.
#[tokio::test]
async fn test_first_tool_call_backfills_last_indexed_version() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("main.rs"),
        "fn main() { let x = helper(); }\nfn helper() -> i32 { 42 }\n",
    )
    .unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();

    // `index_all` now stamps the marker (#320), so reset it to reproduce the
    // pre-7.0 state that this backfill path exists to handle.
    let mut seed = tokensave::config::load_config(project).unwrap();
    seed.last_indexed_version = String::new();
    tokensave::config::save_config(project, &seed).unwrap();

    let before = tokensave::config::load_config(project).unwrap();
    assert_eq!(before.last_indexed_version, "");

    let server = McpServer::new(cg, None).await;
    let server_for_drive = Arc::clone(&server);

    // Drive one tool call through the full JSON-RPC transport.
    let _ = run_server_with_messages(
        server_for_drive,
        vec![jsonrpc_request(
            json!(1),
            "tools/call",
            json!({
                "name": "tokensave_search",
                "arguments": { "query": "main" }
            }),
        )],
    )
    .await;

    let completed = server
        .wait_for_version_reindex(std::time::Duration::from_secs(30))
        .await;
    assert!(completed, "version reindex task did not complete in time");

    let after = tokensave::config::load_config(project).unwrap();
    assert_eq!(
        after.last_indexed_version,
        tokensave::host::version(),
        "marker should advance to the running version after reindex"
    );
}

/// When the project was already indexed by the running version and the schema
/// is current, the first tool call must not regress the marker.
#[tokio::test]
async fn test_first_tool_call_keeps_current_marker() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("main.rs"),
        "fn main() { let x = helper(); }\nfn helper() -> i32 { 42 }\n",
    )
    .unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();

    // Pre-seed the marker to the running version so no reindex is needed.
    let mut config = tokensave::config::load_config(project).unwrap();
    config.last_indexed_version = tokensave::host::version().to_owned();
    tokensave::config::save_config(project, &config).unwrap();

    let server = McpServer::new(cg, None).await;
    let server_for_drive = Arc::clone(&server);
    let _ = run_server_with_messages(
        server_for_drive,
        vec![jsonrpc_request(
            json!(1),
            "tools/call",
            json!({
                "name": "tokensave_search",
                "arguments": { "query": "main" }
            }),
        )],
    )
    .await;

    let completed = server
        .wait_for_version_reindex(std::time::Duration::from_secs(30))
        .await;
    assert!(completed, "version reindex gate did not settle in time");

    let after = tokensave::config::load_config(project).unwrap();
    assert_eq!(after.last_indexed_version, tokensave::host::version());
}

/// A full index records the version that produced it, so a CLI-indexed project
/// is not mistaken for a pre-7.0 one and force-reindexed on the first tool call
/// of every session (#320).
#[tokio::test]
async fn test_index_all_records_running_version() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("main.rs"),
        "fn main() { let x = helper(); }\nfn helper() -> i32 { 42 }\n",
    )
    .unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    cg.index_all().await.unwrap();

    let config = tokensave::config::load_config(project).unwrap();
    assert_eq!(
        config.last_indexed_version,
        tokensave::host::version(),
        "a full index must record the version that produced it"
    );
}

/// A project indexed by the running version must not trigger a forced reindex
/// on the first tool call, so the index is never cleared for no reason (#320).
#[tokio::test]
async fn test_cli_indexed_project_needs_no_forced_reindex() {
    let dir = TempDir::new().unwrap();
    let project = dir.path();
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(
        project.join("src").join("main.rs"),
        "fn main() { let x = helper(); }\nfn helper() -> i32 { 42 }\n",
    )
    .unwrap();
    let cg = TokenSave::init(project).await.unwrap();
    let indexed = cg.index_all().await.unwrap();
    assert!(indexed.node_count > 0, "fixture should produce nodes");

    let server = McpServer::new(cg, None).await;
    let server_for_drive = Arc::clone(&server);
    let _ = run_server_with_messages(
        server_for_drive,
        vec![jsonrpc_request(
            json!(1),
            "tools/call",
            json!({
                "name": "tokensave_search",
                "arguments": { "query": "main" }
            }),
        )],
    )
    .await;

    let completed = server
        .wait_for_version_reindex(std::time::Duration::from_secs(30))
        .await;
    assert!(completed, "version reindex gate did not settle in time");

    let after = tokensave::config::load_config(project).unwrap();
    assert_eq!(after.last_indexed_version, tokensave::host::version());
}

/// `tokensave_status` accepts a graph selector — #500.
///
/// Status was classified selector-less, so an agent that had just selected
/// another project's graph could not ask what that snapshot contained: the
/// call came back `-32602`. The counts, sync metadata and serving branch it
/// reports are all read from the graph it is given, so answering for a
/// selected one needs no new plumbing. Server statistics stay local, because
/// they describe the running process rather than the snapshot.
#[tokio::test]
async fn selected_status_reports_the_selected_graph() {
    let (local_dir, local) = setup_named_project("local_only").await;
    let (foreign_dir, foreign) = setup_named_project("foreign_only").await;
    drop(foreign);
    let server = McpServer::new(local, None).await;

    let selected = call_server(
        &server,
        71,
        "tokensave_status",
        json!({ "graph_root": foreign_dir.path().display().to_string() }),
    )
    .await;
    assert!(selected["error"].is_null(), "{selected}");

    // Sibling projects are listed by path, and in a shared temp directory the
    // local project is often one of them, so they are left out of the check.
    let text = status_text_without_siblings(&selected);
    let foreign_root = json_escaped(&reported_root(foreign_dir.path()));
    // The local project reports its root as it was opened, which on macOS is
    // the `/var` spelling rather than the canonical `/private/var` one, so
    // check both.
    let local_roots = [
        json_escaped(&reported_root(local_dir.path())),
        json_escaped(&local_dir.path().to_string_lossy()),
    ];
    assert!(
        text.contains(&foreign_root),
        "status should describe the selected project: {text}"
    );
    assert!(
        !local_roots.iter().any(|root| text.contains(root.as_str())),
        "status must not describe the local project: {text}"
    );
    assert_eq!(selected["result"]["_meta"]["tokensave"]["selected"], true);

    // The local call still answers for the server's own project.
    let local_status = call_server(&server, 72, "tokensave_status", json!({})).await;
    assert!(local_status["error"].is_null(), "{local_status}");
    let local_text = status_text_without_siblings(&local_status);
    assert!(
        local_roots
            .iter()
            .any(|root| local_text.contains(root.as_str())),
        "an unselected status must answer for the local project: {local_text}"
    );
    assert!(
        !local_text.contains(&foreign_root),
        "an unselected status must still answer for the local project: {local_text}"
    );
    let _ = local_dir;
}

#[tokio::test]
async fn selected_status_omits_unverifiable_stale_file_count() {
    let (_local_dir, local) = setup_named_project("local_only").await;
    let selected_dir = setup_selected_branch_project().await;
    run_git(selected_dir.path(), &["checkout", "main"]);
    let server = McpServer::new(local, None).await;

    let response = call_server(
        &server,
        73,
        "tokensave_status",
        json!({
            "graph_root": selected_dir.path().display().to_string(),
            "graph_branch": "feature"
        }),
    )
    .await;

    assert!(response["error"].is_null(), "{response}");
    let text = response_text(&response);
    assert_eq!(response["result"]["_meta"]["tokensave"]["selected"], true);
    assert!(
        !text.contains("stale_files"),
        "selected read-only graphs must not compare against the current worktree: {text}"
    );
    assert!(
        !text.contains("stale_commits"),
        "selected read-only graphs must not compare commits against the current HEAD: {text}"
    );
}

/// Profile pools must allow independent interactive sessions to keep working
/// while another project indexes. This does not change same-server ordering.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cpu_usage_profiles_allow_mcp_queries_during_indexing() {
    use tokensave::cpu::CpuUsage;
    let (_interactive_dir, server) = setup_server().await;
    for profile in [CpuUsage::Low, CpuUsage::Balanced, CpuUsage::Performance] {
        let dir = TempDir::new().unwrap();
        for i in 0..80 {
            fs::write(
                dir.path().join(format!("m{i}.rs")),
                format!("fn helper{i}() {{}}\nfn caller{i}() {{ helper{i}(); }}\n"),
            )
            .unwrap();
        }
        drop(TokenSave::init(dir.path()).await.unwrap());
        let mut config = tokensave::config::load_config(dir.path()).unwrap();
        config.cpu_usage = Some(profile);
        config.memory_usage = match profile {
            CpuUsage::Low => tokensave::memory::MemoryUsage::Low,
            CpuUsage::Balanced => tokensave::memory::MemoryUsage::Balanced,
            CpuUsage::Performance => tokensave::memory::MemoryUsage::Performance,
        };
        tokensave::config::save_config(dir.path(), &config).unwrap();
        let cg = TokenSave::open(dir.path()).await.unwrap();
        // Announce entry into graph assembly before sending interactive requests,
        // rather than relying on scheduling or a fixed sleep.
        let (started, waiting) = tokio::sync::oneshot::channel();
        let started = std::sync::Mutex::new(Some(started));
        let indexing = tokio::spawn(async move {
            cg.index_all_with_progress(|_, _, _| {
                if let Some(sender) = started.lock().unwrap().take() {
                    let _ = sender.send(());
                }
            })
            .await
        });
        waiting.await.unwrap();
        for id in 0..5 {
            let response = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                call_server(&server, id, "tokensave_search", json!({"query":"helper"})),
            )
            .await
            .expect("MCP query must finish during independent indexing");
            assert!(response.get("error").is_none(), "{response}");
            assert_ne!(response["result"]["isError"], json!(true), "{response}");
            assert!(response_text(&response).contains("helper"), "{response}");
        }
        let result = indexing.await.unwrap().unwrap();
        assert_eq!(result.file_count, 80);
    }
}
