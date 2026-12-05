//! Bounded, advisory classification of PowerShell search commands.
//!
//! The classifier never changes or blocks a command. It adds a scoped
//! `tokensave_search` suggestion only when a standalone `Select-String`
//! looks up one identifier in indexed project paths. Every other shape stays
//! native, and the reason is recorded as a `grep_decision` debug event (#1289).

use std::ops::Range;
use std::path::{Path, PathBuf};

use tree_sitter::{Node, Parser};

use super::constants::{
    PowerShellParameter, POWERSHELL_MAX_COMMAND_BYTES, POWERSHELL_PATH_SEPARATORS,
    POWERSHELL_SEARCH_NAMES, POWERSHELL_SEARCH_PARAMETERS, POWERSHELL_SEARCH_PARAMETER_ALIASES,
    POWERSHELL_SHELL_NAMES, POWERSHELL_WILDCARD_CHARS,
};
use super::{bash_advisory_symbol, HookEnv};

/// Debug-log tool label for PowerShell decisions.
const TOOL_LABEL: &str = "PowerShell";

#[derive(Debug)]
struct Search<'a> {
    span: Range<usize>,
    pattern: &'a str,
    paths: Vec<SearchPath<'a>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SearchPath<'a> {
    value: &'a str,
    wildcard: bool,
}

/// Why a PowerShell command receives no advice. The names are stable
/// diagnostic identifiers in the `grep_decision` debug event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Skip {
    ProjectIndexUnavailable,
    HookDisabled,
    ShellNotPowerShell,
    CommandNotString,
    CommandTooLong,
    GrammarUnavailable,
    ParseError,
    NoSearchCommand,
    SearchInPipelineOrChain,
    UnsupportedParameter,
    AmbiguousParameter,
    DynamicArgument,
    ParameterConflict,
    ExtraArgument,
    MissingPattern,
    MissingPath,
    MultiplePatterns,
    PatternNotSymbol,
    PathNotFound,
    PathOutsideProject,
}

impl Skip {
    pub(super) fn reason(self) -> &'static str {
        match self {
            Self::ProjectIndexUnavailable => "project_index_unavailable",
            Self::HookDisabled => "hook_disabled",
            Self::ShellNotPowerShell => "shell_not_powershell",
            Self::CommandNotString => "command_not_string",
            Self::CommandTooLong => "command_too_long",
            Self::GrammarUnavailable => "grammar_unavailable",
            Self::ParseError => "parse_error",
            Self::NoSearchCommand => "no_search_command",
            Self::SearchInPipelineOrChain => "search_in_pipeline_or_chain",
            Self::UnsupportedParameter => "unsupported_parameter",
            Self::AmbiguousParameter => "ambiguous_parameter",
            Self::DynamicArgument => "dynamic_argument",
            Self::ParameterConflict => "parameter_conflict",
            Self::ExtraArgument => "extra_argument",
            Self::MissingPattern => "missing_pattern",
            Self::MissingPath => "missing_path",
            Self::MultiplePatterns => "multiple_patterns",
            Self::PatternNotSymbol => "pattern_not_symbol",
            Self::PathNotFound => "path_not_found",
            Self::PathOutsideProject => "path_outside_project",
        }
    }
}

pub(super) fn is_shell(shell: &str) -> bool {
    let executable = shell.rsplit(['/', '\\']).next().unwrap_or(shell);
    POWERSHELL_SHELL_NAMES
        .iter()
        .any(|name| executable.eq_ignore_ascii_case(name))
}

/// Record why a shell command received no PowerShell advice.
pub(super) fn log_skip(skip: Skip) {
    log_decision(Err(skip));
}

fn log_decision(decision: Result<(), Skip>) {
    crate::debug_log::event(
        crate::debug_log::Level::Debug,
        "hook",
        "grep_decision",
        || {
            serde_json::json!({
                "tool": TOOL_LABEL,
                "decision": if decision.is_ok() { "advise" } else { "allow" },
                "reason": decision.err().map_or("indexed_symbol_lookup", Skip::reason),
                // The hook event does not report the session's MCP health.
                "mcp_availability": "unknown",
            })
        },
    );
}

pub(super) fn advice(command: &str, env: &HookEnv) -> Option<String> {
    let decision = classify(command, env);
    log_decision(decision.as_ref().map(|_| ()).map_err(|skip| *skip));
    decision.ok()
}

