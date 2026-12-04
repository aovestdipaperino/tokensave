//! Resolves extracted references against borrowed graph-node indexes.
use std::collections::{HashMap, HashSet};
use std::path::Path;

mod frameworks;

use super::constants::{
    CONFIDENCE_FLOOR, DIRECTORY_MODULE_STEMS, MAX_SCOPE_OWNER_DEPTH, RELATIVE_PATH_SEGMENTS,
    RUST_EXTERNAL_ROOTS, SAME_FILE_BLOCKLIST_CONFIDENCE, SCORED_MATCH_CONFIDENCE, SELF_RECEIVERS,
    SELF_TYPE, SWIFT_MAX_INHERITANCE_DEPTH, SWIFT_PACKAGE_MANIFEST, SWIFT_SPM_SOURCES_DIR,
    SWIFT_SPM_TESTS_DIR, SWIFT_STDLIB_METHODS, SWIFT_TYPED,
};
use crate::extraction::swift_constants::SWIFT_TRAILING_CLOSURE_LABEL;
use crate::types::{
    AmbiguousCall, Edge, EdgeKind, Node, NodeKind, ResolutionResult, ResolvedBy, ResolvedRef,
    UnresolvedRef, Visibility,
};

/// Whether a name-only match needs evidence that the target is visible.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reachability {
    Required,
    Unrestricted,
}

/// Whether a typed-receiver step consumes an awaited task result.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ResultUse {
    Direct,
    Awaited,
}

/// Names that are too common to resolve across files reliably.
/// These are standard library types, trait methods, and ubiquitous constructors
/// that create false edges when matched by name alone.
const CROSS_FILE_BLOCKLIST: &[&str] = &[
    // Rust std types / prelude
    "Result",
    "Option",
    "String",
    "Vec",
    "Box",
    "Arc",
    "Rc",
    "Ok",
    "Err",
    "Some",
    "None",
    // Ubiquitous trait methods
    "fmt",
    "format",
    "display",
    "to_string",
    "clone",
    "clone_from",
    "default",
    "from",
    "into",
    "try_from",
    "try_into",
    "new",
    "build",
    "builder",
    "parse",
    "from_str",
    "eq",
    "ne",
    "cmp",
    "partial_cmp",
    "hash",
    "next",
    "iter",
    "into_iter",
    "drop",
    "deref",
    "deref_mut",
    "as_ref",
    "as_mut",
    "borrow",
    "borrow_mut",
    "read",
    "write",
    "flush",
    "close",
    "len",
    "is_empty",
    "contains",
    "push",
    "pop",
    "insert",
    "remove",
    "get",
    "unwrap",
    "expect",
    "map",
    "and_then",
    "or_else",
    "unwrap_or",
    // Common test/assertion names
    "assert",
    "assert_eq",
    "assert_ne",
    "debug_assert",
    // Common patterns matched across files
    "run",
    "start",
    "stop",
    "init",
    "setup",
    // Stdlib method names that collide with user-defined functions
    "status",
    "modified",
    "output",
    "exists",
    "join",
    "display",
    "to_owned",
    "collect",
    "filter",
    "find",
    "take",
    "skip",
    "count",
    "sum",
    "max",
    "min",
    "sort",
    "extend",
    "chain",
    "zip",
    "enumerate",
    "flatten",
    "open",
    "create",
    "metadata",
    "canonicalize",
    "spawn",
    "wait",
    "send",
    "recv",
    "lock",
    "try_lock",
];

/// Strip an optional trailing Swift parameter-label selector `(label1:label2:)`
/// when every character inside parentheses matches valid Swift selector labels.
pub(super) fn split_swift_call_selector(name: &str) -> (&str, Option<Vec<&str>>) {
    let Some(stripped) = name.strip_suffix(')') else {
        return (name, None);
    };
    let Some((base, inner)) = stripped.rsplit_once('(') else {
        return (name, None);
    };
    if base.is_empty()
        || inner.is_empty()
        || !inner.ends_with(':')
        || !inner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b':')
    {
        return (name, None);
    }
    let labels: Vec<&str> = inner.trim_end_matches(':').split(':').collect();
    (base, Some(labels))
}

/// Returns the trailing "simple" name of a possibly-qualified reference:
/// the last segment after the final `::` (Rust/C++/PHP path) or `.`
/// (Python/TS/JS/Java/Swift receiver call), stripping any trailing Swift
/// argument-label selector `(label1:label2:)`.
pub fn simple_ref_name(name: &str) -> &str {
    let (base, _) = split_swift_call_selector(name);
    let after_path = base.rsplit("::").next().unwrap_or(base);
    after_path.rsplit('.').next().unwrap_or(after_path)
}

fn qualified_name_without_file_prefix(node: &Node) -> &str {
    let mut name = node.qualified_name.as_str();
    while let Some(unqualified) = name
        .strip_prefix(&node.file_path)
        .and_then(|name| name.strip_prefix("::"))
    {
        name = unqualified;
    }
    name
}

fn split_ruby_receiver_call(reference_name: &str) -> Option<(&str, &str)> {
    let separators = ["&.", ".", "::"];
    let (index, separator) = separators
        .iter()
        .filter_map(|separator| {
            reference_name.rfind(separator).and_then(|index| {
                if *separator == "." && reference_name[..index].ends_with('&') {
                    None
                } else {
                    Some((index, *separator))
                }
            })
        })
        .max_by_key(|(index, _)| *index)?;
    let receiver = &reference_name[..index];
    let method_name = &reference_name[index + separator.len()..];
    (!receiver.is_empty() && !method_name.is_empty()).then_some((receiver, method_name))
}

/// Removes redundant bare-name Go call edges left beside an import-path
/// selector resolution (#153 Bug 1).
///
/// The Go extractor emits two refs for a selector call `pkg.Fn()`: the selector
/// `pkg.Fn` and a bare-name sibling `Fn`, both at the same call position. Once
/// `pkg.Fn` resolves through its in-scope import path (`go-selector-import`),
/// the sibling is redundant; left in, it falls back to a name-keyed tie-break
/// and dumps a phantom edge onto whichever same-named definition wins. Dropping
/// the sibling makes a package-qualified call contribute exactly one edge — the
/// correct one — without touching genuine bare calls or receiver-method
/// fallbacks, whose qualifier is not a known import.
fn suppress_go_selector_bare_siblings(resolved: &mut Vec<ResolvedRef>) {
    // Sites where a selector resolved by import path, keyed on the exact call
    // position plus the callee's bare name (the selector's trailing segment) —
    // precisely the identity the sibling bare-name ref carries.
    let suppressed: HashSet<CallSite<'_>> = resolved
        .iter()
        .filter(|r| r.resolved_by == "go-selector-import")
        .filter_map(|r| {
            let bare = r.original.reference_name.rsplit('.').next()?;
            Some(CallSite::from_reference(&r.original, bare))
        })
        .collect();
    if suppressed.is_empty() {
        return;
    }
    // A bare-name ref (no `.`) sitting on a suppressed site is the phantom
    // sibling; everything else — including the selector ref itself — is kept.
    let keep: Vec<bool> = resolved
        .iter()
        .map(|r| {
            r.original.reference_name.contains('.')
                || !suppressed.contains(&CallSite::from_reference(
                    &r.original,
                    &r.original.reference_name,
                ))
        })
        .collect();
    drop(suppressed);
    let mut idx = 0;
    resolved.retain(|_| {
        let k = keep[idx];
        idx += 1;
        k
    });
}

/// `resolved_by` tag of a `GDScript` call resolved through its receiver's type.
const GDSCRIPT_TYPED: &str = "gdscript-typed-receiver";

/// `resolved_by` for the trailing segment of a dotted receiver call
/// (`recv.method`), where nothing is known about the receiver.
const SIMPLE_NAME_MATCH: &str = "simple-name-match";

/// `resolved_by` for the trailing segment of a `::` path (`module::name`,
/// `Self::name`) whose full path matched no qualified name. Kept apart from
/// [`SIMPLE_NAME_MATCH`] (#544): a path names a declaration, while a dotted
/// receiver may be a value of any type, so the two fallbacks are not equally
/// trustworthy.
const PATH_TAIL_MATCH: &str = "path-tail-match";

/// `GDScript` is deliberately absent from [`lang_from_path`]: a `.gd` call into
/// a godot-cpp method (#269) relies on the cross-language confidence that an
/// unknown language gets, so the tag would drop those edges.
///
/// Case-insensitive, to agree with the SQL side, which selects `.gd` rows with
/// `LIKE '%.gd'` (ASCII case-insensitive in `SQLite`).
pub fn is_gdscript(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("gd"))
}

/// `resolved_by` tag of a C# call resolved through its receiver's type (#642).
const CSHARP_TYPED: &str = "csharp-typed-receiver";

/// Prefix of a C# typed-receiver root that is a bare identifier the
/// extractor could not type (`@Coordinator::RefreshAsync`, #670). The
/// resolver reads it as C# reads a simple name: a field or property of the
/// caller's type, inherited ones included, and failing that a class name.
pub const CSHARP_SIMPLE_NAME_ROOT: &str = "@";

/// True for a C# source path. Case-insensitive, like [`is_gdscript`].
pub fn is_csharp(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("cs"))
}

/// True for a Swift source path. Case-insensitive, like [`is_gdscript`].
pub fn is_swift(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("swift"))
}

/// True when a file's `calls` refs holding `::` are typed-receiver type
/// expressions (`Type[::step]*::method`): `GDScript` (#597), C# (#642), and Swift.
pub fn has_typed_receiver_refs(path: &str) -> bool {
    is_gdscript(path) || is_csharp(path) || is_swift(path)
}

fn is_typed_receiver_tag(tag: &str) -> bool {
    tag == GDSCRIPT_TYPED || tag == CSHARP_TYPED || tag == SWIFT_TYPED
}

/// A call site: caller, file, line, column, and the method's bare name.
#[derive(PartialEq, Eq, Hash)]
struct CallSite<'reference> {
    caller: &'reference str,
    file_path: &'reference str,
    line: u32,
    column: u32,
    bare_name: &'reference str,
}

impl<'reference> CallSite<'reference> {
    fn from_reference(reference: &'reference UnresolvedRef, bare_name: &'reference str) -> Self {
        Self {
            caller: &reference.from_node_id,
            file_path: &reference.file_path,
            line: reference.line,
            column: reference.column,
            bare_name,
        }
    }
}

/// Call sites where a typed-receiver ref resolved, keyed like the sibling
/// refs and ambiguity records they make redundant. The column is part of the
/// key: the typed ref and its sibling share the call node's position, while a
/// different same-named call on the same line (`given.subscribe(subscribe(1))`)
/// does not, and must keep its own edge or ambiguity record.
fn gdscript_typed_sites(resolved: &[ResolvedRef]) -> HashSet<CallSite<'_>> {
    resolved
        .iter()
        .filter(|r| {
            is_typed_receiver_tag(&r.resolved_by) && r.original.reference_kind == EdgeKind::Calls
        })
        .map(|r| CallSite::from_reference(&r.original, simple_ref_name(&r.original.reference_name)))
        .collect()
}

/// Drops the receiver-qualified sibling of a `GDScript` call whose typed ref
/// resolved (#597).
///
/// The extractor records both `recv.method` and `Type::method` for a typed
/// receiver. Once the typed one resolves, the name-based sibling can only
/// agree with it (the same edge, collapsed by the unique index) or disagree
/// by binding a same-named method the receiver's type does not have — for
/// instance one in the caller's own file, which scoring favours. Either way
/// the typed answer is the one to keep.
fn suppress_gdscript_typed_siblings(resolved: &mut Vec<ResolvedRef>) {
    let keep: Vec<bool> = {
        let sites = gdscript_typed_sites(resolved);
        if sites.is_empty() {
            return;
        }
        resolved
            .iter()
            .map(|r| {
                is_typed_receiver_tag(&r.resolved_by)
                    || r.original.reference_kind != EdgeKind::Calls
                    || !sites.contains(&CallSite::from_reference(
                        &r.original,
                        simple_ref_name(&r.original.reference_name),
                    ))
            })
            .collect()
    };
    let mut idx = 0;
    resolved.retain(|_| {
        let k = keep[idx];
        idx += 1;
        k
    });
}

/// The class a `GDScript` declaration names after `extends`, when it is a class
/// name rather than a `"res://..."` path. Read from the class node's
/// signature, which the extractor writes as `class_name X extends Y` or
/// `class X extends Y:`.
fn gdscript_extends(signature: &str) -> Option<&str> {
    let (_, rest) = signature.split_once(" extends ")?;
    let base = rest
        .trim()
        .split(|c: char| c.is_whitespace() || c == ':')
        .next()?;
    is_gdscript_ident(base).then_some(base)
}

/// The declared return type of a `GDScript` function signature
/// (`func f(...) -> T`), when it is a class name. `void` has no members.
fn gdscript_return_type(signature: &str) -> Option<&str> {
    let (_, ty) = signature.rsplit_once("->")?;
    let ty = ty.trim().trim_end_matches(':').trim();
    (is_gdscript_ident(ty) && ty != "void").then_some(ty)
}

/// The declared type of a `GDScript` member variable signature
/// (`[@annotation] var name: T [= v]`), when it is a class name. `:=` infers
/// the type from the initializer, which the signature line does not type.
fn gdscript_field_type(signature: &str) -> Option<&str> {
    let (_, rest) = signature.split_once("var ")?;
    let rest = rest.trim_start();
    let after_name = rest.trim_start_matches(|c: char| c.is_alphanumeric() || c == '_');
    let after_colon = after_name.trim_start().strip_prefix(':')?;
    if after_colon.starts_with('=') {
        return None;
    }
    let after_colon = after_colon.trim_start();
    let end = after_colon
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(after_colon.len());
    let (ty, rest) = after_colon.split_at(end);
    // `Array[T]` and `Outer.Inner` are not a plain class lookup.
    let plain = !rest.starts_with('[') && !rest.starts_with('.');
    (plain && is_gdscript_ident(ty)).then_some(ty)
}

fn is_gdscript_ident(s: &str) -> bool {
    let mut chars = s.chars();
    chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_')
}

/// Whether `path` is an ERB or Slim template, indexed as Ruby.
fn is_ruby_template(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("erb") || ext.eq_ignore_ascii_case("slim"))
}

/// Whether a Ruby callable is something a view template can call bare.
/// See `try_ruby_template_helper_match` for the rationale.
fn is_ruby_template_helper(node: &Node) -> bool {
    if lang_from_path(&node.file_path) != "ruby" {
        return false;
    }
    match node.kind {
        NodeKind::Function => true,
        NodeKind::Method => {
            if node
                .file_path
                .split('/')
                .any(|segment| segment == "helpers")
            {
                return true;
            }
            // Qualified names start with the file path, sometimes twice.
            let mut scope = node.qualified_name.as_str();
            while let Some(rest) = scope
                .strip_prefix(node.file_path.as_str())
                .and_then(|rest| rest.strip_prefix("::"))
            {
                scope = rest;
            }
            let mut segments: Vec<&str> = scope.split("::").collect();
            segments.pop();
            segments
                .iter()
                .any(|s| s.ends_with("Helper") || *s == "ApplicationController")
        }
        _ => false,
    }
}

/// Callable node kinds a `GDScript` method lookup accepts.
fn is_gdscript_callable(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Function | NodeKind::Method | NodeKind::Constructor
    )
}

/// The indexed `File` node a relative JS/TS import specifier names, if any.
fn first_indexed_candidate<'n>(
    file_nodes: &HashMap<&str, &'n Node>,
    importer: &str,
    specifier: &str,
) -> Option<&'n Node> {
    super::js_specifier::relative_module_candidates(importer, specifier)
        .iter()
        .find_map(|path| file_nodes.get(path.as_str()).copied())
}

/// Callable node kinds a C# member lookup accepts.
fn is_csharp_callable(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Method | NodeKind::Function | NodeKind::Constructor
    )
}

/// Field and property node kinds a C# member-step lookup accepts.
fn is_csharp_data_member(kind: &NodeKind) -> bool {
    matches!(kind, NodeKind::Field | NodeKind::CSharpProperty)
}

pub(super) fn xaml_reference_name<'a>(path: &str, reference: &'a str) -> Option<&'a str> {
    let extension = Path::new(path).extension()?.to_str()?;
    if extension.eq_ignore_ascii_case("xaml") || extension.eq_ignore_ascii_case("axaml") {
        reference.strip_prefix("xaml::")
    } else {
        None
    }
}

/// True for a C# type declaration a typed-receiver lookup can step into.
fn is_csharp_type(node: &Node) -> bool {
    matches!(
        node.kind,
        NodeKind::Class
            | NodeKind::InnerClass
            | NodeKind::Struct
            | NodeKind::Interface
            | NodeKind::Record
    ) && is_csharp(&node.file_path)
}

/// A C# type expression reduced to the class name a lookup can use: no
/// namespace or alias qualifier, type arguments, array rank or nullability.
/// `global::A.B.Writer<T>[]?` -> `Writer`. `None` for a tuple, pointer or
/// anything else that is not a plain name.
pub fn csharp_type_name(raw: &str) -> Option<&str> {
    let s = raw.trim();
    let s = s.strip_prefix("global::").unwrap_or(s);
    let end = s
        .find(|c: char| matches!(c, '<' | '[' | '(' | '?' | '*') || c.is_whitespace())
        .unwrap_or(s.len());
    let s = s[..end].rsplit(['.', ':']).next()?;
    let mut chars = s.chars();
    let ident = chars.next().is_some_and(|c| c.is_alphabetic() || c == '_')
        && chars.all(|c| c.is_alphanumeric() || c == '_');
    (ident && s != "var").then_some(s)
}

/// The type written before declaration `name` in a C# signature: a method's
/// return type, a field's or property's type. The name is found at bracket
/// depth 0, so attribute arguments and parameter lists cannot match.
fn csharp_declared_type<'s>(signature: &'s str, name: &str) -> Option<&'s str> {
    let bytes = signature.as_bytes();
    let mut depth = 0i32;
    for i in 0..bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'<' | b'{' => depth += 1,
            b')' | b']' | b'>' | b'}' => depth -= 1,
            _ => {}
        }
        if depth != 0 || !bytes[i..].starts_with(name.as_bytes()) {
            continue;
        }
        let before_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
        let after_ok = bytes.get(i + name.len()).is_none_or(|c| {
            matches!(c, b'(' | b'<' | b';' | b'=' | b',' | b'{') || c.is_ascii_whitespace()
        });
        if before_ok && after_ok {
            return preceding_type_token(signature.get(..i)?);
        }
    }
    None
}

/// The last whitespace-separated token of `s`, keeping bracketed type
/// arguments whole (`Task<Dictionary<string, int>>`).
fn preceding_type_token(s: &str) -> Option<&str> {
    let s = s.trim_end();
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    let mut start = bytes.len();
    let reversed_bytes = bytes.iter().enumerate().rev();
    for (i, &c) in reversed_bytes {
        match c {
            b')' | b']' | b'>' => depth += 1,
            b'(' | b'[' | b'<' => depth -= 1,
            _ => {}
        }
        if depth == 0 && c.is_ascii_whitespace() {
            break;
        }
        start = i;
    }
    s.get(start..).filter(|t| !t.is_empty())
}

/// The type argument of `Task<T>` / `ValueTask<T>`, the value an `await`
/// produces.
fn unwrap_task(ty: &str) -> Option<&str> {
    if !matches!(csharp_type_name(ty), Some("Task" | "ValueTask")) {
        return None;
    }
    let (_, inner) = ty.split_once('<')?;
    Some(inner.trim_end().strip_suffix('>')?.trim())
}

