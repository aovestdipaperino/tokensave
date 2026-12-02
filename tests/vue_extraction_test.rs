use std::fs;

use serde_json::json;
use tempfile::tempdir;
use tokensave::extraction::{LanguageExtractor, VueExtractor};
use tokensave::mcp::handle_tool_call;
use tokensave::tokensave::TokenSave;
use tokensave::types::{generate_node_id, EdgeKind, NodeKind};

#[test]
fn extracts_both_scripts_with_original_positions() {
    let source = concat!(
        "<template><div title=\"café\">Hello</div></template>\r\n",
        "<script>export function normal() { return setup() }</script>\r\n",
        "<script\r\n",
        "  lang='ts' setup\r\n",
        ">\r\n",
        "interface Props { label: string }\r\n",
        "function setup(): string { return 'ready' }\r\n",
        "</script>\r\n",
        "<style>.hello { color: red }</style>\r\n",
    );
    let result = VueExtractor.extract("src/Hello.vue", source);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(
        crate::common::names_of(&result, NodeKind::File),
        ["src/Hello.vue"]
    );
    assert_eq!(crate::common::names_of(&result, NodeKind::Class), ["Hello"]);
    assert_eq!(
        crate::common::names_of(&result, NodeKind::Interface),
        ["Props"]
    );
    let normal = result
        .nodes
        .iter()
        .find(|node| node.name == "normal")
        .expect("extract function from plain script");
    assert_eq!(normal.start_line, 1);
    assert_eq!(normal.start_column as usize, "<script>export ".len());
    let setup = result
        .nodes
        .iter()
        .find(|node| node.name == "setup")
        .expect("extract function from script setup");
    assert_eq!(setup.start_line, 6);
    assert_eq!(setup.start_column, 0);
    assert!(result.unresolved_refs.iter().any(|reference| {
        reference.from_node_id == normal.id
            && reference.reference_name == "setup"
            && reference.reference_kind == EdgeKind::Calls
    }));
}

#[test]
fn extracts_jsx_and_tsx() {
    for (lang, signature) in [("jsx", ""), ("tsx", ": JSX.Element")] {
        let source = format!(
            "<script setup lang={lang}>function render(){signature} {{ return <div/> }}</script>"
        );
        let result = VueExtractor.extract("View.vue", &source);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        assert_eq!(
            crate::common::names_of(&result, NodeKind::Function),
            ["render"]
        );
    }
}

#[test]
fn retains_component_without_inline_scripts() {
    let source = r#"
<!-- <script>function commented() {}</script> -->
<template><div><script>function nested() {}</script></div></template>
<script src="./external.js"></script>
<script setup lang="coffee">function unsupported() {}</script>
<style>/* <script>function styled() {}</script> */</style>
"#;
    let result = VueExtractor.extract("Static.vue", source);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.nodes.len(), 2, "{:?}", result.nodes);
    let file = &result.nodes[0];
    let component = &result.nodes[1];
    assert_eq!(file.kind, NodeKind::File);
    assert_eq!(component.kind, NodeKind::Class);
    assert_eq!(component.name, "Static");
    assert_eq!(component.parent_id.as_ref(), Some(&file.id));
    assert!(result.edges.iter().any(|edge| {
        edge.source == file.id && edge.target == component.id && edge.kind == EdgeKind::Contains
    }));
}

#[tokio::test]
async fn indexes_vue_files_and_resolves_script_calls() {
    let project = tempdir().expect("create project");
    fs::write(
        project.path().join("App.vue"),
        "<template><div>{{ greeting() }}</div></template>\n\
         <script setup lang=\"ts\">\n\
         import { greet } from './greetings.ts';\n\
         function greeting(): string { return greet() }\n\
         </script>",
    )
    .expect("write component");
    fs::write(
        project.path().join("greetings.ts"),
        "export function greet(): string { return 'hello' }",
    )
    .expect("write imported module");
    let graph = TokenSave::init(project.path())
        .await
        .expect("initialize project");
    graph.index_all().await.expect("index project");

    let greet = generate_node_id("greetings.ts", &NodeKind::Function, "greet", 0);
    for (tool, args, expected) in [
        ("tokensave_files", json!({"pattern": "**/*.vue"}), "App.vue"),
        (
            "tokensave_read",
            json!({"file": "App.vue", "mode": "map"}),
            "greeting",
        ),
        ("tokensave_callers", json!({"node_id": greet}), "greeting"),
    ] {
        let result = handle_tool_call(&graph, tool, args, None, None)
            .await
            .expect("query indexed project");
        let content = result.value["content"][0]["text"]
            .as_str()
            .expect("tool returned text");
        assert!(content.contains(expected), "{tool} returned {content}");
    }
}
