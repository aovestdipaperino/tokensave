use std::collections::BTreeSet;
use std::ops::ControlFlow;

use serde::Serialize;
use sqlparser::ast::{visit_expressions, visit_relations, Expr, Statement};
use sqlparser::dialect::{GenericDialect, MsSqlDialect};
use sqlparser::parser::Parser;
use tree_sitter::Node;

use super::constants::{
    MAX_SQL_BYTES, MAX_SQL_DEPTH, MAX_SQL_REFERENCES, MAX_TEXT, SQL_OPERATIONS,
};
use super::text;

pub(super) struct Candidate {
    pub(super) operation: &'static str,
    sql: String,
    dynamic: bool,
}

#[derive(Serialize)]
pub(super) struct Analysis {
    status: &'static str,
    dialect: Option<&'static str>,
    relations: BTreeSet<String>,
    columns: BTreeSet<String>,
    procedures: BTreeSet<String>,
    references_truncated: bool,
}

fn operands<'tree>(node: Node<'tree>, source: &str) -> Option<(Node<'tree>, Node<'tree>)> {
    if node.kind() != "binary_expression"
        || text(source, node.child_by_field_name("operator")?) != "+"
    {
        return None;
    }
    Some((
        node.child_by_field_name("left")?,
        node.child_by_field_name("right")?,
    ))
}

pub(super) fn candidate(node: Node<'_>, source: &str) -> Option<Candidate> {
    if node.end_byte() - node.start_byte() > MAX_SQL_BYTES {
        return None;
    }
    if operands(node, source).is_none()
        && !matches!(
            node.kind(),
            "string_literal"
                | "verbatim_string_literal"
                | "raw_string_literal"
                | "interpolated_string_expression"
        )
    {
        return None;
    }
    let parent = std::iter::successors(node.parent(), Node::parent)
        .take(MAX_SQL_DEPTH)
        .find(|parent| parent.kind() != "parenthesized_expression");
    if parent.is_some_and(|parent| operands(parent, source).is_some()) {
        return None;
    }
    let mut sql = String::new();
    let dynamic = append(node, source, &mut sql, MAX_SQL_DEPTH);
    let leading = sql.trim_start();
    let (word, rest) = leading.split_once(char::is_whitespace)?;
    let operation = SQL_OPERATIONS
        .into_iter()
        .find(|operation| word.eq_ignore_ascii_case(operation))?;
    // A relation clause avoids matching ordinary prose such as "Select a file".
    if operation == "SELECT"
        && !rest
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word.eq_ignore_ascii_case("from"))
    {
        return None;
    }
    Some(Candidate {
        operation,
        sql,
        dynamic,
    })
}

fn append(node: Node<'_>, source: &str, output: &mut String, depth: usize) -> bool {
    if depth == 0 {
        return true;
    }
    if let Some((left, right)) = operands(node, source) {
        return append(left, source, output, depth - 1) || append(right, source, output, depth - 1);
    }
    if node.kind() == "parenthesized_expression" {
        return node
            .named_child(0)
            .is_none_or(|child| append(child, source, output, depth - 1));
    }
    let value = text(source, node);
    match node.kind() {
        "string_literal" => {
            let Some(value) = value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
            else {
                return true;
            };
            let mut chars = value.chars();
            while let Some(character) = chars.next() {
                if character != '\\' {
                    output.push(character);
                    continue;
                }
                let decoded = match chars.next() {
                    Some('n') => '\n',
                    Some('r') => '\r',
                    Some('t') => '\t',
                    Some('"') => '"',
                    Some('\\') => '\\',
                    Some('\'') => '\'',
                    _ => return true,
                };
                output.push(decoded);
            }
            false
        }
        "verbatim_string_literal" => {
            let Some(value) = value
                .strip_prefix("@\"")
                .and_then(|value| value.strip_suffix('"'))
            else {
                return true;
            };
            output.push_str(&value.replace("\"\"", "\""));
            false
        }
        "raw_string_literal" => {
            let width = value.bytes().take_while(|&byte| byte == b'"').count();
            let Some(content) = value.get(width..value.len().saturating_sub(width)) else {
                return true;
            };
            let Some((opening, body)) = content.split_once('\n') else {
                output.push_str(content);
                return false;
            };
            let Some((lines, indentation)) = body.rsplit_once('\n') else {
                return true;
            };
            if !opening.trim().is_empty() || !indentation.trim().is_empty() {
                return true;
            }
            for (index, line) in lines.lines().enumerate() {
                if index > 0 {
                    output.push('\n');
                }
                output.push_str(line.strip_prefix(indentation).unwrap_or(line));
            }
            false
        }
        "interpolated_string_expression" => {
            if let Some((_, content)) = value.split_once('"') {
                output.push_str(content.trim_start_matches('"'));
            }
            true
        }
        _ => true,
    }
}

impl Candidate {
    pub(super) fn analyze(&self) -> Analysis {
        let mut result = Analysis {
            status: if self.dynamic { "dynamic" } else { "unparsed" },
            dialect: None,
            relations: BTreeSet::new(),
            columns: BTreeSet::new(),
            procedures: BTreeSet::new(),
            references_truncated: false,
        };
        if self.dynamic {
            return result;
        }
        for (name, dialect) in [
            (
                "generic",
                &GenericDialect {} as &dyn sqlparser::dialect::Dialect,
            ),
            ("tsql", &MsSqlDialect {}),
        ] {
            let Ok(statements) = Parser::new(dialect)
                .with_recursion_limit(MAX_SQL_DEPTH)
                .try_with_sql(&self.sql)
                .and_then(|mut parser| parser.parse_statements())
            else {
                continue;
            };
            if statements.is_empty() {
                continue;
            }
            result.status = "parsed";
            result.dialect = Some(name);
            let _ = visit_relations(&statements, |relation| {
                result.references_truncated |= !record(&mut result.relations, relation.to_string());
                ControlFlow::<()>::Continue(())
            });
            let _ = visit_expressions(&statements, |expression| {
                if matches!(
                    expression,
                    Expr::Identifier(_) | Expr::CompoundIdentifier(_)
                ) {
                    result.references_truncated |=
                        !record(&mut result.columns, expression.to_string());
                }
                ControlFlow::<()>::Continue(())
            });
            for statement in &statements {
                let procedure = match statement {
                    Statement::Call(function) => Some(&function.name),
                    Statement::Execute {
                        name,
                        immediate: false,
                        ..
                    } => name.as_ref(),
                    _ => None,
                };
                if let Some(procedure) = procedure {
                    let name = procedure.to_string();
                    if !name.starts_with('@') {
                        result.references_truncated |= !record(&mut result.procedures, name);
                    }
                }
            }
            break;
        }
        result
    }
}

fn record(names: &mut BTreeSet<String>, name: String) -> bool {
    if name.len() > MAX_TEXT || (names.len() == MAX_SQL_REFERENCES && !names.contains(&name)) {
        return false;
    }
    names.insert(name);
    true
}