/// The base types named in a C# type declaration signature
/// (`class A(int x) : Base<T>, IFoo where T : new()` -> `Base`, `IFoo`).
fn csharp_bases(signature: &str) -> Vec<&str> {
    let bytes = signature.as_bytes();
    let mut depth = 0i32;
    let mut colon = None;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' | b'<' | b'{' => depth += 1,
            b')' | b']' | b'>' | b'}' => depth -= 1,
            b':' if bytes.get(i + 1) == Some(&b':') => i += 1,
            b':' if depth == 0 => {
                colon = Some(i);
                break;
            }
            b'w' if depth == 0
                && bytes[i..].starts_with(b"where")
                && i > 0
                && bytes[i - 1].is_ascii_whitespace() =>
            {
                return Vec::new();
            }
            _ => {}
        }
        i += 1;
    }
    let Some(colon) = colon else {
        return Vec::new();
    };
    let rest = signature.get(colon + 1..).unwrap_or("");
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let rb = rest.as_bytes();
    for (j, &c) in rb.iter().enumerate() {
        match c {
            b'(' | b'[' | b'<' => depth += 1,
            b')' | b']' | b'>' => depth -= 1,
            _ => {}
        }
        let at_where =
            depth == 0 && rb[j..].starts_with(b"where") && j > 0 && rb[j - 1].is_ascii_whitespace();
        if depth == 0 && (c == b',' || at_where) {
            out.extend(rest.get(start..j).and_then(csharp_type_name));
            start = j + 1;
            if at_where {
                return out;
            }
        }
    }
    out.extend(rest.get(start..).and_then(csharp_type_name));
    out
}

/// Ubiquitous .NET BCL / Object / Collection / DI method names that must not
/// fuzzy-bind by bare name when the C# receiver's static type is unresolved.
const CSHARP_BCL_COMMON_METHODS: &[&str] = &[
    "Add",
    "Append",
    "Clear",
    "Close",
    "Contains",
    "Count",
    "Dispose",
    "DisposeAsync",
    "Equals",
    "FirstOrDefault",
    "Format",
    "GetHashCode",
    "GetRequiredService",
    "GetService",
    "GetType",
    "Open",
    "Parse",
    "Read",
    "Remove",
    "Select",
    "ToArray",
    "ToList",
    "ToString",
    "TryParse",
    "Where",
    "Write",
];

/// External C# / .NET BCL and common ecosystem namespace prefixes that must not
/// resolve to unrelated in-project symbols via trailing-segment fallback.
const CSHARP_EXTERNAL_NAMESPACE_PREFIXES: &[&str] = &[
    "System",
    "Microsoft",
    "Xunit",
    "NUnit",
    "NLog",
    "Newtonsoft",
    "FluentValidation",
    "ClosedXML",
];

fn is_external_csharp_namespace(name: &str) -> bool {
    CSHARP_EXTERNAL_NAMESPACE_PREFIXES.iter().any(|prefix| {
        name == *prefix
            || name
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// Infer a coarse language tag from a file path extension.
fn lang_from_path(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "rs" => "rust",
        "go" => "go",
        "py" | "pyi" => "python",
        "js" | "jsx" | "mjs" | "cjs" => "javascript",
        "ts" | "tsx" | "mts" | "cts" => "typescript",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "swift" => "swift",
        "c" | "h" => "c",
        "cpp" | "cc" | "cxx" | "hpp" | "hxx" | "hh" | "inl" | "ipp" | "tcc" => "cpp",
        "cs" => "csharp",
        "rb" | "rake" | "erb" | "slim" => "ruby",
        "php" => "php",
        "scala" | "sc" => "scala",
        "dart" => "dart",
        "lua" => "lua",
        "pl" | "pm" => "perl",
        "sh" | "bash" => "bash",
        "nix" => "nix",
        "tf" | "tfvars" => "terraform",
        "zig" => "zig",
        "proto" => "proto",
        "vhd" | "vhdl" => "vhdl",
        "v" | "vh" | "sv" | "svh" => "systemverilog",
        "md" | "markdown" => "markdown",
        _ => "unknown",
    }
}

/// A `.cpp` calling into its own `.h` tags differently, and without this the match takes 0.5, under
/// the 0.6 floor in [`ReferenceResolver::resolve_all`], and the edge is dropped.
fn same_language_family(a: &str, b: &str) -> bool {
    a == b || matches!((a, b), ("c", "cpp") | ("cpp", "c"))
}

fn is_c_family(lang: &str) -> bool {
    matches!(lang, "c" | "cpp")
}

fn is_header_path(path: &str) -> bool {
    matches!(
        path.rsplit('.').next().unwrap_or(""),
        "h" | "hpp" | "hxx" | "hh" | "inl" | "ipp" | "tcc"
    )
}

/// Count shared path segments between two file paths.
fn path_proximity(a: &str, b: &str) -> i64 {
    let seg_a: Vec<&str> = a.split('/').collect();
    let seg_b: Vec<&str> = b.split('/').collect();
    let shared = seg_a
        .iter()
        .zip(seg_b.iter())
        .take_while(|(x, y)| x == y)
        .count();
    // +5 per shared segment, capped at +40
    (shared as i64 * 5).min(40)
}

/// True if Go source file `file_path` belongs to the package that import path
/// `import_path` points at.
///
/// A Go import path's trailing segments name the package directory: import
/// `example.com/m/internal/foo/jobs` is satisfied by any `.go` file directly
/// under `internal/foo/jobs`. We compare the file's directory segments against
/// the import path's trailing segments (the file's dir must be a suffix of the
/// import path), so a single-module repo whose paths are relative to the module
/// root matches without needing the module prefix.
fn go_file_in_package(file_path: &str, import_path: &str) -> bool {
    // Directory of the candidate file (drop the file name). A file at module
    // root matches only a bare-package import (no slash).
    let Some((dir, _)) = file_path.rsplit_once('/') else {
        return !import_path.contains('/');
    };
    let dir_segs: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    let imp_segs: Vec<&str> = import_path.split('/').filter(|s| !s.is_empty()).collect();
    if dir_segs.is_empty() || dir_segs.len() > imp_segs.len() {
        return false;
    }
    // The file's directory segments must be a suffix of the import path.
    dir_segs
        .iter()
        .rev()
        .zip(imp_segs.iter().rev())
        .all(|(d, i)| d == i)
}

/// Resolves unresolved references into concrete edges by matching them against
/// known nodes.
///
/// Caches are built once at construction time from the caller's pre-loaded
/// nodes, indexed by `name` and `qualified_name`; the resolver itself never
/// queries the database.
pub struct ReferenceResolver<'a> {
    /// Nodes grouped by their short name.
    ///
    /// Keys and values borrow from the caller's node slice rather than owning
    /// copies: on a large graph the previous `HashMap<String, Vec<Node>>`
    /// held a second full copy of every node, and the qualified-name cache a
    /// third, which is what drove `serve` to multi-GiB RSS peaks (#253).
    name_cache: HashMap<&'a str, Vec<&'a Node>>,
    /// Nodes grouped by their qualified name.
    qualified_name_cache: HashMap<&'a str, Vec<&'a Node>>,
    /// Nodes keyed by their stable graph ID.
    node_id_cache: HashMap<&'a str, &'a Node>,
    /// Ruby constant bindings keyed by their exact lexical path.
    ruby_constant_bindings: HashMap<&'a str, Vec<&'a Node>>,
    /// Suffix index: maps every `::suffix` of a qualified name to the full
    /// qualified name(s). Enables O(1) suffix lookups instead of scanning
    /// the entire `qualified_name_cache`. Both sides borrow from the nodes'
    /// `qualified_name` strings — a deep path such as `a::b::c::d` previously
    /// allocated one full copy of the name per `::` segment (#253).
    suffix_cache: HashMap<&'a str, Vec<&'a str>>,
    /// All known symbol names (short + qualified + suffixes) for pre-filtering.
    known_names: HashSet<&'a str>,
    /// Maps `file_path` to the set of qualified names imported by that file.
    /// Built from Use nodes. Used to prefer candidates that the caller imports.
    import_index: HashMap<String, HashSet<String>>,
    /// Maps `file_path` to that Go file's in-scope import qualifiers
    /// (`qualifier` -> full import path). Built from Go Use nodes. Used to
    /// disambiguate a selector call `qualifier.Name` to the package directory
    /// the qualifier refers to, so same-named packages don't collide (#149
    /// Bug 1).
    go_import_qualifiers: HashMap<String, HashMap<String, String>>,
    /// `File` nodes keyed by their path, for binding a relative JS/TS import
    /// specifier to the file it names (#647).
    file_nodes: HashMap<&'a str, &'a Node>,
    /// Directory prefixes (with trailing `/`, or empty for the project root)
    /// holding an indexed `Package.swift`. Only `Sources/<Target>/` and
    /// `Tests/<Target>/` directly below one of these are `SwiftPM` targets.
    swift_package_roots: HashSet<&'a str>,
}

/// References paired with their position in the slice `resolve_all` was given,
/// so a failure can be reported by index rather than by an owned copy (#483).
type IndexedRefs<'r> = Vec<(usize, &'r UnresolvedRef)>;

impl<'a> ReferenceResolver<'a> {
    /// Creates a resolver from pre-loaded nodes.
    pub fn from_nodes(all_nodes: &'a [Node]) -> Self {
        let mut name_cache: HashMap<&'a str, Vec<&'a Node>> = HashMap::new();
        let mut qualified_name_cache: HashMap<&'a str, Vec<&'a Node>> = HashMap::new();
        let mut node_id_cache: HashMap<&'a str, &'a Node> = HashMap::new();
        let mut ruby_constant_bindings: HashMap<&'a str, Vec<&'a Node>> = HashMap::new();
        let mut suffix_cache: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
        let mut file_nodes: HashMap<&'a str, &'a Node> = HashMap::new();

        for node in all_nodes {
            node_id_cache.insert(node.id.as_str(), node);
            if node.kind == NodeKind::File {
                file_nodes.insert(node.file_path.as_str(), node);
            }
            // Skip Use nodes — they represent import statements, not definitions.
            // Including them causes false cross-file edges when two files share
            // the same `use std::path::Path` import.
            if node.kind == NodeKind::Use {
                continue;
            }
            name_cache.entry(node.name.as_str()).or_default().push(node);
            let qn = node.qualified_name.as_str();
            qualified_name_cache.entry(qn).or_default().push(node);
            // Build suffix index: for "a::b::c", index "b::c" and "c"
            // (but not the full name — that's in qualified_name_cache already)
            let mut pos = 0;
            while let Some(idx) = qn[pos..].find("::") {
                let suffix = &qn[pos + idx + 2..];
                if !suffix.is_empty() {
                    suffix_cache.entry(suffix).or_default().push(qn);
                }
                pos += idx + 2;
            }

            if lang_from_path(&node.file_path) == "ruby"
                && matches!(
                    node.kind,
                    NodeKind::Class | NodeKind::Module | NodeKind::Const
                )
            {
                let constant_name = qualified_name_without_file_prefix(node);
                ruby_constant_bindings
                    .entry(constant_name)
                    .or_default()
                    .push(node);
            }
        }

        // Deduplicate suffix entries
        for entries in suffix_cache.values_mut() {
            entries.sort_unstable();
            entries.dedup();
        }

        // Build known_names set for pre-filtering unresolvable refs. Borrows
        // the map keys rather than cloning every one of them (#253).
        let mut known_names: HashSet<&'a str> = HashSet::new();
        known_names.extend(name_cache.keys().copied());
        known_names.extend(qualified_name_cache.keys().copied());
        known_names.extend(suffix_cache.keys().copied());

        // Build import index: for each Use node, record which qualified names
        // the file imports. The Use node's `name` is the import path (e.g.
        // "crate::types::*", "std::path::Path"). We index the last segment.
        let mut import_index: HashMap<String, HashSet<String>> = HashMap::new();
        for node in all_nodes {
            if node.kind == NodeKind::Use {
                // The name field contains the full use path.
                // Extract the imported name (last segment after ::).
                let imported = node.name.rsplit("::").next().unwrap_or(&node.name);
                if imported != "*" {
                    import_index
                        .entry(node.file_path.clone())
                        .or_default()
                        .insert(imported.to_string());
                }
                // A relative JS/TS import names a file, not a symbol. Record
                // the file it resolves to (by its path, which cannot collide
                // with an identifier) so the reachability gate sees that the
                // importer can reach that file's exports (#647).
                if let Some(target) =
                    first_indexed_candidate(&file_nodes, &node.file_path, &node.name)
                {
                    import_index
                        .entry(node.file_path.clone())
                        .or_default()
                        .insert(target.file_path.clone());
                }
            }
        }

        // Build the Go selector-qualifier map: for each Go Use node, record the
        // in-scope qualifier (alias, or the package identifier derived from the
        // import path — handling `/vN` versioned paths) -> the full import path.
        let mut go_import_qualifiers: HashMap<String, HashMap<String, String>> = HashMap::new();
        for node in all_nodes {
            if node.kind != NodeKind::Use || lang_from_path(&node.file_path) != "go" {
                continue;
            }
            // A Go Use node `name` is `<path>` or `<path> as <alias>`.
            let path = node
                .name
                .split_once(" as ")
                .map_or(node.name.as_str(), |(p, _)| p)
                .trim();
            let Some(qualifier) = crate::go_import::import_identifier(&node.name) else {
                continue;
            };
            // Blank (`_`) / dot (`.`) imports derive no usable qualifier — skip.
            if qualifier == "_" || qualifier == "." {
                continue;
            }
            go_import_qualifiers
                .entry(node.file_path.clone())
                .or_default()
                .insert(qualifier, path.to_string());
        }

        Self {
            name_cache,
            qualified_name_cache,
            node_id_cache,
            ruby_constant_bindings,
            suffix_cache,
            known_names,
            import_index,
            go_import_qualifiers,
            swift_package_roots: swift_package_roots(&file_nodes),
            file_nodes,
        }
    }

    /// Attempts to resolve a single unresolved reference.
    ///
    /// Resolution strategies are tried in order:
    /// 1. **Qualified name match** -- if the reference contains `::`, try
    ///    matching against qualified names of known nodes (confidence 0.95).
    /// 2. **Exact name match** -- look up the reference name in the name cache.
    ///    A single match yields confidence 0.9; multiple matches are scored via
    ///    `find_best_matches`; a lone winner gets confidence 0.7, a tie none.
    ///
    /// Returns `None` if no strategy can resolve the reference.
    pub fn resolve_one(&self, uref: &UnresolvedRef) -> Option<ResolvedRef> {
        if let frameworks::Dispatch::Handled(result) = frameworks::resolve(self, uref) {
            return result;
        }
        // Skip `Uses` edges whose reference name is a stdlib, external crate,
        // or wildcard import path. These create false cross-file edges when
        // two files both `use std::path::Path` — the resolver matches the name
        // against nodes in the other file instead of recognizing it as a shared
        // external import.
        if uref.reference_kind == EdgeKind::Uses {
            let name = &uref.reference_name;
            if lang_from_path(&uref.file_path) == "csharp" && is_external_csharp_namespace(name) {
                return None;
            }
            if name.starts_with("std::")
                || name.starts_with("core::")
                || name.starts_with("alloc::")
                || name.starts_with("serde")
                || name.starts_with("tokio::")
                || name.starts_with("rayon::")
                || name.starts_with("clap::")
                || name.starts_with("glob::")
                || name.starts_with("libsql::")
                || name.starts_with("sha2::")
                || name.starts_with("tree_sitter::")
                || name.starts_with("serde_json::")
                || name.starts_with("toml::")
                || name.starts_with("tempfile::")
                || name.starts_with("dirs::")
                || name.starts_with("bincode::")
                || name.contains("::*")
            {
                return None;
            }
        }

        // A relative JS/TS import specifier names a file. Bind it to that
        // file's `File` node, applying TypeScript's `.js` -> `.ts` mapping, or
        // to nothing: its trailing dotted segment (`js` in `./hash.js`) is not
        // a symbol name, so the name-based strategies below can only produce a
        // phantom edge (#647).
        if uref.reference_kind == EdgeKind::Uses
            && super::js_specifier::is_js_family_importer(&uref.file_path)
            && super::js_specifier::is_relative_specifier(&uref.reference_name)
        {
            return first_indexed_candidate(
                &self.file_nodes,
                &uref.file_path,
                &uref.reference_name,
            )
            .map(|target| ResolvedRef {
                original: uref.clone(),
                target_node_id: target.id.clone(),
                confidence: 0.95,
                resolved_by: ResolvedBy::RelativeImport.as_str().to_string(),
            });
        }

        // C# `new Type(...)` constructor/instantiation calls:
        // the extractor emits `"new {type}"` with `EdgeKind::Calls`. Strip the
        // `"new "` prefix and any generic `<...>` arguments, then resolve to an
        // explicit `Constructor` on that type or directly to the `Class`/`Record`/`Struct`
        // node when no explicit constructor exists (e.g. positional records).
        if uref.reference_kind == EdgeKind::Calls && lang_from_path(&uref.file_path) == "csharp" {
            if let Some(raw_type) = uref.reference_name.strip_prefix("new ") {
                return self.resolve_csharp_new_expression(uref, raw_type);
            }
        }

        // GDScript typed-receiver calls (#597) carry the receiver's static
        // type, so they resolve through that class or not at all. The
        // receiver-qualified `recv.method` ref the extractor records at the
        // same site keeps today's name-based behaviour for everything else.
        if uref.reference_kind == EdgeKind::Calls
            && is_gdscript(&uref.file_path)
            && uref.reference_name.contains("::")
        {
            return self.try_gdscript_typed_match(uref);
        }

        // C# typed-receiver calls (#642), same contract as GDScript's.
        if uref.reference_kind == EdgeKind::Calls
            && is_csharp(&uref.file_path)
            && uref.reference_name.contains("::")
        {
            return self.try_csharp_typed_match(uref, is_csharp_callable);
        }

        // Swift type-qualified and statically inferred typed-receiver calls (`Type::method`).
        if uref.reference_kind == EdgeKind::Calls
            && is_swift(&uref.file_path)
            && uref.reference_name.contains("::")
        {
            return self.try_swift_typed_match(uref);
        }

        // C# member reads through a typed receiver (#637): `Type::Member`
        // binds to a field or property of that type, or to nothing. A
        // `using` directive's ref (`global::A.B`) is not a read.
        if uref.reference_kind == EdgeKind::Uses
            && is_csharp(&uref.file_path)
            && uref.reference_name.contains("::")
            && self
                .node_id_cache
                .get(uref.from_node_id.as_str())
                .is_some_and(|from| from.kind != NodeKind::Use)
        {
            return self.try_csharp_typed_match(uref, is_csharp_data_member);
        }

        // Ruby receiver-qualified calls use only positive receiver and
        // singleton-definition evidence. Unsupported or ambiguous shapes stay
        // unresolved instead of falling back to the trailing method name.
        if uref.reference_kind == EdgeKind::Calls
            && lang_from_path(&uref.file_path) == "ruby"
            && (uref.reference_name.contains('.') || uref.reference_name.contains("::"))
        {
            return self.try_ruby_receiver_match(uref);
        }

        // Terraform `Uses` references are canonical declaration addresses, not
        // receiver calls. Preserve the whole dotted name so `var.region` cannot
        // fall back to an unrelated `region` attribute.
        if uref.reference_kind == EdgeKind::Uses
            && lang_from_path(&uref.file_path) == "terraform"
            && uref.reference_name.contains('.')
        {
            return self.try_exact_name_match(uref);
        }

        // Strategy 1: qualified name match (`::`-separated paths, e.g. Rust's
        // `Type::method`, `Self::method`, C++ `Class::method`, PHP `A::b`).
        if uref.reference_name.contains("::") {
            if let Some(resolved) = self.try_qualified_match(uref) {
                return Some(resolved);
            }
            // Fall through to try exact name match with the simple name
            let (qualifier, simple_name) = uref
                .reference_name
                .rsplit_once("::")
                .unwrap_or(("", &uref.reference_name));
            if self.is_unresolvable_path(uref, qualifier) {
                return None;
            }
            if let Some(resolved) = self.try_exact_name_match_scoped(
                uref,
                simple_name,
                Reachability::Unrestricted,
                PATH_TAIL_MATCH,
                path_scope(qualifier),
            ) {
                return Some(resolved);
            }
            return None;
        }

        // Strategy 1b: dotted receiver call (`recv.method`). The Python / TS /
        // JS extractors emit the full callee text (`obj.method`) with no
        // separate bare-name ref, so a method call never resolves without this
        // fallback to the trailing segment. (Rust/Go already emit a bare-name
        // ref alongside, so this is harmless there — the duplicate edge is
        // collapsed by the unique edge index.)
        if uref.reference_name.contains('.') {
            // Go selector disambiguation (#149 Bug 1): if the leading qualifier
            // is a known import qualifier in this file, resolve `qualifier.Name`
            // against the package directory that import points at. This keeps
            // same-named packages (`internal/foo/jobs`, `internal/bar/jobs`,
            // both `package jobs`) from collapsing onto a single name-keyed
            // target. A qualifier that is NOT a known import is a receiver
            // variable for a method call; that falls through to the bare-name
            // behavior below, unchanged.
            if let Some(resolved) = self.try_go_selector_match(uref) {
                return Some(resolved);
            }
            let simple_name = uref
                .reference_name
                .rsplit('.')
                .next()
                .unwrap_or(&uref.reference_name);
            // Only a call has a receiver; a dotted base type or type reference
            // (`App.Data.IProducer`) is a namespace path and may name a type in
            // the referrer's own scope (#643).
            if simple_name != uref.reference_name
                && uref.reference_kind == EdgeKind::Calls
                && is_csharp(&uref.file_path)
            {
                return self.try_csharp_receiver_fallback(uref, simple_name);
            }
            if simple_name != uref.reference_name
                && uref.reference_kind == EdgeKind::Calls
                && is_swift(&uref.file_path)
            {
                let bare_method = split_swift_call_selector(simple_name).0;
                return self.try_swift_dotted_match(uref, bare_method);
            }
            if simple_name != uref.reference_name {
                if let Some(resolved) = self.try_exact_name_match_scoped(
                    uref,
                    simple_name,
                    Reachability::Required,
                    SIMPLE_NAME_MATCH,
                    self.module_receiver_scope(uref),
                ) {
                    return Some(resolved);
                }
            }
            return None;
        }

        // A bare name in an ERB/Slim template binds to view helpers only.
        if uref.reference_kind == EdgeKind::Calls && is_ruby_template(&uref.file_path) {
            return self.try_ruby_template_helper_match(uref);
        }

        // A bare Swift call (`helper(x)`) has no receiver, so only a free
        // function or a member visible from the caller's own type can answer it.
        if uref.reference_kind == EdgeKind::Calls && is_swift(&uref.file_path) {
            return self.try_swift_bare_call(uref);
        }

        // Strategy 2: exact name match
        self.try_exact_name_match(uref)
    }

