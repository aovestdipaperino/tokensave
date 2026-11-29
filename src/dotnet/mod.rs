use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use serde_json::json;
use serde_json::Value;
use tree_sitter::Node;

use crate::errors::{Result, TokenSaveError};
use crate::tokensave::TokenSave;

pub mod build_context;
pub(crate) mod constants;
mod literals;
mod msbuild;
mod preprocessor;
mod resources;
mod sql;
pub use constants::DEFAULT_LIMIT;

#[derive(Clone, Copy, Debug, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum Query {
    Assignment,
    Call,
    Attribute,
    Comparison,
    Strings,
    Sql,
    Msbuild,
    MsbuildStrings,
    Resources,
    MissingTranslations,
    UnusedResources,
}

fn config_error(message: impl Into<String>) -> TokenSaveError {
    TokenSaveError::Config {
        message: message.into(),
    }
}

/// Validate the optional source-language filter shared by both transports.
pub fn validate_language(language: Option<&str>) -> Result<()> {
    if language.is_some_and(|language| {
        ![constants::LANGUAGE_FILTER, constants::LANGUAGE_LABEL]
            .iter()
            .any(|supported| language.eq_ignore_ascii_case(supported))
    }) {
        return Err(config_error(
            ".NET source discovery currently supports C# only",
        ));
    }
    Ok(())
}

