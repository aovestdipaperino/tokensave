//! Phrase tables for the Agent/Task prompt classifier in `hooks.rs`.
//!
//! All entries are lowercase: the classifier lowercases the prompt (ASCII)
//! before matching.

/// Phrases that only describe code research, so they redirect an untyped
/// agent on their own.
pub(super) const CODE_RESEARCH_PHRASES: &[&str] = &[
    "codebase structure",
    "codebase architecture",
    "codebase overview",
    "source files contents",
    "entire codebase",
    "call graph",
    "call path",
    "call chain",
    "symbol relat",
    "symbol lookup",
    "who calls",
    "callers of",
    "callees of",
];

/// Generic reading or exploration phrases. They also describe non-code work
/// (for example "read every listed file" for OCR text, #1078), so they
/// redirect only when the prompt also contains a [`CODE_CONTEXT_WORDS`] word.
pub(super) const GENERIC_EXPLORATION_PHRASES: &[&str] = &[
    "explore",
    "read every",
    "full contents",
    "architecture and structure",
];

/// Whole words that tie a generic exploration phrase to source code. Matched
/// as complete words, so "decode" or "classify" do not count as "code" or
/// "class".
pub(super) const CODE_CONTEXT_WORDS: &[&str] = &[
    "code",
    "codebase",
    "source",
    "sources",
    "src",
    "repo",
    "repository",
    "function",
    "functions",
    "method",
    "methods",
    "symbol",
    "symbols",
    "class",
    "classes",
    "module",
    "modules",
    "struct",
    "structs",
    "crate",
    "crates",
    "package",
    "packages",
    "implementation",
    "implementations",
];

/// Commands and short options recognized by Claude's Bash search advice.
pub(super) const BASH_ADVISORY_GREP_TOOLS: &[&str] = &["grep", "rg", "ag"];
pub(super) const BASH_ADVISORY_GREP_FLAGS: &str = "nrRw";

/// Variable declaration prefixes understood by Claude's Bash search advice.
pub(super) const JS_VARIABLE_DECLARATION_KEYWORDS: &[&str] = &["const", "let", "var"];

/// Restores native Grep redirects for Claude Code sessions that require them.
pub(super) const CLAUDE_STRICT_GREP_ENV: &str = "TOKENSAVE_CLAUDE_STRICT_GREP";

// C# keywords that can appear alone in text searches. Contextual keywords
// may also name symbols, so an unqualified search in C# stays native.
pub(super) const CSHARP_SEARCH_KEYWORDS: &[&str] = &[
    "abstract",
    "as",
    "async",
    "await",
    "base",
    "bool",
    "break",
    "by",
    "byte",
    "case",
    "catch",
    "char",
    "checked",
    "class",
    "const",
    "continue",
    "decimal",
    "default",
    "delegate",
    "do",
    "double",
    "else",
    "enum",
    "event",
    "explicit",
    "extern",
    "false",
    "finally",
    "fixed",
    "float",
    "for",
    "foreach",
    "from",
    "get",
    "global",
    "goto",
    "group",
    "if",
    "implicit",
    "in",
    "init",
    "int",
    "interface",
    "internal",
    "into",
    "is",
    "join",
    "let",
    "lock",
    "long",
    "nameof",
    CSHARP_NAMESPACE_KEYWORD,
    "new",
    "null",
    "object",
    "operator",
    "orderby",
    "out",
    "override",
    "params",
    "partial",
    "private",
    "protected",
    "public",
    "readonly",
    "record",
    "ref",
    "required",
    "return",
    "sbyte",
    "sealed",
    "select",
    "set",
    "short",
    "sizeof",
    "stackalloc",
    "static",
    "string",
    "struct",
    "switch",
    "this",
    "throw",
    "true",
    "try",
    "typeof",
    "uint",
    "ulong",
    "unchecked",
    "unsafe",
    "ushort",
    "using",
    "value",
    "var",
    "virtual",
    "void",
    "volatile",
    "when",
    "where",
    "while",
    "with",
    "yield",
];
pub(super) const CSHARP_SEARCH_TYPES: &[&str] = &["cs", "csharp"];

pub(super) const CSHARP_NAMESPACE_KEYWORD: &str = "namespace";

pub(super) const POWERSHELL_MAX_COMMAND_BYTES: usize = 8 * 1024;
pub(super) const POWERSHELL_SEARCH_NAMES: &[&str] = &["Select-String", "sls"];
pub(super) const POWERSHELL_SHELL_NAMES: &[&str] =
    &["powershell", "powershell.exe", "pwsh", "pwsh.exe"];

/// How the advisory `Select-String` classifier treats a bound parameter (#1289).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PowerShellParameter {
    /// `-Pattern`: the searched text.
    Pattern,
    /// `-Path`: paths that may contain wildcards.
    Path,
    /// `-LiteralPath`: paths taken verbatim.
    LiteralPath,
    /// A switch that does not change which definitions the search can find.
    Switch,
    /// A parameter whose literal value does not change which files are read
    /// or which lines match a single identifier.
    Value,
    /// A parameter that changes matching, input or path filtering semantics,
    /// or has side effects. The search stays native without advice.
    Unsupported,
}