    /// Resolves a bare call in an ERB or Slim template.
    ///
    /// A template's bare names are mostly not calls the template source can
    /// prove: partial locals (`render "row", item: x` makes `item` a local the
    /// partial never binds), controller-assigned variables and the view
    /// context's own methods. Matching them by name alone binds a partial's
    /// `item` to whatever `def item` the project happens to have. A view
    /// calls helpers, so only helper-shaped targets are candidates: a method
    /// in a `helpers/` directory (Rails' `app/helpers`, engines included), a
    /// method of a `*Helper` module, a method of `ApplicationController`
    /// (where `helper_method` exposures conventionally live), a top-level
    /// `def` (a private method of `Object`, callable everywhere), or a method
    /// defined in the template itself.
    fn try_ruby_template_helper_match(&self, uref: &UnresolvedRef) -> Option<ResolvedRef> {
        let blocklisted = CROSS_FILE_BLOCKLIST.contains(&uref.reference_name.as_str());
        let candidates: Vec<&Node> = self
            .name_cache
            .get(uref.reference_name.as_str())?
            .iter()
            .copied()
            .filter(|n| kind_compatible(uref, &n.kind))
            .filter(|n| {
                if n.file_path == uref.file_path {
                    return true;
                }
                !blocklisted && is_ruby_template_helper(n)
            })
            .collect();
        if candidates.is_empty() {
            return None;
        }
        resolve_from_filtered_named(
            uref,
            &candidates,
            "ruby-template-helper",
            &self.import_index,
            Reachability::Unrestricted,
            &self.node_id_cache,
        )
    }

    /// Returns true if a reference name could plausibly resolve to a known symbol.
    fn is_known_name(&self, name: &str) -> bool {
        self.known_names.contains(name)
    }

    /// Whether `uref` is a relative JS/TS import whose specifier names an
    /// indexed file. Such a ref is never a known *name* (#647).
    fn is_relative_import(&self, uref: &UnresolvedRef) -> bool {
        uref.reference_kind == EdgeKind::Uses
            && first_indexed_candidate(&self.file_nodes, &uref.file_path, &uref.reference_name)
                .is_some()
    }

