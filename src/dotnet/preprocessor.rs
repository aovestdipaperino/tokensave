//! Evaluates C# conditional syntax without running the compiler.
use std::collections::HashSet;

use tree_sitter::Node;

use super::constants::MAX_PREPROCESSOR_DEPTH;
use super::text;

pub(super) fn is_symbol(token: &str) -> bool {
    let mut chars = token.chars();
    chars
        .next()
        .is_some_and(|first| first == '_' || first.is_alphabetic())
        && chars.all(|character| character == '_' || character.is_alphanumeric())
}

pub(super) struct Symbols<'a> {
    pub declared: Option<&'a HashSet<String>>,
    pub complete: bool,
}

pub(super) fn active(node: Node<'_>, source: &str, symbols: &Symbols<'_>) -> Option<bool> {
    let mut child = node;
    let mut result = Some(true);
    while let Some(parent) = child.parent() {
        if matches!(parent.kind(), "preproc_if" | "preproc_elif") {
            let condition = parent
                .child_by_field_name("condition")
                .and_then(|condition| evaluate(condition, source, symbols, MAX_PREPROCESSOR_DEPTH));
            let in_alternative = parent.child_by_field_name("alternative") == Some(child);
            let branch = condition.map(|condition| condition != in_alternative);
            result = and(result, branch);
        }
        child = parent;
    }
    result
}

fn and(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    match (left, right) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn evaluate(node: Node<'_>, source: &str, symbols: &Symbols<'_>, depth: usize) -> Option<bool> {
    let next = depth.checked_sub(1)?;
    match node.kind() {
        "identifier" => {
            let name = text(source, node);
            if symbols.declared?.contains(name) {
                Some(true)
            } else {
                symbols.complete.then_some(false)
            }
        }
        "boolean_literal" => text(source, node).parse().ok(),
        "parenthesized_expression" => evaluate(node.named_child(0)?, source, symbols, next),
        "unary_expression" => {
            evaluate(node.child_by_field_name("argument")?, source, symbols, next)
                .map(|value| !value)
        }
        "binary_expression" => {
            let left = evaluate(node.child_by_field_name("left")?, source, symbols, next);
            let right = evaluate(node.child_by_field_name("right")?, source, symbols, next);
            match text(source, node.child_by_field_name("operator")?) {
                "&&" => and(left, right),
                "||" => {
                    and(left.map(|value| !value), right.map(|value| !value)).map(|value| !value)
                }
                "==" => Some(left? == right?),
                "!=" => Some(left? != right?),
                _ => None,
            }
        }
        _ => None,
    }
}