/// `Select-String` parameters plus the PowerShell common parameters, so that
/// abbreviated names resolve, or are found to be ambiguous, as in PowerShell.
pub(super) const POWERSHELL_SEARCH_PARAMETERS: &[(&str, PowerShellParameter)] = &[
    ("AllMatches", PowerShellParameter::Switch),
    ("CaseSensitive", PowerShellParameter::Switch),
    ("Context", PowerShellParameter::Value),
    ("Culture", PowerShellParameter::Unsupported),
    ("Debug", PowerShellParameter::Switch),
    ("Encoding", PowerShellParameter::Value),
    ("ErrorAction", PowerShellParameter::Value),
    ("ErrorVariable", PowerShellParameter::Unsupported),
    ("Exclude", PowerShellParameter::Unsupported),
    ("Include", PowerShellParameter::Unsupported),
    ("InformationAction", PowerShellParameter::Value),
    ("InformationVariable", PowerShellParameter::Unsupported),
    ("InputObject", PowerShellParameter::Unsupported),
    ("List", PowerShellParameter::Switch),
    ("LiteralPath", PowerShellParameter::LiteralPath),
    ("NoEmphasis", PowerShellParameter::Switch),
    ("NotMatch", PowerShellParameter::Unsupported),
    ("OutBuffer", PowerShellParameter::Value),
    ("OutVariable", PowerShellParameter::Unsupported),
    ("Path", PowerShellParameter::Path),
    ("Pattern", PowerShellParameter::Pattern),
    ("PipelineVariable", PowerShellParameter::Unsupported),
    ("ProgressAction", PowerShellParameter::Value),
    ("Quiet", PowerShellParameter::Switch),
    ("Raw", PowerShellParameter::Switch),
    ("SimpleMatch", PowerShellParameter::Switch),
    ("Verbose", PowerShellParameter::Switch),
    ("WarningAction", PowerShellParameter::Value),
    ("WarningVariable", PowerShellParameter::Unsupported),
];

/// Parameter aliases, which PowerShell matches exactly rather than by prefix.
pub(super) const POWERSHELL_SEARCH_PARAMETER_ALIASES: &[(&str, &str)] = &[
    ("db", "Debug"),
    ("ea", "ErrorAction"),
    ("ev", "ErrorVariable"),
    ("infa", "InformationAction"),
    ("iv", "InformationVariable"),
    ("LP", "LiteralPath"),
    ("ob", "OutBuffer"),
    ("ov", "OutVariable"),
    ("proga", "ProgressAction"),
    ("PSPath", "LiteralPath"),
    ("pv", "PipelineVariable"),
    ("vb", "Verbose"),
    ("wa", "WarningAction"),
    ("wv", "WarningVariable"),
];

/// Characters that make a `-Path` value a wildcard pattern.
pub(super) const POWERSHELL_WILDCARD_CHARS: [char; 3] = ['*', '?', '['];
/// Separators PowerShell accepts between path components.
pub(super) const POWERSHELL_PATH_SEPARATORS: [char; 2] = ['/', '\\'];
/// GNU grep short switches that take no argument and can precede `-r` or `-R` in a cluster.
pub(super) const GREP_NO_VALUE_FLAGS: &str = "EFGPVabchilnorsvwxzHLRZqI";

/// Antigravity `PreToolUse` protojson field names and decision values (#1262).
pub(super) const ANTIGRAVITY_HOOK_EVENT_KEY: &str = "hookEventName";
pub(super) const ANTIGRAVITY_PRE_TOOL_USE_EVENT: &str = "PreToolUse";
pub(super) const ANTIGRAVITY_TOOL_CALL_KEY: &str = "toolCall";
pub(super) const ANTIGRAVITY_TOOL_NAME_KEY: &str = "name";
pub(super) const ANTIGRAVITY_TOOL_ARGS_KEY: &str = "args";
pub(super) const ANTIGRAVITY_RUN_COMMAND_TOOL: &str = "run_command";
pub(super) const ANTIGRAVITY_COMMAND_LINE_ARG: &str = "CommandLine";
pub(super) const ANTIGRAVITY_DECISION_KEY: &str = "decision";
pub(super) const ANTIGRAVITY_DECISION_ALLOW: &str = "allow";
pub(super) const ANTIGRAVITY_DECISION_DENY: &str = "deny";
pub(super) const ANTIGRAVITY_REASON_KEY: &str = "reason";

/// Codex hook-event key naming the tool call a `PreToolUse` event belongs to.
pub(super) const CODEX_TOOL_USE_ID_KEY: &str = "tool_use_id";
/// Longest `tool_use_id` a claim accepts; longer ids are not deduplicated.
pub(super) const CODEX_MAX_TOOL_USE_ID_LEN: usize = 256;
/// Directory in the project state directory holding Codex tool-call claims
/// (#1179).
pub(super) const CODEX_CLAIMS_DIRNAME: &str = "codex-hook-claims";
/// Hex digits of the SHA-256 digest used as a claim's file name.
pub(super) const CODEX_CLAIM_NAME_HEX_LEN: usize = 32;
/// Age after which a claim is removed. Hook processes for one call run within
/// seconds of each other.
pub(super) const CODEX_CLAIM_TTL: std::time::Duration = std::time::Duration::from_mins(10);
/// Most claim-directory entries one hook call examines while removing expired
/// claims.
pub(super) const CODEX_CLAIM_SWEEP_LIMIT: usize = 64;