    /// Every key the name pre-filter admits, for the equivalence test that
    /// pins `resolution::touched::index_keys` to this index's real shape (#484).
    pub fn known_names(&self) -> &HashSet<&'a str> {
        &self.known_names
    }

    /// Resolves a batch of unresolved references in parallel, returning a
    /// summary of the results.
    ///
    /// Pre-filters references whose name doesn't exist in the graph at all,
    /// turning hopeless lookups into O(1) hash checks.
    pub fn resolve_all(&self, refs: &[UnresolvedRef]) -> ResolutionResult {
        let total = refs.len();
        let (mut resolved, mut ambiguous, unresolved) = self.resolve_batch_inner(refs);
        self.finalize_ambiguous(&resolved, &mut ambiguous);
        self.finalize_resolved(&mut resolved);
        let resolved_count = resolved.len();
        ResolutionResult {
            resolved,
            unresolved,
            total,
            resolved_count,
            ambiguous,
        }
    }

    /// Resolve one batch of references, without the cross-batch finishing step.
    ///
    /// For callers streaming the reference table rather than materialising it
    /// (#482). Every reference resolves independently against the whole index
    /// — `resolve_batch_inner` is a `par_iter().map(resolve_one)` — so the
    /// index stays global and only the *input* is chunked. That is why this is
    /// safe where chunking the node slice is not: a chunked name index would
    /// silently lose targets defined outside the chunk, but a chunked input
    /// cannot lose anything.
    ///
    /// The caller must run [`Self::finalize_resolved`] once over the
    /// accumulated results before creating edges.
    ///
    /// The tuple is retained for compatibility with streaming library callers;
    /// its components are the resolved references and ambiguity records.
    pub fn resolve_batch(&self, refs: &[UnresolvedRef]) -> (Vec<ResolvedRef>, Vec<AmbiguousCall>) {
        let (resolved, ambiguous, _) = self.resolve_batch_inner(refs);
        (resolved, ambiguous)
    }

    /// The one step that cannot be done per batch.
    ///
    /// A Go selector call emits both a selector ref and a bare-name sibling at
    /// the same site; once the selector resolves via its import path the
    /// sibling only adds a phantom name-tie edge (#153 Bug 1). Both members of
    /// such a pair come from the same call site and so from the same file, but
    /// nothing guarantees they land in the same batch, so this runs once over
    /// the accumulated set.
    pub fn finalize_resolved(&self, resolved: &mut Vec<ResolvedRef>) {
        suppress_go_selector_bare_siblings(resolved);
        suppress_gdscript_typed_siblings(resolved);
    }

    /// The ambiguity half of [`Self::finalize_resolved`], run once over the
    /// accumulated results for the same reason.
    ///
    /// A `GDScript` call whose typed ref resolved is not ambiguous, even though
    /// its receiver-qualified sibling tied on the bare method name (#597).
    /// Left in, the record would list the losing same-named methods as
    /// candidates, and `dead_code` treats an ambiguity candidate as referenced.
    pub fn finalize_ambiguous(&self, resolved: &[ResolvedRef], ambiguous: &mut Vec<AmbiguousCall>) {
        let sites = gdscript_typed_sites(resolved);
        if sites.is_empty() {
            return;
        }
        ambiguous.retain(|a| {
            !sites.contains(&CallSite {
                caller: &a.from_node_id,
                file_path: &a.file_path,
                line: a.line,
                column: a.column,
                bare_name: simple_ref_name(&a.reference_name),
            })
        });
    }

    /// Resolve `refs`, returning the resolved edges, the ambiguity records, and
    /// the input positions that did not resolve.
    ///
    /// Ambiguity is derived before the Go suppression, as it always was: a
    /// suppressed sibling is a resolution that is deliberately dropped, not a
    /// failure to explain.
    fn resolve_batch_inner(
        &self,
        refs: &[UnresolvedRef],
    ) -> (Vec<ResolvedRef>, Vec<AmbiguousCall>, Vec<u32>) {
        use rayon::iter::{IntoParallelRefIterator, ParallelIterator};

        // Partition into resolvable (name exists in graph) and hopeless.
        //
        // A qualified/dotted ref (`Self::method`, `Type::method`, `obj.method`)
        // rarely matches a known name *verbatim* — `Self::watermark_band` is
        // not a node name, qualified name, or suffix — so the literal-name
        // check alone dropped every such ref into `hopeless` before
        // `resolve_one` (which strips the prefix and matches the simple name)
        // ever ran. That silently lost all `Self::`/`Type::` and Python/TS
        // dotted-method call edges (#141). Also admit a ref when its trailing
        // simple name is known.
        //
        // Carried with their input positions, so a reference that fails can be
        // reported by index instead of by an owned copy (#483).
        let (candidates, hopeless): (IndexedRefs<'_>, IndexedRefs<'_>) =
            refs.iter().enumerate().partition(|(_, uref)| {
                self.is_known_name(&uref.reference_name)
                    || self.is_known_name(simple_ref_name(&uref.reference_name))
                    || self.is_relative_import(uref)
                    || self.is_csharp_new_candidate(uref)
            });

        let results: Vec<_> = candidates
            .par_iter()
            .map(|(i, uref)| (*i, *uref, self.resolve_one(uref)))
            .collect();

        let mut resolved = Vec::new();
        // Borrowed, not cloned. This used to build a `Vec<UnresolvedRef>` by
        // cloning every reference that failed — ~160,000 owned records per
        // sync on tokensave's own tree, several `String`s each, to populate a
        // field nothing in the product reads (#483).
        let mut failed: IndexedRefs<'_> = hopeless;
        for (i, uref, res) in results {
            match res {
                Some(r) if r.confidence >= CONFIDENCE_FLOOR => resolved.push(r),
                Some(_) | None => failed.push((i, uref)), // below confidence floor or unresolved
            }
        }

        // Why each remaining ref failed, where the reason was a tie (#412).
        let ambiguous: Vec<AmbiguousCall> = failed
            .iter()
            .filter_map(|(_, uref)| self.explain_ambiguity(uref))
            .collect();

        // Input order, which the old field was not: it listed the references
        // rejected by the name pre-filter first, then those that failed
        // resolution, so its order depended on the partition rather than on
        // the caller's slice.
        let mut unresolved: Vec<u32> = failed
            .iter()
            .map(|(i, _)| u32::try_from(*i).unwrap_or(u32::MAX))
            .collect();
        unresolved.sort_unstable();

        (resolved, ambiguous, unresolved)
    }

    /// Converts a slice of resolved references into graph edges.
    ///
    /// Duplicates (same source, target, kind and line) collapse to the one
    /// with the strongest provenance, which is the row the unique edge index
    /// then keeps (#544).
    pub fn create_edges(&self, resolved: &[ResolvedRef]) -> Vec<Edge> {
        let mut edges: Vec<Edge> = resolved
            .iter()
            .map(|r| Edge {
                source: r.original.from_node_id.clone(),
                target: r.target_node_id.clone(),
                kind: self.edge_kind_for(r),
                line: Some(r.original.line),
                resolved_by: ResolvedBy::from_name(&r.resolved_by),
            })
            .collect();
        edges.sort_unstable_by(|a, b| {
            (
                &a.source,
                &a.target,
                a.kind.as_str(),
                &a.line,
                a.provenance_key(),
            )
                .cmp(&(
                    &b.source,
                    &b.target,
                    b.kind.as_str(),
                    &b.line,
                    b.provenance_key(),
                ))
        });
        edges.dedup_by(|a, b| {
            a.source == b.source && a.target == b.target && a.kind == b.kind && a.line == b.line
        });
        edges
    }

    // ------------------------------------------------------------------
    // Private helpers
    // ------------------------------------------------------------------

    /// The edge kind to store for a resolved reference.
    ///
    /// A C# base list (`class A : X, IY`) cannot syntactically distinguish a
    /// base class from an interface, so the extractor records a class's
    /// first base as `Extends`. Once the target is known, an `Extends` that
    /// lands on an interface is really an `Implements`, which is what
    /// `tokensave_implementations` reads (#643).
    ///
    /// Swift has the same ambiguity in every inheritance clause (`class A:
    /// Base, P`, `struct S: P`, `actor X: P`, `extension T: P`), so its
    /// `Extends` refs get the same treatment. A protocol inheriting another
    /// protocol (`protocol P: Q`) is not a conformance and stays `Extends`.
    fn edge_kind_for(&self, r: &ResolvedRef) -> EdgeKind {
        let kind = r.original.reference_kind;
        if kind != EdgeKind::Extends {
            return kind;
        }
        let is_interface = |id: &str| {
            self.node_id_cache
                .get(id)
                .is_some_and(|n| n.kind == NodeKind::Interface)
        };
        let upgrades = match lang_from_path(&r.original.file_path) {
            "csharp" => is_interface(&r.target_node_id),
            "swift" => is_interface(&r.target_node_id) && !is_interface(&r.original.from_node_id),
            _ => false,
        };
        if upgrades {
            EdgeKind::Implements
        } else {
            kind
        }
    }

    /// Strategy 1: try matching the reference name against qualified names.
    fn try_qualified_match(&self, uref: &UnresolvedRef) -> Option<ResolvedRef> {
        let lookup_name = if is_swift(&uref.file_path) && uref.reference_kind == EdgeKind::Calls {
            split_swift_call_selector(&uref.reference_name).0
        } else {
            uref.reference_name.as_str()
        };

        // Direct lookup first
        if let Some(candidates) = self.qualified_name_cache.get(lookup_name) {
            let matched: Vec<&Node> = candidates
                .iter()
                .copied()
                .filter(|n| self.is_candidate(uref, n))
                .collect();
            let filtered = filter_swift_overloads(uref, matched);
            if let Some(node) = filtered.into_iter().next() {
                return Some(ResolvedRef {
                    original: uref.clone(),
                    target_node_id: node.id.clone(),
                    confidence: 0.95,
                    resolved_by: "qualified-match".to_string(),
                });
            }
        }

        // Suffix match via pre-built suffix index — O(1) lookup instead of
        // scanning the entire qualified_name_cache.
        if let Some(full_names) = self.suffix_cache.get(lookup_name) {
            for full_name in full_names {
                if let Some(candidates) = self.qualified_name_cache.get(full_name) {
                    let matched: Vec<&Node> = candidates
                        .iter()
                        .copied()
                        .filter(|n| self.is_candidate(uref, n))
                        .collect();
                    let filtered = filter_swift_overloads(uref, matched);
                    if let Some(node) = filtered.into_iter().next() {
                        return Some(ResolvedRef {
                            original: uref.clone(),
                            target_node_id: node.id.clone(),
                            confidence: 0.95,
                            resolved_by: "qualified-match".to_string(),
                        });
                    }
                }
            }
        }

        None
    }

    /// Go selector resolution (#149 Bug 1): resolve `qualifier.Name` by mapping
    /// `qualifier` to its import path (via the file's in-scope imports), then
    /// picking the candidate named `Name` whose file lives in that import's
    /// package directory.
    ///
    /// Returns `None` when `qualifier` is not a known import in this file (it is
    /// then treated as a receiver variable and resolved by the bare-name
    /// fallback) or when no candidate's directory matches the import path.
    fn try_go_selector_match(&self, uref: &UnresolvedRef) -> Option<ResolvedRef> {
        if lang_from_path(&uref.file_path) != "go" {
            return None;
        }
        let (qualifier, name) = uref.reference_name.split_once('.')?;
        // Only single-level selectors (`pkg.Fn`) carry a package qualifier; a
        // chained selector (`a.b.c`) is field/method access on a receiver.
        if name.contains('.') {
            return None;
        }
        let import_path = self
            .go_import_qualifiers
            .get(&uref.file_path)?
            .get(qualifier)?;

        let candidates = self.name_cache.get(name)?;
        let mut matched: Vec<&Node> = candidates
            .iter()
            .copied()
            .filter(|n| kind_compatible(uref, &n.kind))
            .filter(|n| go_file_in_package(&n.file_path, import_path))
            .collect();
        // A single unambiguous match in the imported package is the answer.
        if matched.len() == 1 {
            return Some(ResolvedRef {
                original: uref.clone(),
                target_node_id: matched.remove(0).id.clone(),
                confidence: 0.95,
                resolved_by: "go-selector-import".to_string(),
            });
        }
        // Multiple files in the same package dir define the name — score them,
        // but only among the package-restricted set so a same-named function in
        // a *different* package can never win.
        if matched.len() > 1 {
            // A tie inside one package directory is still a tie: two files in
            // the same package defining the same name are indistinguishable
            // here, so no edge rather than an arbitrary one (#412).
            let winners = Self::find_best_matches(uref, &matched, &self.import_index);
            let [best] = winners.as_slice() else {
                return None;
            };
            return Some(ResolvedRef {
                original: uref.clone(),
                target_node_id: best.id.clone(),
                confidence: 0.9,
                resolved_by: "go-selector-import".to_string(),
            });
        }
        None
    }

    /// Resolve a Ruby call only when its receiver identifies one constant
    /// owner and its target is one explicit singleton-method definition.
    fn try_ruby_receiver_match(&self, uref: &UnresolvedRef) -> Option<ResolvedRef> {
        let (receiver, method_name) = split_ruby_receiver_call(&uref.reference_name)?;

        let (owners, resolved_by): (Vec<&Node>, &str) = if receiver == "self" {
            let caller = self.node_id_cache.get(uref.from_node_id.as_str())?;
            let owner = match caller.kind {
                NodeKind::Class | NodeKind::Module => *caller,
                NodeKind::SingletonMethod => caller
                    .parent_id
                    .as_deref()
                    .and_then(|id| self.node_id_cache.get(id))?,
                _ => return None,
            };
            (vec![owner], "ruby-self-receiver")
        } else {
            let constant_path = receiver.strip_prefix("::").unwrap_or(receiver);
            let owners = if receiver.starts_with("::") {
                self.ruby_constant_owners_at(constant_path)?
            } else {
                let caller = self.node_id_cache.get(uref.from_node_id.as_str())?;
                self.ruby_lexical_constant_owners(caller, constant_path)?
            };
            (owners, "ruby-constant-receiver")
        };

        let owner_ids: HashSet<&str> = owners.iter().map(|owner| owner.id.as_str()).collect();
        let mut targets = self
            .name_cache
            .get(method_name)?
            .iter()
            .copied()
            .filter(|node| node.kind == NodeKind::SingletonMethod)
            .filter(|node| lang_from_path(&node.file_path) == "ruby")
            .filter(|node| {
                node.parent_id
                    .as_deref()
                    .is_some_and(|parent| owner_ids.contains(parent))
            });
        let target = targets.next()?;
        if targets.next().is_some() {
            return None;
        }

        Some(ResolvedRef {
            original: uref.clone(),
            target_node_id: target.id.clone(),
            confidence: 0.95,
            resolved_by: resolved_by.to_string(),
        })
    }

    /// Resolve a `GDScript` typed-receiver call `Type[::step]*::method` (#597).
    ///
    /// The extractor writes the receiver's static type as a class name plus
    /// the member steps it went through: `field` reads a member variable's
    /// declared type, `method()` a method's declared return type. Each is
    /// evaluated here against the indexed classes — `class_name` makes every
    /// script class global, so a class is found by name alone — and a member
    /// missing from a class is looked up through its `extends` chain.
    ///
    /// Returns `None` whenever the evidence runs out: an engine or unindexed
    /// class, an untyped step, a method the class does not have. The
    /// receiver-qualified sibling ref then decides, as it did before.
    fn try_gdscript_typed_match(&self, uref: &UnresolvedRef) -> Option<ResolvedRef> {
        let mut segments = uref.reference_name.split("::");
        let root = segments.next()?;
        let mut steps: Vec<&str> = segments.collect();
        let method = steps.pop()?;

        let mut class = self.gdscript_class(root)?;
        for step in steps {
            let ty = if let Some(name) = step.strip_suffix("()") {
                let callee = self.gdscript_member(class, name, is_gdscript_callable)?;
                gdscript_return_type(callee.signature.as_deref()?)?
            } else {
                let field = self.gdscript_member(class, step, |k| *k == NodeKind::Field)?;
                gdscript_field_type(field.signature.as_deref()?)?
            };
            class = self.gdscript_class(ty)?;
        }

        let target = self.gdscript_member(class, method, is_gdscript_callable)?;
        Some(ResolvedRef {
            original: uref.clone(),
            target_node_id: target.id.clone(),
            confidence: 0.95,
            resolved_by: GDSCRIPT_TYPED.to_string(),
        })
    }

    /// The one `GDScript` class named `name`: a `class_name` script class, or
    /// failing that an inner class. Several of either is no evidence.
    fn gdscript_class(&self, name: &str) -> Option<&'a Node> {
        let candidates = self.name_cache.get(name)?;
        let unique = |kind: NodeKind| {
            let mut it = candidates
                .iter()
                .copied()
                .filter(|n| n.kind == kind && is_gdscript(&n.file_path));
            let first = it.next()?;
            it.next().is_none().then_some(first)
        };
        unique(NodeKind::Class).or_else(|| unique(NodeKind::InnerClass))
    }

    /// The member `name` of `class`, declared there or inherited through its
    /// `extends` chain.
    fn gdscript_member(
        &self,
        class: &'a Node,
        name: &str,
        kind_ok: impl Fn(&NodeKind) -> bool,
    ) -> Option<&'a Node> {
        // Bounded so an `extends` cycle (which Godot rejects, but an index of
        // a broken tree can hold) cannot loop.
        const MAX_DEPTH: usize = 32;
        let mut class = class;
        for _ in 0..MAX_DEPTH {
            let qn = format!("{}.{name}", class.qualified_name);
            if let Some(found) = self
                .qualified_name_cache
                .get(qn.as_str())
                .and_then(|nodes| nodes.iter().copied().find(|n| kind_ok(&n.kind)))
            {
                return Some(found);
            }
            let base = gdscript_extends(class.signature.as_deref()?)?;
            class = self.gdscript_class(base)?;
        }
        None
    }

    /// Resolve a C# typed-receiver call `Type[::step]*::Method` (#642).
    ///
    /// Steps are `member` (a field's or property's declared type), `Method()`
    /// (a method's declared return type) and `await Method()` (the same,
    /// unwrapping `Task<T>`/`ValueTask<T>`), each read from the declaration's
    /// signature. A member missing from a type is looked up through its base
    /// list. Several same-named types (partial classes, or one name in two
    /// namespaces) are all searched; distinct targets are scored and a tie is
    /// no answer.
    ///
    /// Returns `None` whenever the evidence runs out (an unindexed type, an
    /// extension method, an ambiguous step); the receiver-qualified sibling
    /// ref then decides.
    ///
    /// `target_ok` picks what the last segment names: a callable for a call,
    /// a field or property for a member read (#637).
    fn try_csharp_typed_match(
        &self,
        uref: &UnresolvedRef,
        target_ok: impl Fn(&NodeKind) -> bool,
    ) -> Option<ResolvedRef> {
        let mut segments = uref.reference_name.split("::");
        let root = segments.next()?;
        let mut steps: Vec<&str> = segments.collect();
        let method = steps.pop()?;

        let mut types = self.csharp_root_types(uref, root)?;
        for step in steps {
            let (result_use, step) = match step.strip_prefix("await ") {
                Some(s) => (ResultUse::Awaited, s),
                None => (ResultUse::Direct, step),
            };
            let members = match step.strip_suffix("()") {
                Some(name) => self.csharp_members(&types, name, is_csharp_callable),
                None => self.csharp_members(&types, step, is_csharp_data_member),
            };
            types = self.csharp_member_types(&members, result_use)?;
        }

        let mut targets = self.csharp_members(&types, method, target_ok);
        // Overloads share a qualified name; the first declared stands for them.
        targets.sort_by(|a, b| {
            (a.qualified_name.as_str(), a.start_line)
                .cmp(&(b.qualified_name.as_str(), b.start_line))
        });
        targets.dedup_by(|a, b| a.qualified_name == b.qualified_name);
        let (target_node_id, confidence) = match targets.as_slice() {
            [] => return None,
            [one] => (one.id.clone(), 0.95),
            many => {
                let winners = Self::find_best_matches(uref, many, &self.import_index);
                let [best] = winners.as_slice() else {
                    return None;
                };
                (best.id.clone(), 0.9)
            }
        };
        Some(ResolvedRef {
            original: uref.clone(),
            target_node_id,
            confidence,
            resolved_by: CSHARP_TYPED.to_string(),
        })
    }

    /// The types a typed-receiver root stands for. A plain root is a class
    /// name. A simple-name root (`@Name`, #670) is first a field or property
    /// of the caller's own type or one it inherits, wherever declared, since
    /// C# finds a member before a type; only when there is none is it a class
    /// name. `None` when a member is found but its type cannot be told.
    fn csharp_root_types(&self, uref: &UnresolvedRef, root: &str) -> Option<Vec<&'a Node>> {
        let Some(name) = root.strip_prefix(CSHARP_SIMPLE_NAME_ROOT) else {
            return Some(self.csharp_types(root));
        };
        let own = self.csharp_caller_types(uref);
        let mut members = self.csharp_members(&own, name, is_csharp_data_member);
        if members.is_empty() {
            // The extractor drops C#'s verbatim prefix from receivers, but a
            // member declared as `@event` is indexed under that spelling.
            members = self.csharp_members(&own, &format!("@{name}"), is_csharp_data_member);
        }
        if members.is_empty() {
            return Some(self.csharp_types(name));
        }
        self.csharp_member_types(&members, ResultUse::Direct)
    }

    /// The type declarations (every partial) enclosing the caller of `uref`.
    fn csharp_caller_types(&self, uref: &UnresolvedRef) -> Vec<&'a Node> {
        let Some((scope, _)) = self
            .node_id_cache
            .get(uref.from_node_id.as_str())
            .and_then(|caller| caller.qualified_name.rsplit_once("::"))
        else {
            return Vec::new();
        };
        self.qualified_name_cache
            .get(scope)
            .map(|nodes| {
                nodes
                    .iter()
                    .copied()
                    .filter(|n| is_csharp_type(n))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The one type declared for `members` (a field's or property's type, a
    /// method's return type, `Task<T>` unwrapped for an awaited result), as its
    /// indexed declarations. `None` when the members disagree or declare none.
    fn csharp_member_types(
        &self,
        members: &[&'a Node],
        result_use: ResultUse,
    ) -> Option<Vec<&'a Node>> {
        let mut next: Vec<&str> = members
            .iter()
            .filter_map(|m| {
                let raw = csharp_declared_type(m.signature.as_deref()?, &m.name)?;
                let raw = match result_use {
                    ResultUse::Awaited => unwrap_task(raw)?,
                    ResultUse::Direct => raw,
                };
                csharp_type_name(raw)
            })
            .collect();
        next.sort_unstable();
        next.dedup();
        let [ty] = next.as_slice() else {
            return None;
        };
        Some(self.csharp_types(ty))
    }

    /// Every indexed C# type declaration named `name`.
    fn csharp_types(&self, name: &str) -> Vec<&'a Node> {
        self.name_cache
            .get(name)
            .map(|nodes| {
                nodes
                    .iter()
                    .copied()
                    .filter(|n| is_csharp_type(n))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The members named `name` of `types`, declared there or, failing that,
    /// in the nearest base types that declare one.
    fn csharp_members(
        &self,
        types: &[&'a Node],
        name: &str,
        kind_ok: impl Fn(&NodeKind) -> bool,
    ) -> Vec<&'a Node> {
        // Bounded so a base-list cycle in a broken tree cannot loop.
        const MAX_DEPTH: usize = 16;
        let mut seen: HashSet<&str> = types.iter().map(|t| t.id.as_str()).collect();
        let mut frontier: Vec<&'a Node> = types.to_vec();
        for _ in 0..MAX_DEPTH {
            if frontier.is_empty() {
                break;
            }
            let found: Vec<&'a Node> = frontier
                .iter()
                .filter_map(|t| {
                    self.qualified_name_cache
                        .get(format!("{}::{name}", t.qualified_name).as_str())
                })
                .flat_map(|nodes| nodes.iter().copied().filter(|n| kind_ok(&n.kind)))
                .collect();
            if !found.is_empty() {
                return found;
            }
            let mut next = Vec::new();
            for t in &frontier {
                for base in csharp_bases(t.signature.as_deref().unwrap_or("")) {
                    for b in self.csharp_types(base) {
                        if seen.insert(b.id.as_str()) {
                            next.push(b);
                        }
                    }
                }
            }
            frontier = next;
        }
        Vec::new()
    }

    /// The name-based fallback for a C# receiver-qualified call `recv.Method`.
    ///
    /// A receiver that is not `this`/`base` is some other object, so the
    /// caller's own class is no evidence for the target: the same-file bonus
    /// would otherwise bind `refresher.RefreshAsync()` inside
    /// `Coordinator.PollAndRefreshAsync` to `Coordinator.RefreshAsync` (#642,
    /// the C# form of #503). Members of the caller's own type are dropped
    /// from the candidates before the usual scoring.
    fn is_csharp_new_candidate(&self, uref: &UnresolvedRef) -> bool {
        if uref.reference_kind != EdgeKind::Calls || lang_from_path(&uref.file_path) != "csharp" {
            return false;
        }
        let Some(raw_type) = uref.reference_name.strip_prefix("new ") else {
            return false;
        };
        let stripped = raw_type.split('<').next().unwrap_or(raw_type).trim();
        let type_name = stripped.rsplit('.').next().unwrap_or(stripped).trim();
        !type_name.is_empty() && self.is_known_name(type_name)
    }

    /// Resolve a C# `new Type(...)` reference emitted as `"new {type}"`.
    ///
    /// Strips generic arguments and any leading qualifier, then prefers an
    /// explicit `Constructor` on that type in C# files, falling back to the
    /// `Class` / `Record` / `Struct` declaration itself (e.g. positional records
    /// without an explicit constructor node).
    fn resolve_csharp_new_expression(
        &self,
        uref: &UnresolvedRef,
        raw_type: &str,
    ) -> Option<ResolvedRef> {
        let stripped = raw_type.split('<').next().unwrap_or(raw_type).trim();
        let type_name = stripped.rsplit('.').next().unwrap_or(stripped).trim();
        if type_name.is_empty() {
            return None;
        }
        let candidates = self.name_cache.get(type_name)?;
        let csharp_ctors: Vec<&Node> = candidates
            .iter()
            .copied()
            .filter(|n| n.kind == NodeKind::Constructor && lang_from_path(&n.file_path) == "csharp")
            .collect();
        if csharp_ctors.len() == 1 {
            return Some(ResolvedRef {
                original: uref.clone(),
                target_node_id: csharp_ctors[0].id.clone(),
                confidence: 0.9,
                resolved_by: ResolvedBy::ExactMatch.as_str().to_string(),
            });
        }
        let csharp_types: Vec<&Node> = candidates
            .iter()
            .copied()
            .filter(|n| {
                matches!(
                    n.kind,
                    NodeKind::Class | NodeKind::InnerClass | NodeKind::Record | NodeKind::Struct
                ) && lang_from_path(&n.file_path) == "csharp"
            })
            .collect();
        if csharp_types.len() == 1 {
            return Some(ResolvedRef {
                original: uref.clone(),
                target_node_id: csharp_types[0].id.clone(),
                confidence: 0.9,
                resolved_by: ResolvedBy::ExactMatch.as_str().to_string(),
            });
        }
        None
    }

    fn try_csharp_receiver_fallback(
        &self,
        uref: &UnresolvedRef,
        simple_name: &str,
    ) -> Option<ResolvedRef> {
        let receiver = uref
            .reference_name
            .rsplit_once('.')
            .map_or("", |(recv, _)| recv);
        // Ubiquitous BCL/Object/Collection/DI methods called on an unresolved
        // receiver must not fuzzy-bind to an unrelated project method by bare
        // name (e.g. `list.Add` -> `EmailService.Add`, `x.ToString` -> `Id.ToString`).
        if !matches!(receiver, "this" | "base") && CSHARP_BCL_COMMON_METHODS.contains(&simple_name)
        {
            return None;
        }
        let own_scope = self
            .node_id_cache
            .get(uref.from_node_id.as_str())
            .and_then(|caller| caller.qualified_name.rsplit_once("::"))
            .map(|(scope, _)| scope);
        // `base.Method(...)` invokes the superclass implementation, never the
        // current subclass override, so drop `own_scope` just like any other
        // non-`this` receiver to prevent false self-recursion.
        let Some(own_scope) = own_scope.filter(|_| receiver != "this") else {
            return self.try_exact_name_match_simple(
                uref,
                simple_name,
                Reachability::Required,
                SIMPLE_NAME_MATCH,
            );
        };
        let in_own_scope = |n: &Node| {
            n.qualified_name
                .rsplit_once("::")
                .is_some_and(|(scope, _)| scope == own_scope)
        };
        let compatible: Vec<&Node> = self
            .name_cache
            .get(simple_name)?
            .iter()
            .copied()
            .filter(|n| self.is_candidate(uref, n))
            .collect();
        if !compatible.iter().any(|n| in_own_scope(n)) {
            return self.try_exact_name_match_simple(
                uref,
                simple_name,
                Reachability::Required,
                SIMPLE_NAME_MATCH,
            );
        }
        if CROSS_FILE_BLOCKLIST.contains(&simple_name) {
            return None;
        }
        let others: Vec<&Node> = compatible
            .into_iter()
            .filter(|n| !in_own_scope(n))
            .collect();
        if others.is_empty() {
            return None;
        }
        resolve_from_filtered_named(
            uref,
            &others,
            SIMPLE_NAME_MATCH,
            &self.import_index,
            Reachability::Required,
            &self.node_id_cache,
        )
    }

    /// Dotted C# fallback may use a nearby name, but a private method in an
    /// unrelated type is outside the caller's lexical scope.
    fn is_foreign_private_csharp_call(&self, uref: &UnresolvedRef, node: &Node) -> bool {
        if uref.reference_kind != EdgeKind::Calls
            || !uref.reference_name.contains('.')
            || !is_csharp(&uref.file_path)
            || !is_csharp(&node.file_path)
            || node.kind != NodeKind::Method
            || node.visibility != Visibility::Private
        {
            return false;
        }
        let Some((owner, _)) = node.qualified_name.rsplit_once("::") else {
            return false;
        };
        let Some(types) = self.qualified_name_cache.get(owner) else {
            return false;
        };
        // Interface members without an explicit modifier are public in C#.
        if !types
            .iter()
            .any(|ty| is_csharp_type(ty) && ty.kind != NodeKind::Interface)
        {
            return false;
        }
        let Some(caller) = self.node_id_cache.get(uref.from_node_id.as_str()) else {
            return false;
        };

        // Compare enclosing types by qualified name so declarations in
        // different files of a partial type share the same private scope.
        let mut scope = owner;
        loop {
            if caller
                .qualified_name
                .strip_prefix(scope)
                .is_some_and(|tail| tail.starts_with("::"))
                && self
                    .qualified_name_cache
                    .get(scope)
                    .is_some_and(|nodes| nodes.iter().any(|ty| is_csharp_type(ty)))
            {
                return false;
            }
            let Some((outer, _)) = scope.rsplit_once("::") else {
                return true;
            };
            scope = outer;
        }
    }

    fn ruby_constant_owners_at(&self, constant_path: &str) -> Option<Vec<&Node>> {
        let bindings = self.ruby_constant_bindings.get(constant_path)?;
        bindings
            .iter()
            .all(|node| matches!(node.kind, NodeKind::Class | NodeKind::Module))
            .then(|| bindings.clone())
    }

    fn ruby_lexical_constant_owners(
        &self,
        caller: &Node,
        constant_path: &str,
    ) -> Option<Vec<&Node>> {
        let first_segment = constant_path.split("::").next()?;
        let mut scope = if matches!(caller.kind, NodeKind::Class | NodeKind::Module) {
            Some(caller)
        } else {
            caller
                .parent_id
                .as_deref()
                .and_then(|id| self.node_id_cache.get(id).copied())
        };

        while let Some(node) = scope {
            if matches!(node.kind, NodeKind::Class | NodeKind::Module) {
                let scope_name = qualified_name_without_file_prefix(node);
                let desired = format!("{scope_name}::{constant_path}");
                if self.ruby_constant_bindings.contains_key(desired.as_str()) {
                    return self.ruby_constant_owners_at(&desired);
                }
                let lexical_head = format!("{scope_name}::{first_segment}");
                if self
                    .ruby_constant_bindings
                    .contains_key(lexical_head.as_str())
                {
                    return None;
                }
            }
            scope = node
                .parent_id
                .as_deref()
                .and_then(|id| self.node_id_cache.get(id).copied());
        }

        self.ruby_constant_owners_at(constant_path)
    }

    /// Swift typed-receiver and static type calls (`Type::method`).
    ///
    /// Searches Swift types and extensions named `Type` visible within `SwiftPM`
    /// target import rules, walking inherited superclasses/protocols up to
    /// [`SWIFT_MAX_INHERITANCE_DEPTH`]. Unindexed or stdlib types never fall back
    /// to global bare-name matching.
    fn try_swift_typed_match(&self, uref: &UnresolvedRef) -> Option<ResolvedRef> {
        let (base_ref, _) = split_swift_call_selector(&uref.reference_name);
        let (type_name, method_name) = base_ref.split_once("::")?;
        let owners = self.swift_owner_nodes(uref, type_name);
        if owners.is_empty() {
            return self.try_swift_protocol_extension_member(uref, method_name);
        }
        self.try_swift_member_of(uref, owners, method_name)
    }

    /// Indexed Swift declarations and extensions of the type named `type_name`
    /// that `uref` may see.
    fn swift_owner_nodes(&self, uref: &UnresolvedRef, type_name: &str) -> Vec<&'a Node> {
        self.name_cache
            .get(type_name)
            .map(|nodes| {
                nodes
                    .iter()
                    .copied()
                    .filter(|n| self.is_swift_owner_candidate(uref, n))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn is_swift_owner_candidate(&self, uref: &UnresolvedRef, n: &Node) -> bool {
        is_swift(&n.file_path)
            && (n.visibility != Visibility::Private || n.file_path == uref.file_path)
            && matches!(
                n.kind,
                NodeKind::Class
                    | NodeKind::Struct
                    | NodeKind::Enum
                    | NodeKind::Interface
                    | NodeKind::Extension
            )
            && self.swift_target_visible(&uref.file_path, &n.file_path)
    }

    /// A call on a receiver whose type is not indexed (`HStack(...).banner()`,
    /// a framework type) can only reach project code through a protocol
    /// extension or a protocol requirement (`extension View { func banner() }`).
    /// Members of indexed concrete types are never candidates.
    fn try_swift_protocol_extension_member(
        &self,
        uref: &UnresolvedRef,
        method_name: &str,
    ) -> Option<ResolvedRef> {
        if SWIFT_STDLIB_METHODS.contains(&method_name) {
            return None;
        }
        let candidates: Vec<&'a Node> = self
            .name_cache
            .get(method_name)?
            .iter()
            .copied()
            .filter(|n| self.is_candidate(uref, n))
            .filter(|n| {
                n.parent_id
                    .as_deref()
                    .and_then(|id| self.node_id_cache.get(id))
                    .is_some_and(|parent| self.is_protocol_side_owner(parent))
            })
            .collect();
        let candidates = filter_swift_overloads(uref, candidates);
        if candidates.is_empty() {
            return None;
        }
        resolve_from_filtered_named(
            uref,
            &candidates,
            SIMPLE_NAME_MATCH,
            &self.import_index,
            Reachability::Unrestricted,
            &self.node_id_cache,
        )
    }

    /// An extension of a type with no indexed concrete declaration: a
    /// protocol extension or an extension of a framework type. Protocol
    /// requirements are left out, since an unindexed type is not known to
    /// conform (`NSSound.stop()` is not a project protocol's `stop`).
    fn is_protocol_side_owner(&self, owner: &Node) -> bool {
        owner.kind == NodeKind::Extension
            && !self
                .name_cache
                .get(owner.name.as_str())
                .is_some_and(|nodes| {
                    nodes.iter().any(|n| {
                        is_swift(&n.file_path)
                            && matches!(n.kind, NodeKind::Class | NodeKind::Struct | NodeKind::Enum)
                    })
                })
    }

    /// A bare Swift call: a free function, or a member of a type the caller
    /// sits in (its own type, enclosing types, their extensions, superclasses
    /// and conformed protocols). Never a member of an unrelated type: that
    /// needs a receiver.
    fn try_swift_bare_call(&self, uref: &UnresolvedRef) -> Option<ResolvedRef> {
        let name = split_swift_call_selector(&uref.reference_name).0;
        let raw = self.name_cache.get(name)?;
        let visible_types = self.swift_types_visible_from(uref);
        let candidates: Vec<&'a Node> = raw
            .iter()
            .copied()
            .filter(|n| self.is_candidate(uref, n))
            .filter(|n| {
                match n
                    .parent_id
                    .as_deref()
                    .and_then(|id| self.node_id_cache.get(id))
                {
                    Some(parent) if is_swift_type_kind(&parent.kind) => {
                        visible_types.contains(parent.name.as_str())
                    }
                    _ => n.kind == NodeKind::Function,
                }
            })
            .collect();
        let candidates = filter_swift_overloads(uref, candidates);
        if candidates.is_empty() {
            return None;
        }
        resolve_from_filtered_named(
            uref,
            &candidates,
            SIMPLE_NAME_MATCH,
            &self.import_index,
            Reachability::Unrestricted,
            &self.node_id_cache,
        )
    }

    /// Names of the types whose members a bare call in `uref`'s caller can
    /// reach: the enclosing types and, transitively, their declared bases.
    fn swift_types_visible_from(&self, uref: &UnresolvedRef) -> HashSet<&'a str> {
        let mut names: HashSet<&'a str> = HashSet::new();
        let mut current = self.node_id_cache.get(uref.from_node_id.as_str()).copied();
        for _ in 0..MAX_SCOPE_OWNER_DEPTH {
            let Some(node) = current else { break };
            if is_swift_type_kind(&node.kind) {
                names.insert(node.name.as_str());
            }
            current = node
                .parent_id
                .as_deref()
                .and_then(|id| self.node_id_cache.get(id))
                .copied();
        }
        let mut frontier: Vec<&'a str> = names.iter().copied().collect();
        for _ in 0..SWIFT_MAX_INHERITANCE_DEPTH {
            let mut next = Vec::new();
            for type_name in frontier {
                for owner in self.swift_owner_nodes(uref, type_name) {
                    for base in swift_base_types(owner.signature.as_deref().unwrap_or("")) {
                        if names.insert(base) {
                            next.push(base);
                        }
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        names
    }

    /// `.make(kind: ...)`: a static member or initializer of the contextual
    /// type, which the reference does not carry.
    ///
    /// Swift requires that member to produce the contextual type, so only
    /// initializers and static members returning their own type (or `Self`)
    /// qualify; `Duration.seconds(2)` written `.seconds(2)` never binds to a
    /// project `static func seconds(_:) -> TimeInterval`. Candidates on the
    /// caller's own types win; otherwise the labels must leave exactly one.
    fn try_swift_implicit_member(&self, uref: &UnresolvedRef, member: &str) -> Option<ResolvedRef> {
        let candidates: Vec<&'a Node> = self
            .name_cache
            .get(member)?
            .iter()
            .copied()
            .filter(|n| self.is_candidate(uref, n))
            .filter(|n| {
                let Some(owner) = n
                    .parent_id
                    .as_deref()
                    .and_then(|id| self.node_id_cache.get(id))
                else {
                    return false;
                };
                is_swift_type_kind(&owner.kind)
                    && (n.kind == NodeKind::Constructor
                        || is_swift_static_member_returning(n, &owner.name))
            })
            .collect();
        let candidates = filter_swift_overloads(uref, candidates);
        let visible_types = self.swift_types_visible_from(uref);
        let own: Vec<&'a Node> = candidates
            .iter()
            .copied()
            .filter(|n| {
                n.parent_id
                    .as_deref()
                    .and_then(|id| self.node_id_cache.get(id))
                    .is_some_and(|owner| visible_types.contains(owner.name.as_str()))
            })
            .collect();
        let [only] = (if own.is_empty() { candidates } else { own })[..] else {
            return None;
        };
        Some(ResolvedRef {
            original: uref.clone(),
            target_node_id: only.id.clone(),
            confidence: SCORED_MATCH_CONFIDENCE,
            resolved_by: SIMPLE_NAME_MATCH.to_string(),
        })
    }

    /// `super.method()`: the member of a superclass (or conformed protocol) of
    /// the caller's own type, never the caller's own type.
    fn try_swift_super_member(
        &self,
        uref: &UnresolvedRef,
        method_name: &str,
    ) -> Option<ResolvedRef> {
        let caller = self.node_id_cache.get(uref.from_node_id.as_str())?;
        let own_type = self.node_id_cache.get(caller.parent_id.as_deref()?)?;
        let own_owners = self.swift_owner_nodes(uref, &own_type.name);
        let mut bases: Vec<&'a Node> = Vec::new();
        for owner in &own_owners {
            for base_name in swift_base_types(owner.signature.as_deref().unwrap_or("")) {
                if base_name == own_type.name {
                    continue;
                }
                for base in self.swift_owner_nodes(uref, base_name) {
                    if !bases.iter().any(|b| b.id == base.id) {
                        bases.push(base);
                    }
                }
            }
        }
        if bases.is_empty() {
            return None;
        }
        self.try_swift_member_of(uref, bases, method_name)
    }

    /// Resolve `method_name` on `owners`, walking their superclasses and
    /// conformed protocols up to [`SWIFT_MAX_INHERITANCE_DEPTH`].
    fn try_swift_member_of(
        &self,
        uref: &UnresolvedRef,
        mut owners: Vec<&'a Node>,
        method_name: &str,
    ) -> Option<ResolvedRef> {
        let mut visited: HashSet<&str> = owners.iter().map(|o| o.id.as_str()).collect();
        for _ in 0..SWIFT_MAX_INHERITANCE_DEPTH {
            let mut raw_matched: Vec<&'a Node> = Vec::new();
            for owner in &owners {
                let qn = format!("{}::{method_name}", owner.qualified_name);
                if let Some(candidates) = self.qualified_name_cache.get(qn.as_str()) {
                    raw_matched.extend(
                        candidates
                            .iter()
                            .copied()
                            .filter(|n| self.is_candidate(uref, n)),
                    );
                }
            }
            // A type and its same-file extension share a qualified name, so
            // both owners yield the same member: keep one copy per node.
            raw_matched.sort_unstable_by(|a, b| a.id.cmp(&b.id));
            raw_matched.dedup_by(|a, b| a.id == b.id);
            let mut matched = filter_swift_overloads(uref, raw_matched);
            if SWIFT_STDLIB_METHODS.contains(&method_name)
                && split_swift_call_selector(&uref.reference_name).1.is_none()
            {
                matched.retain(|n| {
                    !matches!(
                        n.kind,
                        NodeKind::Function | NodeKind::Method | NodeKind::Constructor
                    ) || swift_sig_accepts_short_unlabeled(n.signature.as_deref())
                });
            }
            if matched.len() == 1 {
                return Some(ResolvedRef {
                    original: uref.clone(),
                    target_node_id: matched[0].id.clone(),
                    confidence: 0.95,
                    resolved_by: SWIFT_TYPED.to_string(),
                });
            }
            if matched.len() > 1 {
                let winners = Self::find_best_matches(uref, &matched, &self.import_index);
                let [best] = winners.as_slice() else {
                    return None;
                };
                if is_unsupported_declaration(uref, best, &matched, &self.node_id_cache) {
                    return None;
                }
                return Some(ResolvedRef {
                    original: uref.clone(),
                    target_node_id: best.id.clone(),
                    confidence: 0.9,
                    resolved_by: SWIFT_TYPED.to_string(),
                });
            }
            // Step into superclasses / conformed protocols declared in signatures.
            let mut next_owners: Vec<&'a Node> = Vec::new();
            for owner in &owners {
                for base_name in swift_base_types(owner.signature.as_deref().unwrap_or("")) {
                    if let Some(base_nodes) = self.name_cache.get(base_name) {
                        for b in base_nodes {
                            if self.is_swift_owner_candidate(uref, b)
                                && visited.insert(b.id.as_str())
                            {
                                next_owners.push(b);
                            }
                        }
                    }
                }
            }
            if next_owners.is_empty() {
                break;
            }
            owners = next_owners;
        }
        None
    }

    /// Swift dotted-receiver fallback (`recv.method` or `self.method`).
    ///
    /// Calls through an untyped foreign receiver on common Swift stdlib/Foundation
    /// method names (`append`, `sorted`, `encode`, `close`, etc.) are declined
    /// outright so they never forge phantom edges or self-recursion.
    fn try_swift_dotted_match(
        &self,
        uref: &UnresolvedRef,
        simple_name: &str,
    ) -> Option<ResolvedRef> {
        let receiver = uref
            .reference_name
            .rsplit_once('.')
            .map_or("", |(recv, _)| recv);
        if receiver.is_empty() {
            return self.try_swift_implicit_member(uref, simple_name);
        }
        if receiver == "super" {
            return self.try_swift_super_member(uref, simple_name);
        }
        if receiver == "self" {
            // Restrict `self.method()` to the caller's own owner type/file.
            let caller = self.node_id_cache.get(uref.from_node_id.as_str())?;
            let own_candidates = filter_swift_overloads(
                uref,
                self.name_cache
                    .get(simple_name)?
                    .iter()
                    .copied()
                    .filter(|n| self.is_candidate(uref, n))
                    .filter(|n| {
                        n.file_path == uref.file_path
                            || (is_method_kind(&caller.kind)
                                && is_method_kind(&n.kind)
                                && same_owner(&caller.qualified_name, &n.qualified_name))
                    })
                    .collect(),
            );
            if own_candidates.is_empty() {
                return None;
            }
            return resolve_from_filtered_named(
                uref,
                &own_candidates,
                SIMPLE_NAME_MATCH,
                &self.import_index,
                Reachability::Unrestricted,
                &self.node_id_cache,
            );
        }

        if SWIFT_STDLIB_METHODS.contains(&simple_name) {
            return None;
        }
        self.try_exact_name_match_scoped(
            uref,
            simple_name,
            Reachability::Required,
            SIMPLE_NAME_MATCH,
            None,
        )
    }

    /// Whether `candidate_file` is visible from `caller_file` under `SwiftPM` target
    /// boundaries (`Sources/<Target>` and `Tests/<TestTarget>`).
    fn swift_target_visible(&self, caller_file: &str, candidate_file: &str) -> bool {
        if !is_swift(caller_file) || !is_swift(candidate_file) || caller_file == candidate_file {
            return true;
        }
        let caller_target = swift_spm_target(caller_file, &self.swift_package_roots);
        let cand_target = swift_spm_target(candidate_file, &self.swift_package_roots);

        // Production or other test targets cannot depend on a Tests/<Target> directory.
        if let Some((true, test_target)) = cand_target {
            return matches!(caller_target, Some((true, caller)) if caller == test_target);
        }

        if let (Some((_, caller_name)), Some((false, cand_name))) = (caller_target, cand_target) {
            if caller_name == cand_name {
                return true;
            }
            return self
                .import_index
                .get(caller_file)
                .is_some_and(|imports| imports.contains(cand_name));
        }

        true
    }

    /// Whether `node` may be the target of `uref` at all: its kind fits the
    /// reference, it is not the caller's own type reached through a call on
    /// another value, it respects `SwiftPM` target visibility, and it is not an
    /// associated type named by a bare type.
    fn is_candidate(&self, uref: &UnresolvedRef, node: &Node) -> bool {
        kind_compatible(uref, &node.kind)
            && !self.is_own_type_via_other_value(uref, node)
            && !self.is_associated_type_of_bare_type_ref(uref, node)
            && !is_foreign_private_swift(uref, node)
            && !self.is_foreign_private_csharp_call(uref, node)
            && self.swift_target_visible(&uref.file_path, &node.file_path)
    }

    /// Whether binding `uref` to `node` would make a call on another value
    /// land on the caller itself or on a method of the caller's own type.
    ///
    /// `self.map.contains_key(key)` inside `Map::contains_key` calls the
    /// inner map's method. Its only same-named candidate in the file is the
    /// wrapper, so the name strategies bound the call to its own caller and
    /// created fake recursion (#1109); `self.items.clear()` in
    /// `InlineTable::clear` bound to the type's other `clear` in the same way.
    /// A call on `self`/`this` may target its own type. The C# receiver
    /// fallback applies the same rule (#642).
    ///
    /// Rust refs only lose the caller itself. A bare-name ref also stands for
    /// `self.f()` calls whose typed `Type::f` ref does not resolve (generic
    /// impls): dropping the whole own type cost 3% of `serde_json`'s call
    /// recall in the SCIP comparison. The dotted ref beside it must resolve
    /// the same way, or it adds a second edge to another type's method.
    fn is_own_type_via_other_value(&self, uref: &UnresolvedRef, node: &Node) -> bool {
        let is_self = node.id == uref.from_node_id;
        match receiver_shape(uref) {
            ReceiverShape::Foreign if lang_from_path(&uref.file_path) == "rust" => return is_self,
            ReceiverShape::Foreign => {}
            ReceiverShape::MaybeForeign => return is_self && is_method_kind(&node.kind),
            ReceiverShape::NoReceiver | ReceiverShape::OwnObject => return false,
        }
        if is_self {
            return true;
        }
        let Some(caller) = self.node_id_cache.get(uref.from_node_id.as_str()) else {
            return false;
        };
        is_method_kind(&caller.kind)
            && is_method_kind(&node.kind)
            && same_owner(&caller.qualified_name, &node.qualified_name)
    }

    /// Whether a bare Rust type reference would bind to an associated type.
    ///
    /// `type Item = ...;` inside an `impl` or `trait` is reachable only as
    /// `Self::Item` or `T::Item`, never as a bare `Item`, so a bare `Item` in a
    /// signature names a module-level type (#1109).
    fn is_associated_type_of_bare_type_ref(&self, uref: &UnresolvedRef, node: &Node) -> bool {
        matches!(uref.reference_kind, EdgeKind::TypeOf | EdgeKind::Returns)
            && node.kind == NodeKind::TypeAlias
            && !uref.reference_name.contains("::")
            && lang_from_path(&uref.file_path) == "rust"
            && node
                .parent_id
                .as_deref()
                .and_then(|id| self.node_id_cache.get(id))
                .is_some_and(|parent| matches!(parent.kind, NodeKind::Impl | NodeKind::Trait))
    }

    /// The `same-file-blocklist` strategy: a blocklisted common name binds
    /// only to the one same-file candidate, and only when the call shape
    /// allows that candidate.
    ///
    /// A blocklisted name on a receiver whose type is unknown
    /// (`self.map.clear()`, `buf.clone()`) is a call on some other object,
    /// usually a standard-library type, so the same-file method with that name
    /// is almost never the target: SCIP measured this strategy at 5% and 7%
    /// precision on `serde_json` and `toml_edit` (#1109). Such a call stays
    /// unresolved. A Rust bare-name ref may be the sibling of such a call, so
    /// it may still bind to a free function but not to a method.
    ///
    /// A path names its owner: `Box::new()` and `fmt::Result` bind only to a
    /// candidate in `scope` (`Box`, `fmt`), never to the file's own `new` or
    /// `Result`.
    fn same_file_blocklist_match(
        &self,
        uref: &UnresolvedRef,
        name: &str,
        scope: Option<&str>,
    ) -> Option<ResolvedRef> {
        let receiver = receiver_shape(uref);
        if receiver == ReceiverShape::Foreign {
            return None;
        }
        // Still apply the same kind-compatibility filter as the non-blocklist
        // path — otherwise a `Calls` ref to `new()` happily binds to a
        // same-file `struct new` because that's the only same-file node with
        // the name.
        let candidates = self.name_cache.get(name)?;
        let same_file: Vec<&Node> = candidates
            .iter()
            .copied()
            .filter(|n| n.file_path == uref.file_path)
            .filter(|n| self.is_candidate(uref, n))
            .filter(|n| receiver != ReceiverShape::MaybeForeign || !is_method_kind(&n.kind))
            .filter(|n| scope.is_none_or(|scope| self.is_in_scope(n, scope)))
            .collect();
        let [only] = same_file.as_slice() else {
            return None;
        };
        Some(ResolvedRef {
            original: uref.clone(),
            target_node_id: only.id.clone(),
            confidence: SAME_FILE_BLOCKLIST_CONFIDENCE,
            resolved_by: ResolvedBy::SameFileBlocklist.as_str().to_string(),
        })
    }

    /// Strategy 2: exact name match using the name cache.
    fn try_exact_name_match(&self, uref: &UnresolvedRef) -> Option<ResolvedRef> {
        let lookup_name = if is_swift(&uref.file_path) && uref.reference_kind == EdgeKind::Calls {
            split_swift_call_selector(&uref.reference_name).0
        } else {
            uref.reference_name.as_str()
        };

        // Skip cross-file resolution for blocklisted names (too ambiguous).
        if CROSS_FILE_BLOCKLIST.contains(&lookup_name) {
            return self.same_file_blocklist_match(uref, lookup_name, None);
        }

        let raw_candidates = self.name_cache.get(lookup_name)?;
        // Filter by node-kind compatibility with the reference kind. An
        // `Implements`/`Extends`/`DerivesMacro` ref like `impl Default for X`
        // must NOT bind to an unrelated node kind (e.g. a local
        // `enum_variant Default`) just because the names match — that
        // poisons `tokensave_rank` and every downstream graph query.
        let kind_filtered: Vec<&Node> = filter_swift_overloads(
            uref,
            raw_candidates
                .iter()
                .copied()
                .filter(|n| self.is_candidate(uref, n))
                .collect(),
        );
        if kind_filtered.is_empty() {
            return None;
        }
        let candidates: &[&Node] = if kind_filtered.len() == raw_candidates.len() {
            raw_candidates
        } else {
            // Cache the filtered subset in a local Vec so the downstream
            // helpers see the same shape. Allocating here only on the
            // shrunk path keeps the happy path zero-copy.
            return resolve_from_filtered(
                uref,
                &kind_filtered,
                &self.import_index,
                &self.node_id_cache,
            );
        };

        if candidates.len() == 1 {
            let ref_lang = lang_from_path(&uref.file_path);
            // Being the only candidate is not evidence. #508 taught the
            // dotted-receiver path this; the bare-name path never learned it,
            // so a production function declaring a local `exe` acquired an edge
            // to a pytest fixture named `exe` purely because the fixture was
            // the only symbol of that name in the project (#522). Scoped by
            // language: see `bare_name_needs_evidence`.
            if bare_name_needs_evidence(ref_lang)
                && !is_plausibly_reachable(
                    uref,
                    candidates[0],
                    &self.import_index,
                    &self.node_id_cache,
                )
            {
                return None;
            }
            let candidate_lang = lang_from_path(&candidates[0].file_path);
            let confidence = if ref_lang != "unknown"
                && candidate_lang != "unknown"
                && !same_language_family(ref_lang, candidate_lang)
            {
                0.5
            } else {
                0.9
            };
            return Some(ResolvedRef {
                original: uref.clone(),
                target_node_id: candidates[0].id.clone(),
                confidence,
                resolved_by: "exact-match".to_string(),
            });
        }

        // Multiple candidates -- score them. A single winner is the answer; a
        // tie is recorded as an ambiguity instead of resolved arbitrarily.
        let winners = Self::find_best_matches(uref, candidates, &self.import_index);
        let [best] = winners.as_slice() else {
            return None;
        };
        if is_unsupported_declaration(uref, best, candidates, &self.node_id_cache) {
            return None;
        }

        Some(ResolvedRef {
            original: uref.clone(),
            target_node_id: best.id.clone(),
            confidence: SCORED_MATCH_CONFIDENCE,
            resolved_by: ResolvedBy::ExactMatchScored.as_str().to_string(),
        })
    }

    fn try_exact_name_match_simple(
        &self,
        uref: &UnresolvedRef,
        simple_name: &str,
        reachability: Reachability,
        tag: &str,
    ) -> Option<ResolvedRef> {
        self.try_exact_name_match_scoped(uref, simple_name, reachability, tag, None)
    }

    /// Matches the trailing name of a path or receiver call.
    ///
    /// `scope` is a module or type the reference names explicitly
    /// (`alpha` in `crate::alpha::helper`, `Config` in `Config::check`). When
    /// some candidates live in that scope, the others are dropped before
    /// scoring: without this, the same-file bonus bound
    /// `crate::alpha::helper()` in `beta.rs` to `beta::helper` (#1109).
    /// When no candidate lives there, the scope is ignored, as before.
    fn try_exact_name_match_scoped(
        &self,
        uref: &UnresolvedRef,
        simple_name: &str,
        reachability: Reachability,
        tag: &str,
        scope: Option<&str>,
    ) -> Option<ResolvedRef> {
        if CROSS_FILE_BLOCKLIST.contains(&simple_name) {
            let path_scope = scope.filter(|_| uref.reference_name.contains("::"));
            return self.same_file_blocklist_match(uref, simple_name, path_scope);
        }

        let raw_candidates = self.name_cache.get(simple_name)?;
        let mut kind_filtered: Vec<&Node> = filter_swift_overloads(
            uref,
            raw_candidates
                .iter()
                .copied()
                .filter(|n| self.is_candidate(uref, n))
                .collect(),
        );
        if let Some(scope) = scope {
            let in_scope: Vec<&Node> = kind_filtered
                .iter()
                .copied()
                .filter(|n| self.is_in_scope(n, scope))
                .collect();
            if !in_scope.is_empty() {
                kind_filtered = in_scope;
            }
        }
        if kind_filtered.is_empty() {
            return None;
        }
        let candidates: &[&Node] = if kind_filtered.len() == raw_candidates.len() {
            raw_candidates
        } else {
            return resolve_from_filtered_named(
                uref,
                &kind_filtered,
                tag,
                &self.import_index,
                reachability,
                &self.node_id_cache,
            );
        };

        if candidates.len() == 1 {
            if reachability == Reachability::Required
                && !is_plausibly_reachable(
                    uref,
                    candidates[0],
                    &self.import_index,
                    &self.node_id_cache,
                )
            {
                return None;
            }
            let ref_lang = lang_from_path(&uref.file_path);
            let candidate_lang = lang_from_path(&candidates[0].file_path);
            let confidence = if ref_lang != "unknown"
                && candidate_lang != "unknown"
                && !same_language_family(ref_lang, candidate_lang)
            {
                0.5
            } else {
                0.9
            };
            return Some(ResolvedRef {
                original: uref.clone(),
                target_node_id: candidates[0].id.clone(),
                confidence,
                resolved_by: tag.to_string(),
            });
        }

        let winners = Self::find_best_matches(uref, candidates, &self.import_index);
        let [best] = winners.as_slice() else {
            return None;
        };
        if is_unsupported_declaration(uref, best, candidates, &self.node_id_cache) {
            return None;
        }

        Some(ResolvedRef {
            original: uref.clone(),
            target_node_id: best.id.clone(),
            confidence: SCORED_MATCH_CONFIDENCE,
            resolved_by: format!("{tag}-scored"),
        })
    }

    /// Whether `node` lives in the module or type named `scope`: its file is
    /// that module, one of its owners has that name, or its qualified name
    /// has that segment.
    fn is_in_scope(&self, node: &Node, scope: &str) -> bool {
        // `Map<String, Value>` is the type `Map`.
        let names_scope = |name: &str| name.split('<').next().map(str::trim) == Some(scope);
        if module_name(&node.file_path) == Some(scope) {
            return true;
        }
        if node
            .qualified_name
            .rsplit_once("::")
            .is_some_and(|(owners, _)| owners.split("::").any(names_scope))
        {
            return true;
        }
        let mut owner = node.parent_id.as_deref();
        for _ in 0..MAX_SCOPE_OWNER_DEPTH {
            let Some(parent) = owner.and_then(|id| self.node_id_cache.get(id)) else {
                break;
            };
            if parent.kind == NodeKind::File {
                break;
            }
            if names_scope(&parent.name) {
                return true;
            }
            owner = parent.parent_id.as_deref();
        }
        false
    }

    /// The module a dotted receiver names, when it is an imported module
    /// rather than a value: `alpha` in `alpha.helper()` after
    /// `import * as alpha from "./alpha"` (TypeScript) or `import alpha`
    /// (Python). Any other receiver is a value and names no scope.
    fn module_receiver_scope<'r>(&self, uref: &'r UnresolvedRef) -> Option<&'r str> {
        let (receiver, _) = uref.reference_name.rsplit_once('.')?;
        if receiver.is_empty() || !receiver.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return None;
        }
        let imports = self.import_index.get(&uref.file_path)?;
        let imported = imports.iter().any(|entry| {
            entry == receiver
                || entry.rsplit('.').next() == Some(receiver)
                || module_name(entry) == Some(receiver)
        });
        imported.then_some(receiver)
    }

    /// Whether a `Q::Name` path cannot name a project
    /// declaration through its last segment.
    ///
    /// `Self::Error` and `V::Value` are associated types: their last segment
    /// is no evidence for a project type named `Error` or `Value`, and binding
    /// them that way was a recurring SCIP contradiction (#1109). The same goes
    /// for a qualified projection (`<V as Visitor>::Value`), a type parameter
    /// (an upper-case qualifier that names nothing in the graph), and a
    /// standard-library path (`std::io::Error`, Rust only).
    fn is_unresolvable_path(&self, uref: &UnresolvedRef, qualifier: &str) -> bool {
        if lang_from_path(&uref.file_path) == "rust"
            && qualifier
                .split("::")
                .next()
                .is_some_and(|root| RUST_EXTERNAL_ROOTS.contains(&root))
        {
            return true;
        }
        if !matches!(uref.reference_kind, EdgeKind::TypeOf | EdgeKind::Returns) {
            return false;
        }
        if qualifier == SELF_TYPE || qualifier.starts_with('<') {
            return true;
        }
        !qualifier.contains("::")
            && qualifier.chars().next().is_some_and(char::is_uppercase)
            && !self.is_known_name(qualifier)
    }

    /// Scores one candidate against a reference.
    ///
    /// Scoring heuristics:
    /// - Same file as reference: +100
    /// - Directory proximity (shared path segments): +5 per segment, capped at +40
    /// - Same language: +50, cross-language: -80
    /// - Exported / pub visibility: +10
    /// - Callable kind (function/method) when the ref kind is `Calls`: +25
    /// - Line proximity (same file only): +20 - (`line_distance` / 10)
    /// - Import match (caller imports this name): +30
    ///
    /// Extracted from the match search so ambiguity can be detected by
    /// comparing scores rather than re-deriving them (#378).
    fn score_candidate(
        uref: &UnresolvedRef,
        node: &Node,
        import_index: &HashMap<String, HashSet<String>>,
    ) -> i64 {
        let ref_lang = lang_from_path(&uref.file_path);
        let mut score: i64 = 0;

        // Same file bonus
        if node.file_path == uref.file_path {
            score += 100;

            // Line proximity bonus (same file only)
            let distance = node.start_line.abs_diff(uref.line);
            let proximity = 20_i64.saturating_sub(i64::from(distance) / 10);
            score += proximity.max(0);
        } else {
            // Directory proximity bonus (different files only)
            score += path_proximity(&uref.file_path, &node.file_path);
        }

        // Language matching
        let candidate_lang = lang_from_path(&node.file_path);
        if ref_lang != "unknown" && candidate_lang != "unknown" {
            if same_language_family(ref_lang, candidate_lang) {
                score += 50;
            } else {
                score -= 80;
            }
        }

        // Header declares, source defines, a caller wants the body; small enough that directory
        // proximity still decides between two definitions.
        if is_c_family(ref_lang) && is_c_family(candidate_lang) && !is_header_path(&node.file_path)
        {
            score += 20;
        }

        // Exported / pub bonus
        if node.visibility == Visibility::Pub {
            score += 10;
        }

        // Callable kind bonus for Calls references
        if uref.reference_kind == EdgeKind::Calls
            && matches!(
                node.kind,
                NodeKind::Function
                    | NodeKind::Method
                    | NodeKind::SingletonMethod
                    | NodeKind::StructMethod
                    | NodeKind::Constructor
                    | NodeKind::AbstractMethod
            )
        {
            score += 25;
        }

        // Import match bonus: caller explicitly imports a name that matches
        if let Some(imports) = import_index.get(&uref.file_path) {
            if imports.contains(&node.name) {
                score += 30;
            }
        }

        score
    }

    /// Reports the candidates behind an unresolved reference, when the reason
    /// it went unresolved was a tie rather than an absence.
    ///
    /// Run only over refs that already failed, so it costs one name lookup and
    /// a rescore for a minority of references rather than threading state
    /// through the parallel resolution pass.
    ///
    /// Returns `None` when the name is simply unknown, or when a candidate won
    /// outright (in which case the ref failed for some other reason), so the
    /// record stays limited to genuine ties (#412).
    fn explain_ambiguity(&self, uref: &UnresolvedRef) -> Option<AmbiguousCall> {
        if self
            .node_id_cache
            .get(uref.from_node_id.as_str())
            .is_some_and(|node| node.kind == NodeKind::Route)
        {
            return None;
        }
        if uref.reference_kind != EdgeKind::Calls {
            return None;
        }
        // A GDScript typed ref that did not resolve is not a name tie: its
        // receiver-qualified sibling at the same site explains any tie (#597).
        if has_typed_receiver_refs(&uref.file_path) && uref.reference_name.contains("::") {
            return None;
        }
        let simple_name = simple_ref_name(&uref.reference_name);
        let raw = self.name_cache.get(simple_name)?;
        // A template's bare call only ever competes among helpers; a tie
        // among unrelated same-named methods is not an ambiguity it has.
        let template_bare = is_ruby_template(&uref.file_path) && simple_name == uref.reference_name;
        let candidates: Vec<&Node> = raw
            .iter()
            .copied()
            .filter(|n| kind_compatible(uref, &n.kind))
            .filter(|n| {
                !template_bare || n.file_path == uref.file_path || is_ruby_template_helper(n)
            })
            .collect();

        let winners = Self::find_best_matches(uref, &candidates, &self.import_index);
        if winners.len() < 2 {
            return None;
        }

        Some(AmbiguousCall {
            from_node_id: uref.from_node_id.clone(),
            reference_name: uref.reference_name.clone(),
            file_path: uref.file_path.clone(),
            line: uref.line,
            column: uref.column,
            // `find_best_matches` already orders by id, so the record is
            // stable across runs.
            candidate_node_ids: winners.into_iter().map(|n| n.id).collect(),
        })
    }

    /// Every candidate tied for the best score.
    ///
    /// Returns the winners rather than *a* winner, because when several
    /// candidates score identically the evidence genuinely does not separate
    /// them and choosing one is a coin flip. Before this the comparison was
    /// `if score > best_score`, so the first candidate the scan reached won —
    /// and "first" is file enumeration order, which made the graph a function
    /// of the filesystem rather than of the source (#378, #412).
    ///
    /// Callers decide what a tie means for them. A single winner resolves
    /// normally; several are recorded as an ambiguity with their candidates,
    /// so the information reaches a reader who can judge it from the source
    /// instead of being discarded or guessed at.
    ///
    /// Ordered by node id so the candidate list itself is stable across runs.
    fn find_best_matches(
        uref: &UnresolvedRef,
        candidates: &[&Node],
        import_index: &HashMap<String, HashSet<String>>,
    ) -> Vec<Node> {
        if candidates.is_empty() {
            return Vec::new();
        }

        let scored: Vec<(i64, &&Node)> = candidates
            .iter()
            .map(|node| (Self::score_candidate(uref, node, import_index), node))
            .collect();
        let Some(best_score) = scored.iter().map(|(score, _)| *score).max() else {
            return Vec::new();
        };

        let mut winners: Vec<Node> = scored
            .into_iter()
            .filter(|(score, _)| *score == best_score)
            .map(|(_, node)| (*node).clone())
            .collect();
        winners.sort_by(|a, b| a.id.cmp(&b.id));
        winners
    }
}

/// Directory prefixes of every indexed `Package.swift` manifest: `""` for one at
/// the project root, `"Packages/Core/"` for `Packages/Core/Package.swift`.
fn swift_package_roots<'a>(file_nodes: &HashMap<&'a str, &'a Node>) -> HashSet<&'a str> {
    file_nodes
        .keys()
        .filter_map(|path| {
            let prefix = path.strip_suffix(SWIFT_PACKAGE_MANIFEST)?;
            (prefix.is_empty() || prefix.ends_with('/')).then_some(prefix)
        })
        .collect()
}

/// `SwiftPM` target classification `(is_test_target, target_name)` of a path
/// under `<root>/Sources/<Target>/...` or `<root>/Tests/<TestTarget>/...`.
///
/// `is_package_root` decides which directory prefixes (with trailing `/`, or
/// empty) hold a package. The target must be a directory: a file placed
/// directly in `Sources/` (the Tuist and `XcodeGen` layout) names no target.
fn swift_spm_target_where(
    file_path: &str,
    is_package_root: impl Fn(&str) -> bool,
) -> Option<(bool, &str)> {
    let mut offset = 0;
    let mut rest = file_path;
    while let Some((segment, tail)) = rest.split_once('/') {
        let is_test = match segment {
            SWIFT_SPM_SOURCES_DIR => Some(false),
            SWIFT_SPM_TESTS_DIR => Some(true),
            _ => None,
        };
        if let Some(is_test) = is_test {
            if is_package_root(&file_path[..offset]) {
                return tail
                    .split_once('/')
                    .filter(|(target, _)| !target.is_empty())
                    .map(|(target, _)| (is_test, target));
            }
        }
        offset += segment.len() + 1;
        rest = tail;
    }
    None
}

/// `SwiftPM` target of `file_path`, counting only packages with an indexed manifest.
fn swift_spm_target<'p>(
    file_path: &'p str,
    package_roots: &HashSet<&str>,
) -> Option<(bool, &'p str)> {
    swift_spm_target_where(file_path, |prefix| package_roots.contains(prefix))
}

/// Whether `node` is a `static`/`class` function or property whose declared
/// type is `owner` (or `Self`), the shape an implicit member expression needs.
fn is_swift_static_member_returning(node: &Node, owner: &str) -> bool {
    let Some(sig) = node.signature.as_deref() else {
        return false;
    };
    let is_static = sig
        .split_whitespace()
        .take_while(|token| !matches!(*token, "func" | "var" | "let"))
        .any(|token| token == "static" || token == "class");
    if !is_static {
        return false;
    }
    let declared = match node.kind {
        NodeKind::Property | NodeKind::Field => sig
            .split_once(':')
            .map(|(_, ty)| ty.split(['=', '{']).next().unwrap_or(ty)),
        _ => sig
            .rsplit_once("->")
            .map(|(_, ty)| ty.split(" where ").next().unwrap_or(ty)),
    };
    let Some(declared) = declared else {
        return false;
    };
    let base = declared
        .trim()
        .trim_end_matches(['?', '!'])
        .split('<')
        .next()
        .unwrap_or("")
        .rsplit('.')
        .next()
        .unwrap_or("")
        .trim();
    base == owner || base == SELF_TYPE
}

/// A `private` / `fileprivate` Swift declaration in another file than the
/// Swift reference, which cannot see it.
fn is_foreign_private_swift(uref: &UnresolvedRef, node: &Node) -> bool {
    is_swift(&uref.file_path)
        && is_swift(&node.file_path)
        && node.file_path != uref.file_path
        && node.visibility == Visibility::Private
}

/// Swift declaration kinds that own members.
fn is_swift_type_kind(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Class
            | NodeKind::Struct
            | NodeKind::Enum
            | NodeKind::Interface
            | NodeKind::Extension
    )
}

/// Extract base class / conformed protocol names from a Swift declaration signature.
fn swift_base_types(signature: &str) -> Vec<&str> {
    let Some((_, rest)) = signature.split_once(':') else {
        return Vec::new();
    };
    let rest = rest.split('{').next().unwrap_or(rest);
    let rest = rest.split(" where ").next().unwrap_or(rest);
    rest.split(',')
        .filter_map(|part| {
            let trimmed = part.trim();
            let base = trimmed.split('<').next()?.trim();
            let last = base.rsplit('.').next()?.trim();
            (!last.is_empty() && last.chars().all(|c| c.is_alphanumeric() || c == '_'))
                .then_some(last)
        })
        .collect()
}

/// Narrow Swift callable overload candidates sharing the same qualified name by
/// matching call-site argument labels/arity against parameter signatures.
fn filter_swift_overloads<'n>(uref: &UnresolvedRef, candidates: Vec<&'n Node>) -> Vec<&'n Node> {
    if !is_swift(&uref.file_path) || uref.reference_kind != EdgeKind::Calls || candidates.is_empty()
    {
        return candidates;
    }
    let (_, selector) = split_swift_call_selector(&uref.reference_name);
    if let Some(call_labels) = selector {
        return candidates
            .iter()
            .copied()
            .filter(|n| swift_sig_matches_node(n, &call_labels))
            .collect();
    }
    if candidates.len() < 2 {
        return candidates;
    }
    // Only narrow unlabeled/0-1-arg calls when multiple candidates share
    // a qualified name (true overloads), leaving singletons/function refs intact.
    let mut has_overload_group = false;
    for (idx, a) in candidates.iter().enumerate() {
        if candidates[idx + 1..]
            .iter()
            .any(|b| a.qualified_name == b.qualified_name)
        {
            has_overload_group = true;
            break;
        }
    }
    if !has_overload_group {
        return candidates;
    }
    let filtered: Vec<&'n Node> = candidates
        .iter()
        .copied()
        .filter(|n| swift_sig_accepts_short_unlabeled(n.signature.as_deref()))
        .collect();
    if filtered.is_empty() {
        candidates
    } else {
        filtered
    }
}

/// Parse Swift callable parameter specs `(external_label, has_default, is_variadic)` from `signature`.
fn parse_swift_signature_params(signature: &str) -> Option<Vec<(String, bool, bool)>> {
    let inner = swift_parameter_clause(signature)?;
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    let bytes = inner.as_bytes();
    let mut params = Vec::new();
    let mut depth = 0i32;
    let mut seg_start = 0;
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'<' | b'[' => depth += 1,
            // The `>` of a function type's `->` arrow closes nothing.
            b'>' if i > 0 && bytes[i - 1] == b'-' => {}
            b')' | b'>' | b']' => depth -= 1,
            b',' if depth == 0 => {
                if let Some(p) = parse_swift_single_param(&inner[seg_start..i]) {
                    params.push(p);
                }
                seg_start = i + 1;
            }
            _ => {}
        }
    }
    if let Some(p) = parse_swift_single_param(&inner[seg_start..]) {
        params.push(p);
    }
    Some(params)
}