/// Query currently indexed paths, parsing each selected file within a fixed budget.
pub async fn query(
    project: &TokenSave,
    kind: Query,
    path: Option<&str>,
    name: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<Value> {
    use constants::{
        MAX_BYTES, MAX_FILES, MAX_LIMIT, MAX_TEXT, MAX_TOTAL_BYTES, PARSE_TIMEOUT, SOURCE_EXT,
    };

    if project.serving_branch().is_some_and(|branch| {
        crate::branch::current_branch(project.project_root()).as_deref() != Some(branch)
    }) {
        return Err(config_error(
            "C# and .NET discovery requires the indexed checkout",
        ));
    }
    if !(1..=MAX_LIMIT).contains(&limit) {
        return Err(config_error("invalid .NET query limit"));
    }
    if name.is_some_and(|name| name.len() > MAX_TEXT) {
        return Err(config_error(".NET query name exceeds the size limit"));
    }
    let is_resources = matches!(
        kind,
        Query::Resources | Query::MissingTranslations | Query::UnusedResources
    );
    let path = path
        .map(|path| path.trim_end_matches('/'))
        .filter(|path| !path.is_empty());
    let mut membership = None;
    if matches!(kind, Query::Msbuild | Query::MsbuildStrings) {
        let path = path.ok_or_else(|| config_error("MSBuild discovery requires a .csproj path"))?;
        if matches!(kind, Query::Msbuild) {
            return msbuild::query(project.project_root(), path, name, offset, limit);
        }
        let scope = name.ok_or_else(|| {
            config_error("MSBuild strings requires Configuration/TargetFramework")
        })?;
        membership = Some(msbuild::compile_scope(project.project_root(), path, scope)?);
    }
    let path = if membership.is_some() { None } else { path };
    let name = if membership.is_some() { None } else { name };
    let files = if let Some(membership) = &membership {
        let mut members: Vec<_> = membership
            .members
            .iter()
            .filter(|path| {
                Path::new(path)
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case(SOURCE_EXT))
            })
            .collect();
        members.sort_unstable();
        if members.len() > MAX_FILES {
            return Err(config_error(
                "MSBuild scope exceeds the indexed source lookup limit",
            ));
        }
        let mut indexed = Vec::new();
        for member in members {
            if project.db().get_file(member).await?.is_some() {
                indexed.push(member.clone());
            }
        }
        indexed
    } else {
        project.db().dotnet_paths(path, is_resources).await?
    };
    if files.is_empty() && path.is_some() {
        return Err(config_error(
            "path is unsupported, excluded, or absent from the index",
        ));
    }
    let root = project.project_root().canonicalize()?;
    let language = crate::extraction::ts_provider::language("c_sharp");
    let mut parser = tree_sitter::Parser::new();
    let supports_source = parser.set_language(&language).is_ok();
    if !supports_source && !is_resources {
        return Err(config_error("C# parsing is unavailable in this build"));
    }

    let mut resources = resources::Resources::default();
    let mut items = Vec::new();
    let mut matched = 0;
    let mut skipped = 0;
    let mut unknown_conditional_matches = 0;
    let mut scanned = 0;
    let mut bytes = 0;
    let mut truncated = false;
    for file in files {
        let is_xml = !Path::new(&file)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case(SOURCE_EXT));
        if scanned == MAX_FILES || bytes >= MAX_TOTAL_BYTES {
            truncated = true;
            break;
        }
        scanned += 1;
        if file.len() > constants::MAX_PATH_BYTES {
            skipped += 1;
            continue;
        }
        let allowance = MAX_BYTES.min(MAX_TOTAL_BYTES - bytes);
        let Ok((source, read_bytes)) = read(&root, &file, allowance) else {
            skipped += 1;
            continue;
        };
        bytes += read_bytes;
        let Some(source) = source else {
            skipped += 1;
            continue;
        };
        if is_xml {
            if !resources.xml(&file, &source) {
                skipped += 1;
            }
            continue;
        }
        let start = std::time::Instant::now();
        let mut progress = |_: &tree_sitter::ParseState| {
            if start.elapsed() >= PARSE_TIMEOUT {
                std::ops::ControlFlow::Break(())
            } else {
                std::ops::ControlFlow::Continue(())
            }
        };
        let options = tree_sitter::ParseOptions::new().progress_callback(&mut progress);
        let mut input =
            |byte: usize, _: tree_sitter::Point| source.as_bytes().get(byte..).unwrap_or_default();
        let tree = supports_source
            .then(|| parser.parse_with_options(&mut input, None, Some(options)))
            .flatten();
        let Some(tree) = tree else {
            parser.reset();
            skipped += 1;
            continue;
        };
        if tree.root_node().has_error() {
            skipped += 1;
            continue;
        }
        let symbols = membership.as_ref().map(|scope| {
            let mut has_file_directives = false;
            if source.contains('#') {
                walk(tree.root_node(), |node| {
                    has_file_directives |=
                        matches!(node.kind(), "preproc_define" | "preproc_undef");
                });
            }
            preprocessor::Symbols {
                declared: (!has_file_directives)
                    .then_some(scope.symbols.as_ref())
                    .flatten(),
                complete: scope.symbols_complete,
            }
        });
        walk(tree.root_node(), |node| {
            if is_resources {
                resources.reference(&file, &source, node);
            } else if matches!(kind, Query::Sql) {
                if let Some(candidate) = sql::candidate(node, &source).filter(|candidate| {
                    name.is_none_or(|name| candidate.operation.eq_ignore_ascii_case(name))
                }) {
                    if matched >= offset && items.len() <= limit {
                        let mut item = location(&file, &source, node, candidate.operation);
                        item["sql"] = json!(candidate.analyze());
                        items.push(item);
                    }
                    matched += 1;
                }
            } else if matches!(kind, Query::Strings | Query::MsbuildStrings) {
                if let Some(category) = literals::category(source.as_str(), node)
                    .filter(|category| name.is_none_or(|name| *category == name))
                {
                    if let Some(symbols) = &symbols {
                        match preprocessor::active(node, &source, symbols) {
                            Some(true) => {}
                            Some(false) => return,
                            None => {
                                unknown_conditional_matches += 1;
                                return;
                            }
                        }
                    }
                    if matched >= offset && items.len() <= limit {
                        let mut item = location(&file, &source, node, text(&source, node));
                        item["category"] = json!(category);
                        item["language"] = json!(constants::LANGUAGE_LABEL);
                        item["context"] = json!(node.parent().map(|parent| parent.kind()));
                        item["value_truncated"] =
                            json!(text(&source, node).chars().count() > constants::MAX_TEXT);
                        items.push(item);
                    }
                    matched += 1;
                }
            } else if let Some(target) =
                target(node, kind, &source).filter(|target| name.is_none_or(|name| *target == name))
            {
                if matched >= offset && items.len() <= limit {
                    items.push(location(&file, &source, node, target));
                }
                matched += 1;
            }
        });
    }
    if is_resources {
        truncated |= resources.truncated;
        items = resources.finish(kind, name, offset, limit);
    }
    let mut page_bytes = 0;
    let page_len = items
        .iter()
        .take(limit)
        .take_while(|item| {
            page_bytes += item.to_string().len() + 1;
            page_bytes <= constants::MAX_PAGE_BYTES
        })
        .count();
    let next_offset = (items.len() > page_len).then(|| offset + page_len);
    items.truncate(page_len);
    Ok(json!({
        "items": items,
        "next_offset": next_offset,
        "scanned_files": scanned,
        "skipped_files": skipped,
        "unknown_conditional_matches": membership.as_ref().map(|_| unknown_conditional_matches),
        "scan_truncated": truncated,
        "coverage": if membership.is_some() {
            "Indexed C# source in the MSBuild compile set, with statically known conditional branches"
        } else if is_resources {
            "Indexed RESX, appSettings, connectionStrings and common C# references. Dynamic and out-of-scope references may exist."
        } else if matches!(kind, Query::Sql) {
            "C# string expressions and generic/T-SQL syntax. References are syntax candidates without schema validation."
        } else {
            "Indexed C# syntax. Malformed, unreadable and oversized files are skipped."
        }
    }))
}