fn classify(command: &str, env: &HookEnv) -> Result<String, Skip> {
    if !env.in_tokensave_project {
        return Err(Skip::ProjectIndexUnavailable);
    }
    if env.disable_grep_hook {
        return Err(Skip::HookDisabled);
    }

    let search = find_search(command)?;
    let root = env
        .project_root
        .as_deref()
        .and_then(|root| root.canonicalize().ok())
        .ok_or(Skip::ProjectIndexUnavailable)?;
    let base = env.base().ok_or(Skip::ProjectIndexUnavailable)?;

    let mut symbol = None;
    let mut scopes: Vec<String> = Vec::new();
    let mut whole_project = false;
    for path in &search.paths {
        let (scope, target) = resolve_scope(base, *path)?;
        let relative = scope
            .strip_prefix(&root)
            .map_err(|_| Skip::PathOutsideProject)?
            .to_str()
            .ok_or(Skip::PathNotFound)?;
        let found = bash_advisory_symbol(search.pattern, &target).ok_or(Skip::PatternNotSymbol)?;
        if symbol.is_some_and(|previous| previous != found) {
            return Err(Skip::PatternNotSymbol);
        }
        symbol = Some(found);
        if relative.is_empty() {
            whole_project = true;
        } else if !scopes.iter().any(|scope| scope == relative) {
            scopes.push(relative.to_owned());
        }
    }
    let symbol = symbol.ok_or(Skip::MissingPath)?;

    let mut args = serde_json::json!({ "query": symbol });
    if !whole_project {
        args["path_include"] = serde_json::json!(scopes);
    }
    let Range { start, end } = search.span;
    Ok(format!(
        "PowerShell file search at UTF-8 bytes {start}..{end}. Use the native command for text matches. \
         For indexed definitions in this scope, use tokensave_search {args} when available. \
         If the MCP server is serving a different checkout, add graph_root={root_json} to those arguments.",
        root_json = serde_json::json!(root)
    ))
}

/// Resolve a search path to an existing scope and to the target that
/// describes its file type. A wildcard path is scoped to its longest
/// wildcard-free directory prefix; its remaining pattern keeps the file
/// extension that language-specific checks inspect.
fn resolve_scope(base: &Path, path: SearchPath<'_>) -> Result<(PathBuf, PathBuf), Skip> {
    if !path.wildcard {
        let scope = join_components(base, path.value)
            .canonicalize()
            .map_err(|_| Skip::PathNotFound)?;
        return Ok((scope.clone(), scope));
    }
    let wildcard_at = path
        .value
        .find(POWERSHELL_WILDCARD_CHARS)
        .ok_or(Skip::PathNotFound)?;
    let prefix_end = path.value[..wildcard_at]
        .rfind(POWERSHELL_PATH_SEPARATORS)
        .map_or(0, |separator| separator + 1);
    let (prefix, pattern) = path.value.split_at(prefix_end);
    let scope = join_components(base, prefix)
        .canonicalize()
        .map_err(|_| Skip::PathNotFound)?;
    if !scope.is_dir() {
        return Err(Skip::PathNotFound);
    }
    let target = scope.join(pattern);
    Ok((scope, target))
}

/// Join a PowerShell path one component at a time. PowerShell accepts both
/// separators on every platform, while `Path::join` does not.
fn join_components(base: &Path, value: &str) -> PathBuf {
    if Path::new(value).is_absolute() {
        return PathBuf::from(value);
    }
    let mut joined = base.to_path_buf();
    for component in value
        .split(POWERSHELL_PATH_SEPARATORS)
        .filter(|component| !component.is_empty())
    {
        joined.push(component);
    }
    joined
}