/// The text between the parentheses of a declaration's parameter clause.
///
/// Attribute arguments (`@available(macOS 10.15, *)`, `@objc(run:)`) come
/// before the clause in a stored signature and are skipped, as is any `<...>`
/// generic clause, so the first parenthesis left is the parameter list.
fn swift_parameter_clause(signature: &str) -> Option<&str> {
    let bytes = signature.as_bytes();
    let mut i = 0;
    let mut angle_depth = 0i32;
    while i < bytes.len() {
        match bytes[i] {
            b'@' if angle_depth == 0 => {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if bytes.get(i) == Some(&b'(') {
                    i = swift_matching_paren(bytes, i)? + 1;
                }
                continue;
            }
            b'<' => angle_depth += 1,
            b'>' if angle_depth > 0 => angle_depth -= 1,
            b'(' if angle_depth == 0 => {
                let close = swift_matching_paren(bytes, i)?;
                return signature.get(i + 1..close);
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Index of the `)` matching the `(` at `open`, or `None` when unbalanced.
fn swift_matching_paren(bytes: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (offset, &b) in bytes.get(open..)?.iter().enumerate() {
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + offset);
                }
            }
            _ => {}
        }
    }
    None
}

fn parse_swift_single_param(param: &str) -> Option<(String, bool, bool)> {
    let trimmed = param.trim();
    if trimmed.is_empty() {
        return None;
    }
    let has_default = trimmed.contains('=');
    let (head, tail) = match trimmed.split_once(':') {
        Some((h, t)) => (h.trim(), Some(t)),
        None => (trimmed, None),
    };
    let is_variadic = tail.is_some_and(|ty| {
        ty.split('=')
            .next()
            .is_some_and(|t| t.trim().ends_with("..."))
    });
    // A parameter attribute (`@ViewBuilder content: ...`) precedes its label.
    let label = head
        .split_whitespace()
        .find(|token| !token.starts_with('@'))?
        .to_string();
    Some((label, has_default, is_variadic))
}

