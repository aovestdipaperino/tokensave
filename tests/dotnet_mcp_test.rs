//! MCP envelope of the `tokensave_dotnet` tool.
//!
//! These assertions were part of the `dotnet` unit tests before the engine
//! moved to `tokensave-core`; the engine-side halves stay there, calling
//! `dotnet::query` directly, and the MCP dispatch is checked here.

use serde_json::{json, Value};
use tokensave::dotnet::constants::TOOL;
use tokensave::mcp::handle_tool_call;
use tokensave::tokensave::TokenSave;

#[tokio::test]
async fn strings_query_through_mcp_reports_the_syntax_context() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    let mut config = tokensave::config::TokenSaveConfig::default();
    config.exclude.push("Ignored.cs".to_owned());
    tokensave::config::save_config(root, &config).expect("save config");
    let project = TokenSave::init(root).await.expect("init project");
    std::fs::write(
        root.join("View.cs"),
        "class View { void Init() { Text = \"first\"; Text = \"second\"; } }",
    )
    .expect("write View.cs");
    std::fs::write(
        root.join("Ignored.cs"),
        "class Ignored { void Init() { Text = \"excluded\"; } }",
    )
    .expect("write Ignored.cs");
    project.index_all().await.expect("index");

    let response = handle_tool_call(
        &project,
        TOOL,
        json!({"kind": "strings", "language": "csharp", "category": "ui", "limit": 1}),
        None,
        None,
    )
    .await
    .expect("dotnet strings tool call");
    assert!(response.value.to_string().contains("assignment_expression"));
}

#[tokio::test]
async fn sql_query_through_mcp_redacts_literals() {
    let directory = tempfile::tempdir().expect("tempdir");
    let root = directory.path();
    let mut config = tokensave::config::TokenSaveConfig::default();
    config.exclude.push("Ignored.cs".to_owned());
    tokensave::config::save_config(root, &config).expect("save config");
    let project = TokenSave::init(root).await.expect("init project");
    let source = include_str!("fixtures/dotnet/EmbeddedSql.cs");
    std::fs::write(root.join("Queries.cs"), source).expect("write Queries.cs");
    std::fs::write(root.join("Ignored.cs"), source).expect("write Ignored.cs");
    project.index_all().await.expect("index");

    let result = handle_tool_call(
        &project,
        TOOL,
        json!({"kind": "sql", "name": "select"}),
        None,
        None,
    )
    .await
    .expect("dotnet sql tool call");
    let encoded = result.value["content"][0]["text"]
        .as_str()
        .expect("MCP SQL payload is text content");
    assert!(!encoded.contains("private-marker"));
    let payload: Value = serde_json::from_str(encoded).expect("payload is JSON");
    let items = payload["items"].as_array().expect("items array");
    assert_eq!(items.len(), 6, "{items:?}");
    assert!(items.iter().all(|item| item["path"] == "Queries.cs"));
}