fn find_search(source: &str) -> Result<Search<'_>, Skip> {
    if source.len() > POWERSHELL_MAX_COMMAND_BYTES {
        return Err(Skip::CommandTooLong);
    }

    let mut parser = Parser::new();
    parser
        .set_language(&crate::extraction::ts_provider::language("powershell"))
        .map_err(|_| Skip::GrammarUnavailable)?;
    let tree = parser.parse(source, None).ok_or(Skip::ParseError)?;
    let root = tree.root_node();
    if root.has_error() {
        // The bundled grammar does not parse every valid command, for
        // example unquoted comma-separated paths. Advice needs a faithful
        // reading of the arguments, so these commands stay native.
        return Err(Skip::ParseError);
    }
    let statements = root
        .named_children(&mut root.walk())
        .find(|node| node.kind() == "statement_list")
        .ok_or(Skip::NoSearchCommand)?;
    let mut cursor = statements.walk();
    let mut first_skip = None;
    for command in statements
        .named_children(&mut cursor)
        .filter_map(standalone_command)
    {
        if !is_search_command(command, source) {
            continue;
        }
        match search_command(command, source) {
            Ok(search) => return Ok(search),
            Err(skip) => {
                first_skip.get_or_insert(skip);
            }
        }
    }
    Err(first_skip.unwrap_or_else(|| {
        if contains_search_command(root, source) {
            Skip::SearchInPipelineOrChain
        } else {
            Skip::NoSearchCommand
        }
    }))
}

fn standalone_command(statement: Node<'_>) -> Option<Node<'_>> {
    // A single file search can be a statement in a compound command.
    // Skip pipelines, conditional chains, substitutions and nested groups.
    if statement.kind() != "pipeline" || statement.named_child_count() != 1 {
        return None;
    }
    let pipeline = statement.named_child(0)?;
    if pipeline.kind() != "pipeline_chain" || pipeline.named_child_count() != 1 {
        return None;
    }
    pipeline.named_child(0)
}

fn is_search_command(node: Node<'_>, source: &str) -> bool {
    node.kind() == "command"
        && node
            .child_by_field_name("command_name")
            .filter(|name| name.kind() == "command_name")
            .and_then(|name| source.get(name.byte_range()))
            .is_some_and(|name| {
                POWERSHELL_SEARCH_NAMES
                    .iter()
                    .any(|alias| name.eq_ignore_ascii_case(alias))
            })
}

/// Whether a search command appears anywhere, so a skipped pipeline or
/// nested search is reported as such rather than as no search at all.
fn contains_search_command(node: Node<'_>, source: &str) -> bool {
    if is_search_command(node, source) {
        return true;
    }
    let mut cursor = node.walk();
    let found = node
        .named_children(&mut cursor)
        .any(|child| contains_search_command(child, source));
    found
}

/// Resolve a parameter as PowerShell does: an exact name or alias first,
/// then a unique name prefix, ignoring case.
fn resolve_parameter(name: &str) -> Result<PowerShellParameter, Skip> {
    if name.is_empty() {
        return Err(Skip::UnsupportedParameter);
    }
    let kind_of = |full: &str| {
        POWERSHELL_SEARCH_PARAMETERS
            .iter()
            .find(|(candidate, _)| candidate.eq_ignore_ascii_case(full))
            .map(|(_, kind)| *kind)
    };
    if let Some(kind) = kind_of(name) {
        return Ok(kind);
    }
    if let Some((_, full)) = POWERSHELL_SEARCH_PARAMETER_ALIASES
        .iter()
        .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
    {
        return kind_of(full).ok_or(Skip::UnsupportedParameter);
    }
    let mut matches = POWERSHELL_SEARCH_PARAMETERS
        .iter()
        .filter(|(candidate, _)| {
            candidate
                .get(..name.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(name))
        });
    match (matches.next(), matches.next()) {
        (Some((_, kind)), None) => Ok(*kind),
        (Some(_), Some(_)) => Err(Skip::AmbiguousParameter),
        _ => Err(Skip::UnsupportedParameter),
    }
}

fn search_command<'a>(node: Node<'_>, source: &'a str) -> Result<Search<'a>, Skip> {
    let elements = node
        .child_by_field_name("command_elements")
        .ok_or(Skip::MissingPattern)?;
    let mut cursor = elements.walk();
    let mut args = elements
        .named_children(&mut cursor)
        .filter(|arg| arg.kind() != "command_argument_sep");
    let mut patterns: Option<Vec<&str>> = None;
    let mut paths: Option<Vec<SearchPath<'a>>> = None;
    let mut positional = Vec::new();
    while let Some(arg) = args.next() {
        if arg.kind() != "command_parameter" {
            positional.push(arg);
            continue;
        }
        let raw = source.get(arg.byte_range()).ok_or(Skip::ParseError)?;
        let raw = raw.strip_prefix('-').ok_or(Skip::UnsupportedParameter)?;
        let (name, colon) = match raw.strip_suffix(':') {
            Some(name) => (name, true),
            None => (raw, false),
        };
        let kind = resolve_parameter(name)?;
        match kind {
            PowerShellParameter::Unsupported => return Err(Skip::UnsupportedParameter),
            // `-Switch:$value` is a dynamic switch state.
            PowerShellParameter::Switch if colon => return Err(Skip::DynamicArgument),
            PowerShellParameter::Switch => {}
            PowerShellParameter::Value => {
                literal_values(args.next().ok_or(Skip::UnsupportedParameter)?, source)?;
            }
            PowerShellParameter::Pattern => {
                if patterns.is_some() {
                    return Err(Skip::ParameterConflict);
                }
                patterns = Some(literal_values(
                    args.next().ok_or(Skip::MissingPattern)?,
                    source,
                )?);
            }
            PowerShellParameter::Path | PowerShellParameter::LiteralPath => {
                let values = literal_values(args.next().ok_or(Skip::MissingPath)?, source)?;
                bind_paths(&mut paths, values, kind == PowerShellParameter::Path)?;
            }
        }
    }
    // PowerShell binds named parameters first, then fills `-Pattern`
    // (position 0) and `-Path` (position 1) in order.
    for arg in positional {
        let values = literal_values(arg, source)?;
        if patterns.is_none() {
            patterns = Some(values);
        } else if paths.is_none() {
            bind_paths(&mut paths, values, true)?;
        } else {
            return Err(Skip::ExtraArgument);
        }
    }
    let patterns = patterns.ok_or(Skip::MissingPattern)?;
    let [pattern] = patterns.as_slice() else {
        return Err(Skip::MultiplePatterns);
    };
    let paths = paths.ok_or(Skip::MissingPath)?;
    Ok(Search {
        span: node.byte_range(),
        pattern,
        paths,
    })
}

/// Bind `-Path` (wildcard-enabled) or `-LiteralPath` values once.
fn bind_paths<'a>(
    paths: &mut Option<Vec<SearchPath<'a>>>,
    values: Vec<&'a str>,
    wildcard: bool,
) -> Result<(), Skip> {
    if paths.is_some() {
        return Err(Skip::ParameterConflict);
    }
    *paths = Some(
        values
            .into_iter()
            .map(|value| SearchPath {
                value,
                wildcard: wildcard && value.contains(POWERSHELL_WILDCARD_CHARS),
            })
            .collect(),
    );
    Ok(())
}