fn swift_sig_matches_node(node: &Node, call_labels: &[&str]) -> bool {
    if !matches!(
        node.kind,
        NodeKind::Function | NodeKind::Method | NodeKind::Constructor
    ) {
        return true;
    }
    swift_sig_matches_labels(node.signature.as_deref(), call_labels)
}

fn swift_sig_matches_labels(signature: Option<&str>, call_labels: &[&str]) -> bool {
    let Some(params) = signature.and_then(parse_swift_signature_params) else {
        return true;
    };
    let mut li = 0usize;
    for (label, has_default, is_variadic) in &params {
        let call_label = call_labels.get(li).copied();
        if call_label == Some(SWIFT_TRAILING_CLOSURE_LABEL) || call_label == Some(label.as_str()) {
            li += 1;
            if *is_variadic {
                while call_labels.get(li).copied() == Some("_") {
                    li += 1;
                }
            }
        } else if !*has_default && !*is_variadic {
            return false;
        }
    }
    li == call_labels.len()
}

fn swift_sig_accepts_short_unlabeled(signature: Option<&str>) -> bool {
    let Some(params) = signature.and_then(parse_swift_signature_params) else {
        return true;
    };
    let required: Vec<&str> = params
        .iter()
        .filter(|(_, has_default, is_variadic)| !*has_default && !*is_variadic)
        .map(|(lbl, _, _)| lbl.as_str())
        .collect();
    required.is_empty() || (required.len() == 1 && required[0] == "_")
}