fn read(root: &Path, path: &str, allowance: usize) -> std::io::Result<(Option<String>, usize)> {
    let target = root.join(path).canonicalize()?;
    if !target.starts_with(root) || !target.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let mut buffer = Vec::new();
    File::open(target)?
        .take(allowance as u64 + 1)
        .read_to_end(&mut buffer)?;
    let len = buffer.len();
    let source = if len <= allowance {
        String::from_utf8(buffer).ok()
    } else {
        None
    };
    Ok((source, len))
}

fn walk(root: Node<'_>, mut visit: impl FnMut(Node<'_>)) {
    let mut cursor = root.walk();
    loop {
        visit(cursor.node());
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return;
            }
        }
    }
}

fn text<'a>(source: &'a str, node: Node<'_>) -> &'a str {
    source.get(node.byte_range()).unwrap_or_default()
}

fn terminal(node: Node<'_>) -> Node<'_> {
    let node = node.child_by_field_name("name").unwrap_or(node);
    if node.kind() == "generic_name" {
        node.named_child(0).unwrap_or(node)
    } else {
        node
    }
}

fn target<'a>(node: Node<'_>, kind: Query, source: &'a str) -> Option<&'a str> {
    let field = match kind {
        Query::Assignment if node.kind() == "assignment_expression" => {
            let rhs = node.child_by_field_name("right")?;
            if !rhs.kind().ends_with("_literal")
                || text(source, node.child_by_field_name("operator")?) != "="
            {
                return None;
            }
            "left"
        }
        Query::Call if node.kind() == "invocation_expression" => "function",
        Query::Attribute if node.kind() == "attribute" => "name",
        Query::Comparison if node.kind() == "binary_expression" => {
            let operator = text(source, node.child_by_field_name("operator")?);
            return matches!(operator, "==" | "!=" | "<" | "<=" | ">" | ">=").then_some(operator);
        }
        _ => return None,
    };
    Some(text(source, terminal(node.child_by_field_name(field)?)))
}

fn compact(value: &str) -> String {
    value.chars().take(constants::MAX_TEXT).collect()
}

fn location(file: &str, source: &str, node: Node<'_>, target: &str) -> Value {
    let mut parent = node.parent();
    let mut symbol = None;
    while let Some(enclosing) = parent {
        if enclosing.kind().ends_with("_declaration") {
            symbol = enclosing
                .child_by_field_name("name")
                .map(|node| compact(text(source, node)));
            if symbol.is_some() {
                break;
            }
        }
        parent = enclosing.parent();
    }
    let start = node.start_position();
    let end = node.end_position();
    json!({
        "path": file,
        "start": [start.row + 1, start.column + 1],
        "end": [end.row + 1, end.column + 1],
        "kind": node.kind(),
        "target": compact(target),
        "enclosing_symbol": symbol,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(source: &str, query: Query) -> Vec<Value> {
        let mut parser = tree_sitter::Parser::new();
        assert!(parser
            .set_language(&crate::extraction::ts_provider::language("c_sharp"))
            .is_ok());
        let Some(tree) = parser.parse(source, None) else {
            panic!("C# fixture should parse");
        };
        assert!(!tree.root_node().has_error());
        let mut matches = Vec::new();
        walk(tree.root_node(), |node| {
            if matches!(query, Query::Strings) {
                if let Some(category) = literals::category(source, node) {
                    let mut item = location("View.cs", source, node, text(source, node));
                    item["category"] = json!(category);
                    matches.push(item);
                }
            } else if let Some(name) = target(node, query, source) {
                matches.push(location("View.cs", source, node, name));
            }
        });
        matches
    }

    #[tokio::test]
    async fn indexed_query_respects_exclusions_and_paginates() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let mut config = crate::config::TokenSaveConfig::default();
        config.exclude.push("Ignored.cs".to_owned());
        crate::config::save_config(root, &config)?;
        let project = TokenSave::init(root).await?;
        std::fs::write(
            root.join("View.cs"),
            "class View { void Init() { Text = \"first\"; Text = \"second\"; } }",
        )?;
        std::fs::write(
            root.join("Ignored.cs"),
            "class Ignored { void Init() { Text = \"excluded\"; } }",
        )?;
        project.index_all().await?;
        let first = query(&project, Query::Assignment, None, Some("Text"), 0, 1).await?;
        assert_eq!(first["items"][0]["path"], "View.cs");
        assert_eq!(first["next_offset"], 1);
        let last = query(&project, Query::Assignment, None, Some("Text"), 1, 1).await?;
        assert_eq!(last["items"][0]["path"], "View.cs");
        assert!(last["next_offset"].is_null());
        assert_ne!(first["items"][0]["start"], last["items"][0]["start"]);
        let strings = query(&project, Query::Strings, None, Some("ui"), 0, 1).await?;
        assert_eq!(strings["items"][0]["target"], "\"first\"");
        assert_eq!(strings["items"][0]["category"], "ui");
        assert_eq!(strings["items"][0]["enclosing_symbol"], "Init");
        assert_eq!(strings["items"][0]["context"], "assignment_expression");
        assert_eq!(strings["next_offset"], 1);
        let remaining = query(&project, Query::Strings, Some("View.cs"), Some("ui"), 1, 1).await?;
        assert_eq!(remaining["items"][0]["target"], "\"second\"");
        assert!(remaining["next_offset"].is_null());
        let response = crate::mcp::handle_tool_call(
            &project,
            constants::TOOL,
            json!({"kind": "strings", "language": "csharp", "category": "ui", "limit": 1}),
            None,
            None,
        )
        .await?;
        assert!(response.value.to_string().contains("assignment_expression"));
        Ok(())
    }

    #[tokio::test]
    async fn msbuild_strings_evaluates_compiler_symbols_and_refreshes_imports() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let project = TokenSave::init(root).await?;
        let source = include_str!("../../tests/fixtures/dotnet/ConditionalStrings.cs");
        std::fs::write(root.join("View.cs"), source)?;
        std::fs::write(
            root.join("App.csproj"),
            r#"<Project>
              <Import Project="Flags.props" />
              <ItemGroup><Compile Include="View.cs" /></ItemGroup>
            </Project>"#,
        )?;
        let props = root.join("Flags.props");
        std::fs::write(
            &props,
            r#"<Project>
              <PropertyGroup Condition="'$(Configuration)' == 'Debug'">
                <DefineConstants>DEBUG_ONLY</DefineConstants>
              </PropertyGroup>
              <PropertyGroup Condition="'$(TargetFramework)' == 'net9.0'">
                <DefineConstants>RELEASE_ONLY</DefineConstants>
              </PropertyGroup>
            </Project>"#,
        )?;
        project.index_all().await?;
        for (scope, expected) in [
            ("Debug/net8.0", "debug"),
            ("Debug/net9.0", "release"),
            ("Release/net8.0", "fallback"),
        ] {
            let response = query(
                &project,
                Query::MsbuildStrings,
                Some("App.csproj"),
                Some(scope),
                0,
                20,
            )
            .await?;
            assert_eq!(response["items"].as_array().map(Vec::len), Some(1));
            assert_eq!(response["items"][0]["target"], format!("\"{expected}\""));
        }
        std::fs::write(&props, "<Project />")?;
        let response = query(
            &project,
            Query::MsbuildStrings,
            Some("App.csproj"),
            Some("Debug/net8.0"),
            0,
            20,
        )
        .await?;
        assert_eq!(response["items"][0]["target"], "\"fallback\"");
        Ok(())
    }

    #[tokio::test]
    async fn embedded_sql_reports_ranges_and_redacts_literals() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let root = directory.path();
        let mut config = crate::config::TokenSaveConfig::default();
        config.exclude.push("Ignored.cs".to_owned());
        crate::config::save_config(root, &config)?;
        let project = TokenSave::init(root).await?;
        let source = include_str!("../../tests/fixtures/dotnet/EmbeddedSql.cs");
        std::fs::write(root.join("Queries.cs"), source)?;
        std::fs::write(root.join("Ignored.cs"), source)?;
        project.index_all().await?;

        let result = crate::mcp::handle_tool_call(
            &project,
            constants::TOOL,
            json!({"kind": "sql", "name": "select"}),
            None,
            None,
        )
        .await?;
        let encoded = result.value["content"][0]["text"]
            .as_str()
            .ok_or_else(|| config_error("Missing MCP SQL payload"))?;
        assert!(!encoded.contains("private-marker"));
        let payload: Value =
            serde_json::from_str(encoded).map_err(|error| config_error(error.to_string()))?;
        let Some(items) = payload["items"].as_array() else {
            panic!("SQL results should contain an items array");
        };
        assert_eq!(items.len(), 6, "{items:?}");
        assert!(items.iter().all(|item| item["path"] == "Queries.cs"));
        assert_eq!(items[0]["enclosing_symbol"], "Run");
        assert_eq!(items[0]["start"][0], 4);
        for (item, relation) in items
            .iter()
            .zip(["Customers", "Accounts", "Teams", "Orders"])
        {
            assert_eq!(item["sql"]["status"], "parsed", "{item:?}");
            assert_eq!(item["sql"]["relations"], json!([relation]));
        }
        assert_eq!(items[0]["sql"]["columns"], json!(["Email", "Secret"]));
        for item in &items[4..] {
            assert_eq!(item["sql"]["status"], "dynamic");
            assert_eq!(item["sql"]["relations"], json!([]));
        }

        let procedure = query(&project, Query::Sql, Some("Queries.cs"), Some("exec"), 0, 1).await?;
        assert_eq!(
            procedure["items"][0]["sql"]["procedures"],
            json!(["dbo.RefreshCache"])
        );
        Ok(())
    }

    #[test]
    fn compare_string_literals_with_assignment_regex() -> std::result::Result<(), regex::Error> {
        let source = r#"
            class View {
                void Init() {
                    // label.Text = "fake";
                    label.Text = "a\"b";
                    label
                        .Text =
                        "second";
                }
            }
        "#;
        let pattern = regex::Regex::new(r#"\bText[ \t]*=[ \t]*""#)?;
        let iterations = 100;
        let start = std::time::Instant::now();
        for _ in 0..iterations {
            std::hint::black_box(pattern.find_iter(source).count());
        }
        let regex_elapsed = start.elapsed();
        let start = std::time::Instant::now();
        for _ in 0..iterations {
            std::hint::black_box(matches(source, Query::Strings));
        }
        let syntax_elapsed = start.elapsed();
        let regex_context = source
            .lines()
            .filter(|line| pattern.is_match(line))
            .collect::<Vec<_>>();
        let syntax_matches = matches(source, Query::Strings);
        assert_eq!(regex_context.len(), 2);
        assert!(regex_context[0].contains("//"));
        assert_eq!(syntax_matches.len(), 2);
        assert!(syntax_matches.iter().all(|entry| entry["category"] == "ui"));
        assert_eq!(syntax_matches[0]["start"][0], 5);
        assert_eq!(syntax_matches[1]["target"], "\"second\"");
        let regex_bytes = json!(regex_context
            .iter()
            .map(|line| line.trim())
            .collect::<Vec<_>>())
        .to_string()
        .len();
        let syntax_bytes = json!(syntax_matches).to_string().len();
        eprintln!("Context bytes: regex {regex_bytes}, AST {syntax_bytes}");
        eprintln!("{iterations} passes, regex {regex_elapsed:?}, AST {syntax_elapsed:?}");
        Ok(())
    }

    #[test]
    fn finds_literal_assignments_and_calls_while_ignoring_comments() {
        let source = r#"
            class View {
                void Init() {
                    // Label.Text = "fake"; Fake();
                    label.Text = "a\"b";
                    label.HeaderText = GetTitle();
                    label
                        .Text =
                        "second";
                }
            }
        "#;
        let assignments = matches(source, Query::Assignment);
        assert_eq!(assignments.len(), 2);
        assert!(assignments.iter().all(|entry| entry["target"] == "Text"));
        let calls = matches(source, Query::Call);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0]["target"], "GetTitle");
    }
}