/// Read one literal argument or a comma-separated array of them.
fn literal_values<'a>(node: Node<'_>, source: &'a str) -> Result<Vec<&'a str>, Skip> {
    let text = |node: Node<'_>| source.get(node.byte_range()).ok_or(Skip::ParseError);
    if node.kind() != "array_literal_expression" {
        return Ok(vec![literal(text(node)?).ok_or(Skip::DynamicArgument)?]);
    }
    let mut cursor = node.walk();
    let values = node
        .named_children(&mut cursor)
        .map(|element| literal(text(element)?).ok_or(Skip::DynamicArgument))
        .collect::<Result<Vec<_>, _>>()?;
    if values.is_empty() {
        return Err(Skip::DynamicArgument);
    }
    Ok(values)
}

/// Accept the literal subset whose value is identical to its source text
/// after removing optional quotes. Any interpolation or escapes stay native.
fn literal(raw: &str) -> Option<&str> {
    let value = if let Some(inner) = raw.strip_prefix('\'') {
        let value = inner.strip_suffix('\'')?;
        (!value.contains('\'')).then_some(value)?
    } else if let Some(inner) = raw.strip_prefix('"') {
        let value = inner.strip_suffix('"')?;
        (!value.contains(['"', '$', '\x60'])).then_some(value)?
    } else {
        (!raw.starts_with('-') && !raw.contains(['$', '\x60', '@', '(', ')', ',', '\'', '"']))
            .then_some(raw)?
    };
    (!value.is_empty()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::{find_search, resolve_parameter, SearchPath, Skip};
    use crate::hooks::constants::PowerShellParameter;

    fn paths<'a>(values: &[(&'a str, bool)]) -> Vec<SearchPath<'a>> {
        values
            .iter()
            .map(|&(value, wildcard)| SearchPath { value, wildcard })
            .collect()
    }

    #[test]
    #[allow(
        clippy::expect_used,
        reason = "the fixture must parse as a file search"
    )]
    fn finds_literal_search_and_its_span() {
        let command = "Write-Host header; sls -Pattern 'Widget' -LiteralPath './file.rs'";
        let search = find_search(command).expect("literal file search");
        assert_eq!(search.pattern, "Widget");
        assert_eq!(search.paths, paths(&[("./file.rs", false)]));
        assert_eq!(
            &command[search.span],
            "sls -Pattern 'Widget' -LiteralPath './file.rs'"
        );
    }

    #[test]
    #[allow(
        clippy::expect_used,
        reason = "each fixture must parse as a file search"
    )]
    fn binds_named_abbreviated_positional_and_array_arguments() {
        let wildcard_pair = paths(&[(r"src\*.rs", true), (r"src\**\*.rs", true)]);
        for (command, expected) in [
            (
                r"Select-String -Path 'src\*.rs', 'src\**\*.rs' -Pattern 'Widget'",
                wildcard_pair.clone(),
            ),
            (
                r"Write-Output marker; SLS -Path:'src\*.rs','src\**\*.rs' -Patt:Widget -CaseSensitive",
                wildcard_pair.clone(),
            ),
            (
                r"sls -Path 'src\*.rs', 'src\**\*.rs' Widget -SimpleMatch -ea SilentlyContinue",
                wildcard_pair,
            ),
            (
                r"Select-String -Pattern Widget src\lib.rs",
                paths(&[(r"src\lib.rs", false)]),
            ),
            (
                r"Select-String src\lib.rs -Pattern Widget",
                paths(&[(r"src\lib.rs", false)]),
            ),
            (
                r"Select-String Widget src\*.rs",
                paths(&[(r"src\*.rs", true)]),
            ),
            (
                r"Select-String Widget -LiteralPath 'src\[a].rs'",
                paths(&[(r"src\[a].rs", false)]),
            ),
            (
                r"sls Widget -PSPath src/lib.rs",
                paths(&[("src/lib.rs", false)]),
            ),
        ] {
            let search = find_search(command).expect(command);
            assert_eq!(search.pattern, "Widget", "{command}");
            assert_eq!(search.paths, expected, "{command}");
        }
    }

    #[test]
    fn issue_command_and_unparsed_arrays_stay_native_with_a_reason() {
        // #1289: the bundled grammar cannot parse unquoted comma-separated
        // paths, so these searches keep their native semantics.
        for command in [
            r#"Select-String -Path src\*.rs, src\**\*.rs -Pattern "authenticode|signed|signing""#,
            r"Select-String -Path src\a.rs,src\b.rs -Pattern Widget",
        ] {
            assert_eq!(
                find_search(command).err(),
                Some(Skip::ParseError),
                "{command}"
            );
        }
    }

    #[test]
    fn reports_why_a_search_stays_native() {
        for (command, skip) in [
            (
                "build-command 2>&1 | Select-String -Pattern 'error|Localization'",
                Skip::SearchInPipelineOrChain,
            ),
            (
                "cargo check | Select-String 'Widget'",
                Skip::SearchInPipelineOrChain,
            ),
            (
                "Select-String 'Widget' './file.rs' | Select-Object -First 1",
                Skip::SearchInPipelineOrChain,
            ),
            ("Get-ChildItem src", Skip::NoSearchCommand),
            ("Select-String $pattern './file.rs'", Skip::DynamicArgument),
            (
                "Select-String $(Get-Content pattern.txt) './file.rs'",
                Skip::DynamicArgument,
            ),
            ("Select-String 'unterminated", Skip::ParseError),
            ("Select-String -Pa Widget src", Skip::AmbiguousParameter),
            (
                "Select-String -Pattern Widget -Path src -Include *.rs",
                Skip::UnsupportedParameter,
            ),
            (
                "Select-String -Pattern Widget -Path src -NotMatch",
                Skip::UnsupportedParameter,
            ),
            (
                "Select-String -Pattern Widget -Path src -Bogus",
                Skip::UnsupportedParameter,
            ),
            (
                "Select-String -Pattern Widget -Path src -CaseSensitive:$false",
                Skip::DynamicArgument,
            ),
            (
                "Select-String -Pattern 'Widget', 'Gadget' -Path src",
                Skip::MultiplePatterns,
            ),
            ("Select-String -Pattern Widget", Skip::MissingPath),
            (
                "Select-String -Path src -LiteralPath lib",
                Skip::ParameterConflict,
            ),
            ("Select-String Widget src extra", Skip::ExtraArgument),
        ] {
            assert_eq!(find_search(command).err(), Some(skip), "{command}");
        }
    }

    #[test]
    fn resolves_parameters_like_powershell() {
        assert_eq!(
            resolve_parameter("pattern"),
            Ok(PowerShellParameter::Pattern)
        );
        assert_eq!(resolve_parameter("Patt"), Ok(PowerShellParameter::Pattern));
        assert_eq!(resolve_parameter("Pat"), Err(Skip::AmbiguousParameter));
        assert_eq!(resolve_parameter("Path"), Ok(PowerShellParameter::Path));
        assert_eq!(
            resolve_parameter("lp"),
            Ok(PowerShellParameter::LiteralPath)
        );
        assert_eq!(resolve_parameter("Li"), Err(Skip::AmbiguousParameter));
        assert_eq!(resolve_parameter("P"), Err(Skip::AmbiguousParameter));
        assert_eq!(resolve_parameter(""), Err(Skip::UnsupportedParameter));
    }

    #[allow(
        clippy::unwrap_used,
        clippy::expect_used,
        reason = "test fixtures must be created"
    )]
    mod scopes {
        use super::super::{classify, Skip};
        use crate::hooks::HookEnv;

        fn project() -> (tempfile::TempDir, HookEnv) {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            std::fs::create_dir_all(root.join("src").join("nested")).unwrap();
            std::fs::write(root.join("src").join("lib.rs"), "pub fn widget() {}").unwrap();
            std::fs::create_dir_all(root.join("docs")).unwrap();
            let env = HookEnv {
                in_tokensave_project: true,
                project_root: Some(root.clone()),
                cwd: Some(root),
                session_id: None,
                ..HookEnv::default()
            };
            (tmp, env)
        }

        fn query(advice: &str) -> serde_json::Value {
            let start = advice.find('{').expect("arguments");
            let mut stream = serde_json::Deserializer::from_str(&advice[start..])
                .into_iter::<serde_json::Value>();
            stream.next().expect("one object").expect("valid JSON")
        }

        #[test]
        fn wildcard_paths_scope_to_their_directory_prefixes() {
            let (_tmp, env) = project();
            let advice = classify(
                r"Select-String -Path 'src\*.rs', 'docs/*.md', 'src/**/*.rs' -Pattern Widget",
                &env,
            )
            .expect("advice");
            assert_eq!(
                query(&advice),
                serde_json::json!({ "query": "Widget", "path_include": ["src", "docs"] })
            );

            let advice = classify("sls widget *.rs", &env).expect("advice");
            assert_eq!(query(&advice), serde_json::json!({ "query": "widget" }));
        }

        #[test]
        fn non_equivalent_searches_and_opt_outs_stay_native() {
            let (_tmp, env) = project();
            for (command, skip) in [
                (
                    r#"Select-String -Path 'src\*.rs', 'src\**\*.rs' -Pattern "authenticode|signed|signing""#,
                    Skip::PatternNotSymbol,
                ),
                ("Select-String 'Wid.et' src", Skip::PatternNotSymbol),
                ("Select-String Widget 'missing/*.rs'", Skip::PathNotFound),
                ("Select-String Widget '../*.rs'", Skip::PathOutsideProject),
            ] {
                assert_eq!(classify(command, &env).err(), Some(skip), "{command}");
            }
            let disabled = HookEnv {
                disable_grep_hook: true,
                ..env.clone()
            };
            assert_eq!(
                classify("Select-String Widget src", &disabled).err(),
                Some(Skip::HookDisabled)
            );
            let unindexed = HookEnv {
                in_tokensave_project: false,
                ..env
            };
            assert_eq!(
                classify("Select-String Widget src", &unindexed).err(),
                Some(Skip::ProjectIndexUnavailable)
            );
        }
    }
}