/// True when an unresolved-ref's edge kind is structurally compatible
/// with a candidate target node's kind.
///
/// Without this check, the resolver fuzzy-binds `impl Default for X`
/// (an `Implements` ref) to whatever local node happens to share the
/// name `Default` — e.g. a `Token::Default` enum variant in a parser
/// crate. That poisons `tokensave_rank --edge-kind implements`,
/// `tokensave_impls`, and the type-hierarchy tools.
///
/// The compatibility matrix is deliberately conservative: when the
/// edge kind constrains the target shape (`Implements`/`Extends`/
/// `DerivesMacro` must target a trait or interface; `Calls` must
/// target a callable), we enforce it. Everything else stays permissive
/// (e.g. `Uses` accepts any kind because imports cover the full type
/// system).
///
/// A Ruby `Implements` ref (`include`/`prepend`/`extend Mixin`, indexed by
/// the extractor as `NodeKind::Module`) resolves *exclusively* to a
/// `NodeKind::Module` target — never to the shared Trait/Class/etc. list.
/// Ruby itself enforces this: `include SomeClass` raises `TypeError: wrong
/// argument type Class (expected Module)`. Keeping the allowance exclusive
/// (rather than additive to the shared list) also matters when a project
/// indexes both a `class Foo` and a `module Foo` — an additive rule would let
/// `try_qualified_match` bind to whichever sorts first in the suffix index,
/// silently picking the class.
fn kind_compatible(uref: &UnresolvedRef, target_kind: &NodeKind) -> bool {
    match uref.reference_kind {
        EdgeKind::Implements if lang_from_path(&uref.file_path) == "ruby" => {
            matches!(target_kind, NodeKind::Module)
        }
        // A VHDL architecture implements an entity, and an entity is indexed
        // as a `Module` because an instantiation targets it (#344).
        EdgeKind::Implements if lang_from_path(&uref.file_path) == "vhdl" => {
            matches!(target_kind, NodeKind::Module)
        }
        // A VHDL `use` clause names a package. The package body is indexed as
        // an `Impl` with the same name; left permissive, `Uses` would tie
        // between the two and resolve to neither.
        EdgeKind::Uses if lang_from_path(&uref.file_path) == "vhdl" => {
            matches!(target_kind, NodeKind::Package)
        }
        // A C# `using Namespace;` directive (emitted from a `use:` node) names
        // a namespace — never a method, field, property, or Markdown heading.
        EdgeKind::Uses
            if lang_from_path(&uref.file_path) == "csharp"
                && uref.from_node_id.starts_with("use:") =>
        {
            matches!(target_kind, NodeKind::Namespace)
        }
        EdgeKind::Implements | EdgeKind::Extends | EdgeKind::DerivesMacro => {
            matches!(
                target_kind,
                NodeKind::Trait
                    | NodeKind::Interface
                    | NodeKind::InterfaceType
                    | NodeKind::Class
                    | NodeKind::InnerClass
                    | NodeKind::Record
                    | NodeKind::Struct
                    | NodeKind::AbstractMethod
                    | NodeKind::SealedClass
                    | NodeKind::Annotation
                    | NodeKind::TypeAlias
            )
        }
        // An HDL instantiation names a module or interface and nothing else
        // (#344). Left permissive, `child u_child (...)` would happily bind to
        // any same-named symbol in any language in the index — a vendor cell
        // that is not indexed must produce no edge, not a fabricated one.
        EdgeKind::Instantiates => matches!(
            target_kind,
            NodeKind::Module | NodeKind::Interface | NodeKind::InterfaceType
        ),
        EdgeKind::Calls if is_swift(&uref.file_path) => matches!(
            target_kind,
            NodeKind::Function
                | NodeKind::Method
                | NodeKind::SingletonMethod
                | NodeKind::StructMethod
                | NodeKind::Constructor
                | NodeKind::AbstractMethod
                | NodeKind::ArrowFunction
                | NodeKind::Procedure
                | NodeKind::Macro
                | NodeKind::Property
        ),
        EdgeKind::Calls => matches!(
            target_kind,
            NodeKind::Function
                | NodeKind::Method
                | NodeKind::SingletonMethod
                | NodeKind::StructMethod
                | NodeKind::Constructor
                | NodeKind::AbstractMethod
                | NodeKind::ArrowFunction
                | NodeKind::Procedure
                | NodeKind::Macro
        ),
        // `annotates` names exactly one relation to every consumer:
        // attachment of an annotation/decorator usage to the item it
        // decorates (`get_annotation_sites`, `get_test_annotated_node_ids`,
        // `get_files_with_test_annotations`,
        // `find_dead_code`). Extractors already
        // emit that edge directly at the usage site — this resolver has no
        // second, distinct relation to express under the same edge kind.
        //
        // `AnnotationUsage` and `Decorator` are both usage-site kinds, not
        // declarations: allowing either as a ref target let a lone-candidate
        // usage resolve to *itself* or to a sibling usage of the same name
        // (96% of `annotates` edges in this repo were this phantom pattern).
        // `Annotation` is a real declaration (Java `@interface`), but no
        // consumer reads a resolver-produced usage → declaration edge as
        // attachment, so binding to it is equally wrong under this kind.
        // A ref that matches nothing simply stays unresolved.
        EdgeKind::Annotates => false,
        // A Rust enum variant is a value and an `impl` block is a scope;
        // neither is a type. `buf: &mut String` names `std::string::String`,
        // not a same-file `ParserNumber::String` or `impl PartialEq for
        // String` (#1109).
        EdgeKind::TypeOf | EdgeKind::Returns if lang_from_path(&uref.file_path) == "rust" => {
            !matches!(target_kind, NodeKind::EnumVariant | NodeKind::Impl)
        }
        // Uses / TypeOf / Returns / Contains / Receives — permissive.
        _ => true,
    }
}

/// How a call reference reaches its target, as far as its text shows.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ReceiverShape {
    /// Not a call, a `::` path call, or a bare call.
    NoReceiver,
    /// A dotted call on the running object (`self.clear()`).
    OwnObject,
    /// A dotted call on any other value (`self.map.clear()`).
    Foreign,
    /// A Rust bare-name call. The extractor emits one beside every dotted
    /// call, so it may stand for a call on another value.
    MaybeForeign,
}

fn receiver_shape(uref: &UnresolvedRef) -> ReceiverShape {
    if uref.reference_kind != EdgeKind::Calls || uref.reference_name.contains("::") {
        return ReceiverShape::NoReceiver;
    }
    if let Some((receiver, _)) = uref.reference_name.rsplit_once('.') {
        return if SELF_RECEIVERS.contains(&receiver) {
            ReceiverShape::OwnObject
        } else {
            ReceiverShape::Foreign
        };
    }
    if lang_from_path(&uref.file_path) == "rust" {
        ReceiverShape::MaybeForeign
    } else {
        ReceiverShape::NoReceiver
    }
}

/// Node kinds that are invoked through a receiver.
fn is_method_kind(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Method
            | NodeKind::StructMethod
            | NodeKind::AbstractMethod
            | NodeKind::SingletonMethod
    )
}

/// Whether two qualified names share their owner: `src/map.rs::Map` for
/// `src/map.rs::Map::clear`. Generic arguments are ignored so that
/// `Map<K, V>` and `Map` agree. Compares without allocating, since it runs for
/// every method candidate of a receiver call.
fn same_owner(a: &str, b: &str) -> bool {
    fn plain(owner: &str) -> impl Iterator<Item = char> + '_ {
        let mut depth = 0_usize;
        owner.chars().filter(move |c| match c {
            '<' => {
                depth += 1;
                false
            }
            '>' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
    }
    match (a.rsplit_once("::"), b.rsplit_once("::")) {
        (Some((owner_a, _)), Some((owner_b, _))) => plain(owner_a).eq(plain(owner_b)),
        _ => false,
    }
}

/// Whether `node` declares a method without being an implementation of it:
/// an abstract method, or a method of a trait or interface.
fn is_declaration(node: &Node, node_by_id: &HashMap<&str, &Node>) -> bool {
    node.kind == NodeKind::AbstractMethod
        || node
            .parent_id
            .as_deref()
            .and_then(|id| node_by_id.get(id))
            .is_some_and(|parent| {
                matches!(
                    parent.kind,
                    NodeKind::Trait | NodeKind::Interface | NodeKind::InterfaceType
                )
            })
}

/// Whether a scored winner is a trait or interface declaration chosen over
/// implementations of the same name.
///
/// Scoring knows nothing about the receiver's type, and the declaration
/// often wins on file or module proximity alone: `a.check()` bound to
/// `Validate::check` rather than to `alpha::Config::check` (#1109). Without
/// evidence for either, the call is left unresolved.
fn is_unsupported_declaration(
    uref: &UnresolvedRef,
    best: &Node,
    candidates: &[&Node],
    node_by_id: &HashMap<&str, &Node>,
) -> bool {
    uref.reference_kind == EdgeKind::Calls
        && is_declaration(best, node_by_id)
        && candidates.iter().any(|c| !is_declaration(c, node_by_id))
}

/// The module a source path or import specifier stands for: its file stem,
/// or its directory for a `mod.rs` / `index.ts` / `__init__.py` file.
fn module_name(path: &str) -> Option<&str> {
    let mut components = path.rsplit('/');
    let file = components.next()?;
    let stem = file.split('.').next().filter(|stem| !stem.is_empty())?;
    if DIRECTORY_MODULE_STEMS.contains(&stem) {
        return components.next().filter(|dir| !dir.is_empty());
    }
    Some(stem)
}

/// The module or type a `::` path qualifier names, for narrowing its tail
/// match. `crate::alpha` names `alpha`; `Self`, `crate`, `super` and generic
/// arguments name no scope.
fn path_scope(qualifier: &str) -> Option<&str> {
    let last = qualifier.rsplit("::").next()?;
    if last.is_empty() || RELATIVE_PATH_SEGMENTS.contains(&last) || last.contains(['<', '>']) {
        return None;
    }
    Some(last)
}

/// Resolution helper used after the kind filter has reduced the
/// candidate list to a strict subset of `name_cache`. Mirrors the
/// single-candidate / multi-candidate branches of
/// `try_exact_name_match` but operates on the borrowed slice.
fn resolve_from_filtered<'a>(
    uref: &UnresolvedRef,
    kind_filtered: &[&Node],
    import_index: &HashMap<String, HashSet<String>>,
    node_by_id: &HashMap<&'a str, &'a Node>,
) -> Option<ResolvedRef> {
    resolve_from_filtered_named(
        uref,
        kind_filtered,
        "exact-match",
        import_index,
        Reachability::Unrestricted,
        node_by_id,
    )
}

/// Whether a lone candidate is plausibly visible from the call site.
///
/// This governs the dotted-receiver fallback only — `recv.method()` in a
/// dynamically typed language, where the receiver's type is not tracked and
/// the resolver has nothing to go on but the method name. Being the only
/// symbol in the project with that name is *not* evidence of a match: nothing
/// checked that the call site can reach it (#503, the #378 defect in Python).
///
/// The failure is quiet and it has a direction. Test doubles are deliberately
/// named after the API they stand in for, so a fake logger defines `info` and
/// a faithful fake of a UI toolkit defines `after`, `delete` and `grid` —
/// exactly the names production code calls on untracked receivers. Production
/// code then binds to the test tree, and every consumer of `calls` inherits
/// it: `circular` reports one strongly-connected component spanning production
/// and tests, `dead_code` sees a phantom caller and calls live code reachable,
/// `impact` and `file_dependents` report modules as depending on test files.
///
/// Evidence means one of: the candidate is in the caller's own file; it sits
/// in the same directory, which is one package in every language this path
/// serves; the caller imports its name; or the caller imports the module it
/// lives in. Anything else declines, and a declined reference is simply
/// unresolved — a missing edge degrades an answer, a fabricated one corrupts
/// it.
/// Languages where a bare name alone is not evidence of a binding.
///
/// The reachability gate was built for the dotted-receiver fallback in
/// dynamically typed languages, and its evidence model — same file, same
/// directory, an imported name, an imported module — describes how those
/// languages are written. A blanket rule is measurably wrong: Rust and Go
/// resolve a bare name through a module system the gate cannot see, so
/// gating them declines calls the code plainly makes — **11.4% of every Rust
/// call edge** on a 1,824-file tree, against no reduction in impossible
/// edges, because Rust never had this problem (#522).
///
/// **Ruby is deliberately absent.** It looks like it belongs, and it does not:
/// it has its own resolution paths here (`try_ruby_receiver_match`, the
/// constant-binding table), and gating its bare names drops a legitimate
/// `Implements` edge for a module included from another file — caught by
/// `test_ruby_incremental_sync_graph_matches_full_reindex`. Anything added to
/// this list needs the same before/after measurement Python got, not an
/// argument from resemblance.
fn bare_name_needs_evidence(lang: &str) -> bool {
    matches!(lang, "python" | "javascript" | "typescript")
}

fn is_plausibly_reachable(
    uref: &UnresolvedRef,
    candidate: &Node,
    import_index: &HashMap<String, HashSet<String>>,
    node_by_id: &HashMap<&str, &Node>,
) -> bool {
    if candidate.file_path == uref.file_path {
        return true;
    }

    // Positive `SwiftPM` evidence only: same target, or an imported module
    // named like the candidate's target. Target visibility itself is enforced
    // by `is_candidate`, which knows the indexed `Package.swift` roots; this
    // free function does not, so it never declines on layout alone.
    if is_swift(&uref.file_path) && is_swift(&candidate.file_path) {
        if let (Some((c_test, caller_t)), Some((t_test, cand_t))) = (
            swift_spm_target_where(&uref.file_path, |_| true),
            swift_spm_target_where(&candidate.file_path, |_| true),
        ) {
            if c_test == t_test && caller_t == cand_t {
                return true;
            }
            if !t_test
                && import_index
                    .get(&uref.file_path)
                    .is_some_and(|imports| imports.contains(cand_t))
            {
                return true;
            }
        }
    }

    let candidate_dir = candidate.file_path.rsplit_once('/').map(|(dir, _)| dir);
    let reference_dir = uref.file_path.rsplit_once('/').map(|(dir, _)| dir);
    if candidate_dir == reference_dir {
        return true;
    }

    let Some(imports) = import_index.get(&uref.file_path) else {
        return false;
    };

    // A relative JS/TS import of the candidate's file, recorded by path when
    // the index was built (#647).
    if imports.contains(&candidate.file_path) {
        return true;
    }

    // The index keys each import on the last `::` segment, which for a Python
    // or JS import is the whole dotted path — `headroom.perf.analyzer` is one
    // key, not three. So an entry matches when it equals the name outright or
    // ends with it as a dotted segment; without the second reading, `import
    // headroom.perf.analyzer` is not recognised as importing `analyzer` and
    // the guard declines calls the file plainly can make.
    let imported = |name: &str| {
        imports
            .iter()
            .any(|entry| entry == name || entry.rsplit('.').next() == Some(name))
    };

    if imported(&candidate.name) {
        return true;
    }

    // The class that owns the method is the evidence a method call actually
    // needs: `from pkg.encoder import Encoder` then `self.enc.encode(x)`
    // imports `Encoder`, never `encode`. Without this the guard would decline
    // most legitimate method calls in the languages it governs — measured at
    // 13% of all call edges on a 992-file Python project, which is far too
    // much recall to trade for the phantoms.
    if let Some(parent) = candidate
        .parent_id
        .as_deref()
        .and_then(|id| node_by_id.get(id))
    {
        if imported(&parent.name) {
            return true;
        }
    }

    // The module the candidate lives in: `pkg/logging.py` is imported as
    // `logging`, and the import index keys on that last segment.
    let module = candidate
        .file_path
        .rsplit('/')
        .next()
        .and_then(|file| file.split('.').next());
    module.is_some_and(imported)
}

