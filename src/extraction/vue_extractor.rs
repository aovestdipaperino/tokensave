//! Extracts inline scripts from Vue single-file components.

use std::path::Path;
use std::time::Instant;

use tree_sitter::Node as TsNode;
use tree_sitter::{Parser, Range};

use crate::extraction::ts_provider;
use crate::extraction::ts_state::find_child_by_kind;
use crate::extraction::{LanguageExtractor, TypeScriptExtractor};
use crate::types::{generate_node_id, Edge, EdgeKind, ExtractionResult, NodeKind};

/// Extracts code graph nodes and edges from Vue single-file components.
#[derive(Debug)]
pub struct VueExtractor;

impl LanguageExtractor for VueExtractor {
    fn extensions(&self) -> &[&str] {
        &["vue"]
    }

    fn language_name(&self) -> &'static str {
        "Vue"
    }

    fn extract(&self, file_path: &str, source: &str) -> ExtractionResult {
        let start = Instant::now();
        let mut parser = Parser::new();
        let markup = parser
            .set_language(&ts_provider::language("html"))
            .map_err(|error| format!("failed to load HTML grammar: {error}"))
            .and_then(|()| {
                parser
                    .parse(source, None)
                    .ok_or_else(|| "tree-sitter parse returned None".to_string())
            });

        let mut result = match markup {
            Ok(tree) => {
                let root = tree.root_node();
                let mut cursor = root.walk();
                let scripts = root
                    .named_children(&mut cursor)
                    .filter_map(|node| inline_script(node, source));
                TypeScriptExtractor::extract_regions(file_path, source, scripts)
            }
            Err(error) => {
                let mut result = TypeScriptExtractor::extract_regions(file_path, source, []);
                result.errors.push(error);
                result
            }
        };
        if let (Some(file), Some(name)) = (
            result.nodes.first(),
            Path::new(file_path)
                .file_stem()
                .and_then(|stem| stem.to_str()),
        ) {
            let mut component = file.clone();
            component.kind = NodeKind::Class;
            component.name = name.to_string();
            component.qualified_name = format!("{file_path}::{name}");
            // A script may declare a class with the same name on the first line.
            component.id = generate_node_id(
                file_path,
                &component.kind,
                &component.qualified_name,
                component.start_line,
            );
            component.parent_id = Some(file.id.clone());
            result.edges.push(Edge {
                source: file.id.clone(),
                target: component.id.clone(),
                kind: EdgeKind::Contains,
                line: Some(component.start_line),
                resolved_by: None,
            });
            result.nodes.push(component);
        }
        result.duration_ms = start.elapsed().as_millis() as u64;
        result
    }
}

fn inline_script<'a>(node: TsNode<'_>, source: &'a str) -> Option<(&'a str, Option<Range>)> {
    if node.kind() != "script_element" {
        return None;
    }
    let tag = find_child_by_kind(node, "start_tag")?;
    let body = find_child_by_kind(node, "raw_text")?;
    if body.start_byte() == body.end_byte() {
        return None;
    }

    let mut extension = "js";
    let mut cursor = tag.walk();
    for attribute in tag.named_children(&mut cursor) {
        let Some(name) = find_child_by_kind(attribute, "attribute_name") else {
            continue;
        };
        match source.get(name.byte_range())? {
            "src" => return None,
            "lang" => {
                let value = find_child_by_kind(attribute, "attribute_value").or_else(|| {
                    let quoted = find_child_by_kind(attribute, "quoted_attribute_value")?;
                    find_child_by_kind(quoted, "attribute_value")
                })?;
                extension = source.get(value.byte_range())?;
            }
            _ => {}
        }
    }
    match extension {
        "js" | "jsx" | "ts" | "tsx" => Some((extension, Some(body.range()))),
        _ => None,
    }
}