fn resolve_from_filtered_named(
    uref: &UnresolvedRef,
    kind_filtered: &[&Node],
    resolved_by: &str,
    import_index: &HashMap<String, HashSet<String>>,
    reachability: Reachability,
    node_by_id: &HashMap<&str, &Node>,
) -> Option<ResolvedRef> {
    if kind_filtered.len() == 1 {
        if reachability == Reachability::Required
            && !is_plausibly_reachable(uref, kind_filtered[0], import_index, node_by_id)
        {
            return None;
        }
        return Some(ResolvedRef {
            original: uref.clone(),
            target_node_id: kind_filtered[0].id.clone(),
            confidence: 0.85,
            resolved_by: resolved_by.to_string(),
        });
    }
    // Multiple kind-compatible candidates: score them like every other
    // multi-candidate path. This used to pick the first candidate in the
    // reference's own file, else the first overall — and "first" is file
    // enumeration order, the last place in the resolver where the graph
    // was a function of the filesystem rather than of the source (#412).
    // A lone winner resolves; a tie resolves to nothing and is reported
    // by `explain_ambiguity` with its candidates.
    let winners = ReferenceResolver::find_best_matches(uref, kind_filtered, import_index);
    let [best] = winners.as_slice() else {
        return None;
    };
    if is_unsupported_declaration(uref, best, kind_filtered, node_by_id) {
        return None;
    }
    Some(ResolvedRef {
        original: uref.clone(),
        target_node_id: best.id.clone(),
        confidence: SCORED_MATCH_CONFIDENCE,
        resolved_by: format!("{resolved_by}-scored"),
    })
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod swift_resolver_unit_tests {
    use super::*;
    use crate::types::{Node, Visibility};

    fn swift_node(
        id: &str,
        kind: NodeKind,
        name: &str,
        qn: &str,
        file: &str,
        sig: Option<&str>,
    ) -> Node {
        Node {
            id: id.to_string(),
            kind,
            name: name.to_string(),
            qualified_name: qn.to_string(),
            file_path: file.to_string(),
            start_line: 1,
            attrs_start_line: 1,
            end_line: 5,
            start_column: 0,
            end_column: 1,
            signature: sig.map(str::to_string),
            docstring: None,
            visibility: Visibility::Pub,
            is_async: false,
            branches: 0,
            loops: 0,
            returns: 0,
            max_nesting: 0,
            unsafe_blocks: 0,
            unchecked_calls: 0,
            assertions: 0,
            cognitive_complexity: 0,
            distinct_operators: 0,
            distinct_operands: 0,
            total_operators: 0,
            total_operands: 0,
            updated_at: 0,
            parent_id: None,
        }
    }

    #[test]
    fn split_selector_handles_edge_cases() {
        assert_eq!(split_swift_call_selector("foo)"), ("foo)", None));
        assert_eq!(split_swift_call_selector("foo()"), ("foo()", None));
        assert_eq!(split_swift_call_selector("(a:)"), ("(a:)", None));
        assert_eq!(split_swift_call_selector("foo(a)"), ("foo(a)", None));
        assert_eq!(split_swift_call_selector("foo(a-b:)"), ("foo(a-b:)", None));
        assert_eq!(
            split_swift_call_selector("bind(_:value:)"),
            ("bind", Some(vec!["_", "value"]))
        );
    }

    #[test]
    fn swift_spm_targets_need_a_manifest_and_a_target_directory() {
        let roots: HashSet<&str> = ["", "Packages/Core/"].into_iter().collect();
        assert_eq!(
            swift_spm_target("Sources/App/A.swift", &roots),
            Some((false, "App"))
        );
        assert_eq!(
            swift_spm_target("Packages/Core/Tests/CoreTests/T.swift", &roots),
            Some((true, "CoreTests"))
        );
        assert_eq!(swift_spm_target("Sources/A.swift", &roots), None);
        assert_eq!(swift_spm_target("App/Sources/Views/A.swift", &roots), None);
        assert_eq!(
            swift_spm_target_where("App/Sources/Views/A.swift", |_| true),
            Some((false, "Views"))
        );
    }

    #[test]
    fn signature_params_skip_arrows_attributes_and_param_attributes() {
        assert_eq!(
            parse_swift_signature_params(
                "func request(_ handler: @escaping (Int) -> Void, queue: Int)"
            ),
            Some(vec![
                ("_".to_string(), false, false),
                ("queue".to_string(), false, false),
            ])
        );
        assert_eq!(
            parse_swift_signature_params("@available(macOS 10.15, *) func paint(color: Int)"),
            Some(vec![("color".to_string(), false, false)])
        );
        assert_eq!(
            parse_swift_signature_params("init(@ViewBuilder content: () -> Content)"),
            Some(vec![("content".to_string(), false, false)])
        );
        assert_eq!(
            parse_swift_signature_params("func make<T: Equatable>(item: T) -> [T]"),
            Some(vec![("item".to_string(), false, false)])
        );
        assert!(swift_sig_matches_labels(
            Some("func load(id: Int, completion: (Int) -> Void)"),
            &["id", SWIFT_TRAILING_CLOSURE_LABEL]
        ));
        assert!(!swift_sig_matches_labels(
            Some("func load(id: Int)"),
            &["id", SWIFT_TRAILING_CLOSURE_LABEL]
        ));
    }

    #[test]
    fn swift_base_types_parses_inheritance_clauses() {
        assert_eq!(swift_base_types("struct Plain"), Vec::<&str>::new());
        assert_eq!(
            swift_base_types("final class Child: Mod.Base<Int>, Proto where T: Eq {"),
            vec!["Base", "Proto"]
        );
        assert_eq!(swift_base_types("class Bad: !@# {}"), Vec::<&str>::new());
    }

    #[test]
    fn signature_param_parsing_and_overload_matching() {
        assert_eq!(parse_swift_signature_params("func empty()"), Some(vec![]));
        assert_eq!(parse_swift_signature_params("func unclosed(a: Int"), None);
        assert_eq!(parse_swift_single_param("   "), None);
        assert_eq!(
            parse_swift_signature_params(
                "func run(pair: (Int, String), map: Dictionary<String, [Int]>, flag: Bool = false)"
            ),
            Some(vec![
                ("pair".to_string(), false, false),
                ("map".to_string(), false, false),
                ("flag".to_string(), true, false),
            ])
        );
        assert_eq!(
            parse_swift_signature_params("func log(_ items: String..., level: Int = 0)"),
            Some(vec![
                ("_".to_string(), false, true),
                ("level".to_string(), true, false),
            ])
        );
        assert!(swift_sig_matches_labels(
            Some("func log(_ items: String..., level: Int = 0)"),
            &["_", "_", "level"]
        ));
        assert!(swift_sig_matches_labels(
            Some("func log(_ items: String...)"),
            &["_", "_", "_"]
        ));
        assert!(swift_sig_accepts_short_unlabeled(Some(
            "func log(_ items: String...)"
        )));
        assert!(swift_sig_matches_labels(None, &["x"]));
        assert!(swift_sig_matches_labels(
            Some("func run(a: Int, b: Int = 1)"),
            &["a"]
        ));
        assert!(!swift_sig_matches_labels(
            Some("func run(a: Int, b: Int)"),
            &["a"]
        ));
        assert!(swift_sig_accepts_short_unlabeled(None));
        assert!(swift_sig_accepts_short_unlabeled(Some(
            "func run(_ x: Int, flag: Bool = true)"
        )));
    }

    #[test]
    fn qualified_match_and_typed_match_cover_selector_tie_and_inheritance() {
        let nodes = vec![
            swift_node(
                "cls-a",
                NodeKind::Class,
                "Child",
                "Child",
                "Sources/Core/A.swift",
                Some("class Child: Base, MissingBase"),
            ),
            swift_node(
                "cls-b",
                NodeKind::Class,
                "Base",
                "Base",
                "Sources/Core/B.swift",
                Some("class Base"),
            ),
            swift_node(
                "m-base",
                NodeKind::Method,
                "ping",
                "Base::ping",
                "Sources/Core/B.swift",
                Some("func ping(x: Int)"),
            ),
            swift_node(
                "caller",
                NodeKind::Function,
                "entry",
                "entry",
                "Sources/Core/C.swift",
                Some("func entry()"),
            ),
            swift_node(
                "dup-1",
                NodeKind::Method,
                "dup",
                "Dup::dup",
                "Sources/Other/D1.swift",
                Some("func dup()"),
            ),
            swift_node(
                "dup-2",
                NodeKind::Method,
                "dup",
                "Dup::dup",
                "Sources/Other/D2.swift",
                Some("func dup()"),
            ),
            swift_node(
                "dup-t1",
                NodeKind::Class,
                "Dup",
                "Dup",
                "Sources/Other/D1.swift",
                Some("class Dup"),
            ),
            swift_node(
                "dup-t2",
                NodeKind::Class,
                "Dup",
                "Dup",
                "Sources/Other/D2.swift",
                Some("class Dup"),
            ),
        ];
        let resolver = ReferenceResolver::from_nodes(&nodes);

        // `try_qualified_match` with selector.
        let qref = UnresolvedRef {
            from_node_id: "caller".to_string(),
            reference_name: "Base::ping(x:)".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 2,
            column: 4,
            file_path: "Sources/Core/C.swift".to_string(),
        };
        let qres = resolver
            .try_qualified_match(&qref)
            .expect("qualified match strips selector");
        assert_eq!(qres.target_node_id, "m-base");

        // Symmetric cross-file tie on `Dup::dup` returns None.
        let tie_ref = UnresolvedRef {
            from_node_id: "caller".to_string(),
            reference_name: "Dup::dup".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 3,
            column: 4,
            file_path: "Sources/Core/C.swift".to_string(),
        };
        assert!(resolver.try_swift_typed_match(&tie_ref).is_none());

        // `try_swift_typed_match` walks Base -> unresolved method returns None cleanly.
        let miss_ref = UnresolvedRef {
            from_node_id: "caller".to_string(),
            reference_name: "Child::notFound".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 4,
            column: 4,
            file_path: "Sources/Core/C.swift".to_string(),
        };
        assert!(resolver.try_swift_typed_match(&miss_ref).is_none());

        // Unimported cross-target bare call in Swift stays blocked by `is_plausibly_reachable`.
        let hidden_ref = UnresolvedRef {
            from_node_id: "caller".to_string(),
            reference_name: "missingTargetFn".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 5,
            column: 4,
            file_path: "Sources/Core/C.swift".to_string(),
        };
        let target_other = swift_node(
            "oth",
            NodeKind::Function,
            "missingTargetFn",
            "missingTargetFn",
            "Sources/Hidden/H.swift",
            None,
        );
        assert!(!is_plausibly_reachable(
            &hidden_ref,
            &target_other,
            &HashMap::new(),
            &HashMap::new()
        ));
    }

    #[test]
    fn swift_resolver_typed_dotted_and_overload_branches() {
        // 1 & 2: `try_swift_typed_match` with `matched.len() > 1` -> unique best winner & tie returning None.
        let mut nodes = vec![
            swift_node(
                "caller-fn",
                NodeKind::Method,
                "caller",
                "Alpha::caller",
                "Sources/App/Caller.swift",
                Some("func caller()"),
            ),
            swift_node(
                "svc-1",
                NodeKind::Class,
                "Svc",
                "Svc",
                "Sources/App/Caller.swift",
                Some("class Svc"),
            ),
            swift_node(
                "ping-local",
                NodeKind::Method,
                "ping",
                "Svc::ping",
                "Sources/App/Caller.swift",
                Some("func ping()"),
            ),
            swift_node(
                "ping-other",
                NodeKind::Method,
                "ping",
                "Svc::ping",
                "Sources/App/Other.swift",
                Some("func ping()"),
            ),
            // 3: Interface/Class declaration conflict (`is_unsupported_declaration`) -> None.
            swift_node(
                "proto-node",
                NodeKind::Interface,
                "Proto",
                "Proto",
                "Sources/App/Caller.swift",
                Some("protocol Proto"),
            ),
            swift_node(
                "proto-req",
                NodeKind::AbstractMethod,
                "req",
                "Proto::req",
                "Sources/App/Caller.swift",
                Some("func req()"),
            ),
            swift_node(
                "proto-impl",
                NodeKind::Method,
                "req",
                "Proto::req",
                "Sources/App/Impl.swift",
                Some("func req()"),
            ),
            // 4: Diamond inheritance visited dedup (`Child: Left, Right`, both `: Root`).
            swift_node(
                "d-child",
                NodeKind::Class,
                "Diamond",
                "Diamond",
                "Sources/App/Diamond.swift",
                Some("class Diamond: Left, Right"),
            ),
            swift_node(
                "d-left",
                NodeKind::Class,
                "Left",
                "Left",
                "Sources/App/Diamond.swift",
                Some("class Left: Root"),
            ),
            swift_node(
                "d-right",
                NodeKind::Class,
                "Right",
                "Right",
                "Sources/App/Diamond.swift",
                Some("class Right: Root"),
            ),
            swift_node(
                "d-root",
                NodeKind::Class,
                "Root",
                "Root",
                "Sources/App/Diamond.swift",
                Some("class Root"),
            ),
            // 5: `try_swift_dotted_match` with `self.onlyOnBeta` -> `own_candidates.is_empty()` -> None.
            swift_node(
                "beta-only",
                NodeKind::Method,
                "onlyOnBeta",
                "Beta::onlyOnBeta",
                "Sources/App/Beta.swift",
                Some("func onlyOnBeta()"),
            ),
            // 6: `filter_swift_overloads` with `filtered.is_empty()` fallback.
            swift_node(
                "draw-xy",
                NodeKind::Method,
                "draw",
                "Canvas::draw",
                "Sources/App/Canvas.swift",
                Some("func draw(x: Int, y: Int)"),
            ),
            swift_node(
                "draw-wh",
                NodeKind::Method,
                "draw",
                "Canvas::draw",
                "Sources/App/Canvas.swift",
                Some("func draw(w: Int, h: Int)"),
            ),
        ];
        if let Some(n) = nodes.iter_mut().find(|n| n.id == "proto-req") {
            n.parent_id = Some("proto-node".to_string());
        }

        let resolver = ReferenceResolver::from_nodes(&nodes);

        // Unique best winner when `matched.len() > 1`.
        let svc_win = UnresolvedRef {
            from_node_id: "caller-fn".to_string(),
            reference_name: "Svc::ping".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 10,
            column: 4,
            file_path: "Sources/App/Caller.swift".to_string(),
        };
        let win_res = resolver
            .try_swift_typed_match(&svc_win)
            .expect("same-file winner among Svc.ping overloads");
        assert_eq!(win_res.target_node_id, "ping-local");
        assert_eq!(win_res.resolved_by, SWIFT_TYPED);

        // Unqualified tie across two files returns None.
        let svc_tie = UnresolvedRef {
            from_node_id: "beta-only".to_string(),
            reference_name: "Svc::ping".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 11,
            column: 4,
            file_path: "Sources/App/Unrelated.swift".to_string(),
        };
        assert!(resolver.try_swift_typed_match(&svc_tie).is_none());

        // Unsupported declaration winner (AbstractMethod over Method) returns None.
        let decl_ref = UnresolvedRef {
            from_node_id: "caller-fn".to_string(),
            reference_name: "Proto::req".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 12,
            column: 4,
            file_path: "Sources/App/Caller.swift".to_string(),
        };
        assert!(resolver.try_swift_typed_match(&decl_ref).is_none());

        // Diamond inheritance walk visits `Root` once and terminates cleanly with None.
        let diamond_ref = UnresolvedRef {
            from_node_id: "caller-fn".to_string(),
            reference_name: "Diamond::noSuchMethod".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 13,
            column: 4,
            file_path: "Sources/App/Diamond.swift".to_string(),
        };
        assert!(resolver.try_swift_typed_match(&diamond_ref).is_none());

        // `self.onlyOnBeta` declines foreign owner method (`own_candidates.is_empty()`).
        let self_foreign = UnresolvedRef {
            from_node_id: "caller-fn".to_string(),
            reference_name: "self.onlyOnBeta".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 14,
            column: 4,
            file_path: "Sources/App/Caller.swift".to_string(),
        };
        assert!(resolver
            .try_swift_dotted_match(&self_foreign, "onlyOnBeta")
            .is_none());

        // `filter_swift_overloads` returns original candidates when unlabeled filter empties list.
        let draw_ref = UnresolvedRef {
            from_node_id: "caller-fn".to_string(),
            reference_name: "draw".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 15,
            column: 4,
            file_path: "Sources/App/Canvas.swift".to_string(),
        };
        let draw_candidates = resolver.name_cache.get("draw").expect("draw candidates");
        let kept = filter_swift_overloads(&draw_ref, draw_candidates.clone());
        assert_eq!(kept.len(), 2);

        // `parse_swift_signature_params` empty comma segments (`seg_start..i` and trailing `seg_start..`).
        assert_eq!(
            parse_swift_signature_params("func f(, a: Int, )"),
            Some(vec![("a".to_string(), false, false)])
        );

        // Single-candidate explicit selector rejection prevents `self.init(...0:)` self-recursion.
        let single_init = swift_node(
            "tile-init",
            NodeKind::Constructor,
            "init",
            "Tile::init",
            "Sources/App/Tile.swift",
            Some("init(route: Int)"),
        );
        let single_init_ref = UnresolvedRef {
            from_node_id: "tile-init".to_string(),
            reference_name: "self.init(route:0:)".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 20,
            column: 8,
            file_path: "Sources/App/Tile.swift".to_string(),
        };
        assert_eq!(
            filter_swift_overloads(&single_init_ref, vec![&single_init]),
            Vec::<&Node>::new()
        );

        // Non-callable property target is never rejected by `swift_sig_matches_node`.
        let closure_prop = swift_node(
            "cb-prop",
            NodeKind::Property,
            "cb",
            "Tile::cb",
            "Sources/App/Tile.swift",
            Some("var cb: (Int) -> Void"),
        );
        assert_eq!(
            filter_swift_overloads(&single_init_ref, vec![&closure_prop]).len(),
            1
        );

        // Cross-file `Visibility::Private` Swift node is rejected by `is_candidate`.
        let mut priv_method = swift_node(
            "priv-ext-append",
            NodeKind::Method,
            "append",
            "Array::append",
            "Sources/App/PrivateExt.swift",
            Some("mutating func append(optional: String?, key: String)"),
        );
        priv_method.visibility = Visibility::Private;
        let cross_file_ref = UnresolvedRef {
            from_node_id: "caller-fn".to_string(),
            reference_name: "Array::append".to_string(),
            reference_kind: EdgeKind::Calls,
            line: 21,
            column: 4,
            file_path: "Sources/App/Caller.swift".to_string(),
        };
        assert!(!resolver.is_candidate(&cross_file_ref, &priv_method));
        let same_file_ref = UnresolvedRef {
            file_path: "Sources/App/PrivateExt.swift".to_string(),
            ..cross_file_ref
        };
        assert!(resolver.is_candidate(&same_file_ref, &priv_method));
    }
}
