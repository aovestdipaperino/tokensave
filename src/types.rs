use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::str::FromStr;

/// Error returned when a string names no [`NodeKind`], [`EdgeKind`] or
/// [`Visibility`] variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseEnumError {
    type_name: &'static str,
    value: String,
}

impl ParseEnumError {
    fn new(type_name: &'static str, value: &str) -> Self {
        Self {
            type_name,
            value: value.to_string(),
        }
    }
}

impl fmt::Display for ParseEnumError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown {}: {:?}", self.type_name, self.value)
    }
}

impl std::error::Error for ParseEnumError {}

/// Kinds of nodes in the code graph.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NodeKind {
    File,
    /// A companion Markdown document describing one or more source files (#154).
    Doc,
    Module,
    Struct,
    Enum,
    EnumVariant,
    Trait,
    Function,
    Method,
    /// A Ruby method defined on the enclosing class/module singleton.
    SingletonMethod,
    /// A statically declared Rails HTTP route.
    Route,
    Impl,
    Const,
    Static,
    TypeAlias,
    Field,
    Macro,
    Use,
    // Java-specific
    Class,
    Interface,
    Constructor,
    Annotation,
    AnnotationUsage,
    Package,
    InnerClass,
    InitBlock,
    AbstractMethod,
    // Go-specific
    InterfaceType,
    StructMethod,
    GoPackage,
    StructTag,
    // Scala-specific
    ScalaObject,
    CaseClass,
    ScalaPackage,
    ValField,
    VarField,
    // Shared
    GenericParam,
    // TypeScript/JavaScript-specific
    ArrowFunction,
    Decorator,
    Export,
    Namespace,
    // C/C++-specific
    Union,
    Typedef,
    Include,
    PreprocessorDef,
    Template,
    // Kotlin-specific
    DataClass,
    SealedClass,
    CompanionObject,
    KotlinObject,
    KotlinPackage,
    Property,
    // Dart-specific
    Mixin,
    Extension,
    Library,
    // C#-specific
    Delegate,
    Event,
    Record,
    CSharpProperty,
    // Pascal-specific
    Procedure,
    PascalUnit,
    PascalProgram,
    PascalRecord,
    // Protobuf-specific
    #[cfg(feature = "lang-protobuf")]
    ProtoMessage,
    #[cfg(feature = "lang-protobuf")]
    ProtoService,
    #[cfg(feature = "lang-protobuf")]
    ProtoRpc,
    // GDScript-specific
    #[cfg(feature = "lang-gdscript")]
    Signal,
}

impl NodeKind {
    /// Returns the string representation of this node kind.
    pub fn as_str(&self) -> &'static str {
        match self {
            NodeKind::File => "file",
            NodeKind::Doc => "doc",
            NodeKind::Module => "module",
            NodeKind::Struct => "struct",
            NodeKind::Enum => "enum",
            NodeKind::EnumVariant => "enum_variant",
            NodeKind::Trait => "trait",
            NodeKind::Function => "function",
            NodeKind::Method => "method",
            NodeKind::SingletonMethod => "singleton_method",
            NodeKind::Route => "route",
            NodeKind::Impl => "impl",
            NodeKind::Const => "const",
            NodeKind::Static => "static",
            NodeKind::TypeAlias => "type_alias",
            NodeKind::Field => "field",
            NodeKind::Macro => "macro",
            NodeKind::Use => "use",
            NodeKind::Class => "class",
            NodeKind::Interface => "interface",
            NodeKind::Constructor => "constructor",
            NodeKind::Annotation => "annotation",
            NodeKind::AnnotationUsage => "annotation_usage",
            NodeKind::Package => "package",
            NodeKind::InnerClass => "inner_class",
            NodeKind::InitBlock => "init_block",
            NodeKind::AbstractMethod => "abstract_method",
            NodeKind::InterfaceType => "interface_type",
            NodeKind::StructMethod => "struct_method",
            NodeKind::GoPackage => "go_package",
            NodeKind::StructTag => "struct_tag",
            NodeKind::ScalaObject => "object",
            NodeKind::CaseClass => "case_class",
            NodeKind::ScalaPackage => "scala_package",
            NodeKind::ValField => "val",
            NodeKind::VarField => "var",
            NodeKind::GenericParam => "generic_param",
            NodeKind::ArrowFunction => "arrow_function",
            NodeKind::Decorator => "decorator",
            NodeKind::Export => "export",
            NodeKind::Namespace => "namespace",
            NodeKind::Union => "union",
            NodeKind::Typedef => "typedef",
            NodeKind::Include => "include",
            NodeKind::PreprocessorDef => "preprocessor_def",
            NodeKind::Template => "template",
            NodeKind::DataClass => "data_class",
            NodeKind::SealedClass => "sealed_class",
            NodeKind::CompanionObject => "companion_object",
            NodeKind::KotlinObject => "kotlin_object",
            NodeKind::KotlinPackage => "kotlin_package",
            NodeKind::Property => "property",
            NodeKind::Mixin => "mixin",
            NodeKind::Extension => "extension",
            NodeKind::Library => "library",
            NodeKind::Delegate => "delegate",
            NodeKind::Event => "event",
            NodeKind::Record => "record",
            NodeKind::CSharpProperty => "csharp_property",
            NodeKind::Procedure => "procedure",
            NodeKind::PascalUnit => "pascal_unit",
            NodeKind::PascalProgram => "pascal_program",
            NodeKind::PascalRecord => "pascal_record",
            #[cfg(feature = "lang-protobuf")]
            NodeKind::ProtoMessage => "proto_message",
            #[cfg(feature = "lang-protobuf")]
            NodeKind::ProtoService => "proto_service",
            #[cfg(feature = "lang-protobuf")]
            NodeKind::ProtoRpc => "proto_rpc",
            #[cfg(feature = "lang-gdscript")]
            NodeKind::Signal => "signal",
        }
    }
}

impl FromStr for NodeKind {
    type Err = ParseEnumError;

    /// Parses the string written by [`NodeKind::as_str`].
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "file" => Ok(NodeKind::File),
            "doc" => Ok(NodeKind::Doc),
            "module" => Ok(NodeKind::Module),
            "struct" => Ok(NodeKind::Struct),
            "enum" => Ok(NodeKind::Enum),
            "enum_variant" => Ok(NodeKind::EnumVariant),
            "trait" => Ok(NodeKind::Trait),
            "function" => Ok(NodeKind::Function),
            "method" => Ok(NodeKind::Method),
            "singleton_method" => Ok(NodeKind::SingletonMethod),
            "route" => Ok(NodeKind::Route),
            "impl" => Ok(NodeKind::Impl),
            "const" => Ok(NodeKind::Const),
            "static" => Ok(NodeKind::Static),
            "type_alias" => Ok(NodeKind::TypeAlias),
            "field" => Ok(NodeKind::Field),
            "macro" => Ok(NodeKind::Macro),
            "use" => Ok(NodeKind::Use),
            "class" => Ok(NodeKind::Class),
            "interface" => Ok(NodeKind::Interface),
            "constructor" => Ok(NodeKind::Constructor),
            "annotation" => Ok(NodeKind::Annotation),
            "annotation_usage" => Ok(NodeKind::AnnotationUsage),
            "package" => Ok(NodeKind::Package),
            "inner_class" => Ok(NodeKind::InnerClass),
            "init_block" => Ok(NodeKind::InitBlock),
            "abstract_method" => Ok(NodeKind::AbstractMethod),
            "interface_type" => Ok(NodeKind::InterfaceType),
            "struct_method" => Ok(NodeKind::StructMethod),
            "go_package" => Ok(NodeKind::GoPackage),
            "struct_tag" => Ok(NodeKind::StructTag),
            "object" => Ok(NodeKind::ScalaObject),
            "case_class" => Ok(NodeKind::CaseClass),
            "scala_package" => Ok(NodeKind::ScalaPackage),
            "val" => Ok(NodeKind::ValField),
            "var" => Ok(NodeKind::VarField),
            "generic_param" => Ok(NodeKind::GenericParam),
            "arrow_function" => Ok(NodeKind::ArrowFunction),
            "decorator" => Ok(NodeKind::Decorator),
            "export" => Ok(NodeKind::Export),
            "namespace" => Ok(NodeKind::Namespace),
            "union" => Ok(NodeKind::Union),
            "typedef" => Ok(NodeKind::Typedef),
            "include" => Ok(NodeKind::Include),
            "preprocessor_def" => Ok(NodeKind::PreprocessorDef),
            "template" => Ok(NodeKind::Template),
            "data_class" => Ok(NodeKind::DataClass),
            "sealed_class" => Ok(NodeKind::SealedClass),
            "companion_object" => Ok(NodeKind::CompanionObject),
            "kotlin_object" => Ok(NodeKind::KotlinObject),
            "kotlin_package" => Ok(NodeKind::KotlinPackage),
            "property" => Ok(NodeKind::Property),
            "mixin" => Ok(NodeKind::Mixin),
            "extension" => Ok(NodeKind::Extension),
            "library" => Ok(NodeKind::Library),
            "delegate" => Ok(NodeKind::Delegate),
            "event" => Ok(NodeKind::Event),
            "record" => Ok(NodeKind::Record),
            "csharp_property" => Ok(NodeKind::CSharpProperty),
            "procedure" => Ok(NodeKind::Procedure),
            "pascal_unit" => Ok(NodeKind::PascalUnit),
            "pascal_program" => Ok(NodeKind::PascalProgram),
            "pascal_record" => Ok(NodeKind::PascalRecord),
            #[cfg(feature = "lang-protobuf")]
            "proto_message" => Ok(NodeKind::ProtoMessage),
            #[cfg(feature = "lang-protobuf")]
            "proto_service" => Ok(NodeKind::ProtoService),
            #[cfg(feature = "lang-protobuf")]
            "proto_rpc" => Ok(NodeKind::ProtoRpc),
            #[cfg(feature = "lang-gdscript")]
            "signal" => Ok(NodeKind::Signal),
            _ => Err(ParseEnumError::new("node kind", s)),
        }
    }
}

/// Kinds of edges in the code graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EdgeKind {
    Contains,
    Calls,
    Uses,
    Implements,
    TypeOf,
    Returns,
    DerivesMacro,
    Extends,
    Annotates,
    Receives,
    /// A documentation file describes a source file (#154).
    Documents,
    /// An HDL module or interface instantiates another (#344).
    ///
    /// Kept distinct from `Calls`: a module instantiation is structural
    /// hierarchy, not invocation, and folding it into `Calls` would pollute
    /// callers/callees, impact, and dead-code for every other language.
    Instantiates,
    /// Another declaration of the same Ruby class or module.
    Reopens,
}

impl EdgeKind {
    /// Returns the string representation of this edge kind.
    pub fn as_str(&self) -> &'static str {
        match self {
            EdgeKind::Contains => "contains",
            EdgeKind::Calls => "calls",
            EdgeKind::Uses => "uses",
            EdgeKind::Implements => "implements",
            EdgeKind::TypeOf => "type_of",
            EdgeKind::Returns => "returns",
            EdgeKind::DerivesMacro => "derives_macro",
            EdgeKind::Extends => "extends",
            EdgeKind::Annotates => "annotates",
            EdgeKind::Receives => "receives",
            EdgeKind::Documents => "documents",
            EdgeKind::Instantiates => "instantiates",
            EdgeKind::Reopens => "reopens",
        }
    }
}

impl FromStr for EdgeKind {
    type Err = ParseEnumError;

    /// Parses the string written by [`EdgeKind::as_str`].
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "contains" => Ok(EdgeKind::Contains),
            "calls" => Ok(EdgeKind::Calls),
            "uses" => Ok(EdgeKind::Uses),
            "implements" => Ok(EdgeKind::Implements),
            "type_of" => Ok(EdgeKind::TypeOf),
            "returns" => Ok(EdgeKind::Returns),
            "derives_macro" => Ok(EdgeKind::DerivesMacro),
            "extends" => Ok(EdgeKind::Extends),
            "annotates" => Ok(EdgeKind::Annotates),
            "receives" => Ok(EdgeKind::Receives),
            "documents" => Ok(EdgeKind::Documents),
            "instantiates" => Ok(EdgeKind::Instantiates),
            "reopens" => Ok(EdgeKind::Reopens),
            _ => Err(ParseEnumError::new("edge kind", s)),
        }
    }
}

/// Visibility of a code item.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Visibility {
    Pub,
    PubCrate,
    PubSuper,
    #[default]
    Private,
}

impl Visibility {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pub => "public",
            Self::PubCrate => "pub_crate",
            Self::PubSuper => "pub_super",
            Self::Private => "private",
        }
    }
}

impl FromStr for Visibility {
    type Err = ParseEnumError;

    /// Parses the string written by [`Visibility::as_str`]; `pub` is accepted
    /// as an alias for `public`.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "public" | "pub" => Ok(Self::Pub),
            "pub_crate" => Ok(Self::PubCrate),
            "pub_super" => Ok(Self::PubSuper),
            "private" => Ok(Self::Private),
            _ => Err(ParseEnumError::new("visibility", s)),
        }
    }
}

/// A node in the code graph representing a code entity.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub kind: NodeKind,
    pub name: String,
    pub qualified_name: String,
    pub file_path: String,
    pub start_line: u32,
    /// First line of the leading doc-comment / attribute block, or `start_line`
    /// when no such block exists. Lets refactoring tools select the full span
    /// of an item (delete, move, rewrite) without losing its documentation.
    pub attrs_start_line: u32,
    pub end_line: u32,
    pub start_column: u32,
    pub end_column: u32,
    pub signature: Option<String>,
    pub docstring: Option<String>,
    pub visibility: Visibility,
    pub is_async: bool,
    /// Number of branching statements (if, match/switch arms, ternary).
    /// 0 for non-function nodes. Cyclomatic complexity = branches + 1.
    pub branches: u32,
    /// Number of loop constructs (for, while, loop).
    pub loops: u32,
    /// Number of early-exit statements (return, break, continue, throw).
    pub returns: u32,
    /// Maximum brace nesting depth within the function body.
    pub max_nesting: u32,
    /// Number of unsafe blocks/statements within the function body.
    pub unsafe_blocks: u32,
    /// Number of unchecked/force-unwrap calls (e.g. `.unwrap()`, `!!`, `.get()` on Optional).
    pub unchecked_calls: u32,
    /// Number of assertion calls (e.g. `assert!`, `assertEquals`, `expect`).
    pub assertions: u32,
    /// `SonarSource`-style cognitive complexity (nesting-weighted). 0 for
    /// non-function nodes. See `extraction::complexity` for the algorithm.
    pub cognitive_complexity: u32,
    /// Distinct Halstead operators (n1) within the function body.
    pub distinct_operators: u32,
    /// Distinct Halstead operands (n2) within the function body.
    pub distinct_operands: u32,
    /// Total Halstead operator occurrences (N1) within the function body.
    pub total_operators: u32,
    /// Total Halstead operand occurrences (N2) within the function body.
    pub total_operands: u32,
    pub updated_at: u64,
    /// `id` of the enclosing scope (module, impl, class, …). `None` for
    /// top-level nodes whose parent is the file itself. Populated from
    /// `Contains` edges at insert time; once written, callers should prefer
    /// `parent_id` over walking edges.
    pub parent_id: Option<String>,
}

/// An edge in the code graph representing a relationship between nodes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub source: String,
    pub target: String,
    pub kind: EdgeKind,
    pub line: Option<u32>,
    /// Which resolver path produced this edge (#544). `None` for an edge an
    /// extractor emitted directly from the syntax tree, and for rows written
    /// before the column existed.
    #[serde(default)]
    pub resolved_by: Option<ResolvedBy>,
}

impl Edge {
    /// Orders duplicate edges by how well their provenance is established:
    /// 0 for an exact resolution, 1 for a heuristic one, 2 for none recorded.
    ///
    /// Several references on one line can resolve to the same target by
    /// different paths (`c.bump()` and `Counter::bump` from one call), and
    /// the unique edge index keeps only one row. Sorting by this rank before
    /// deduplicating keeps the strongest provenance instead of an arbitrary
    /// one (#544).
    #[must_use]
    pub fn provenance_rank(&self) -> u8 {
        match self.resolved_by {
            Some(r) if r.is_exact() => 0,
            Some(_) => 1,
            None => 2,
        }
    }

    /// [`Self::provenance_rank`], then the code itself, so that two
    /// duplicates of the same rank always collapse to the same label rather
    /// than to whichever an unstable sort left first.
    #[must_use]
    pub fn provenance_key(&self) -> (u8, u8) {
        (
            self.provenance_rank(),
            self.resolved_by.map_or(u8::MAX, |r| r as u8),
        )
    }
}

/// Appended to every edge `INSERT`: a duplicate of an existing edge is still
/// skipped, but one carrying a provenance fills in a row that has none.
///
/// The extractor's own copy of an edge (no provenance) can reach the table
/// before the resolver's in an incremental sync; without this the first row
/// won and a sync labelled the edge differently from a full index (#544).
pub const EDGE_UPSERT_CLAUSE: &str = " ON CONFLICT DO UPDATE SET resolved_by = \
     excluded.resolved_by WHERE edges.resolved_by IS NULL AND excluded.resolved_by IS NOT NULL";

/// How the resolver bound a reference to its target (#544).
///
/// Persisted as a small integer in `edges.resolved_by` rather than as the
/// string the resolver reports, because the edges table is the largest in
/// the database: an integer of 1–127 costs one byte per row. The codes are a
/// storage format. Never renumber one; add new variants at the end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
#[repr(u8)]
pub enum ResolvedBy {
    /// The only node in the project with the referenced name.
    ExactMatch = 1,
    /// The best of several same-named candidates, picked by scoring.
    ExactMatchScored = 2,
    /// A `::`-qualified path matched a qualified name.
    QualifiedMatch = 3,
    /// The trailing segment of `recv.method` or `Type::method`, as the only
    /// candidate with that name.
    SimpleNameMatch = 4,
    /// The trailing segment, best of several candidates by scoring.
    SimpleNameMatchScored = 5,
    /// A Go `pkg.Name` selector, through the file's imports.
    GoSelectorImport = 6,
    /// A blocklisted common name, bound to the one same-file candidate.
    SameFileBlocklist = 7,
    /// A Ruby `self.method` call on the enclosing class or module.
    RubySelfReceiver = 8,
    /// A Ruby `Constant.method` call on that constant's singleton method.
    RubyConstantReceiver = 9,
    /// A `GDScript` call through a statically typed receiver.
    GdscriptTypedReceiver = 10,
    /// Copied from a call to a build-variant twin (`#[cfg]` sibling).
    BuildVariant = 11,
    /// The trailing segment of a `::` path that matched no qualified name,
    /// as the only candidate with that name.
    PathTailMatch = 12,
    /// The trailing segment of a `::` path, best of several by scoring.
    PathTailMatchScored = 13,
    /// A relative JavaScript / TypeScript import specifier bound to the file
    /// it names, with TypeScript's `.js` to `.ts` mapping applied (#647).
    RelativeImport = 14,
    /// A route declaration bound to one directly owned public controller action.
    RailsRoute = 15,
    /// A conventional WinForms designer subscription matched its owned handler.
    WinFormsEvent = 16,
}

impl ResolvedBy {
    /// Every variant, in code order.
    pub const ALL: [ResolvedBy; 16] = [
        ResolvedBy::ExactMatch,
        ResolvedBy::ExactMatchScored,
        ResolvedBy::QualifiedMatch,
        ResolvedBy::SimpleNameMatch,
        ResolvedBy::SimpleNameMatchScored,
        ResolvedBy::GoSelectorImport,
        ResolvedBy::SameFileBlocklist,
        ResolvedBy::RubySelfReceiver,
        ResolvedBy::RubyConstantReceiver,
        ResolvedBy::GdscriptTypedReceiver,
        ResolvedBy::BuildVariant,
        ResolvedBy::PathTailMatch,
        ResolvedBy::PathTailMatchScored,
        ResolvedBy::RelativeImport,
        ResolvedBy::RailsRoute,
        ResolvedBy::WinFormsEvent,
    ];

    /// The resolver's name for this path, as `ResolvedRef::resolved_by` holds it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            ResolvedBy::ExactMatch => "exact-match",
            ResolvedBy::ExactMatchScored => "exact-match-scored",
            ResolvedBy::QualifiedMatch => "qualified-match",
            ResolvedBy::SimpleNameMatch => "simple-name-match",
            ResolvedBy::SimpleNameMatchScored => "simple-name-match-scored",
            ResolvedBy::GoSelectorImport => "go-selector-import",
            ResolvedBy::SameFileBlocklist => "same-file-blocklist",
            ResolvedBy::RubySelfReceiver => "ruby-self-receiver",
            ResolvedBy::RubyConstantReceiver => "ruby-constant-receiver",
            ResolvedBy::GdscriptTypedReceiver => "gdscript-typed-receiver",
            ResolvedBy::BuildVariant => "build-variant",
            ResolvedBy::PathTailMatch => "path-tail-match",
            ResolvedBy::PathTailMatchScored => "path-tail-match-scored",
            ResolvedBy::RelativeImport => "relative-import",
            ResolvedBy::RailsRoute => "rails-route",
            ResolvedBy::WinFormsEvent => "winforms-event",
        }
    }

    /// Parses the resolver's string name. `None` for an unknown name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == name)
    }

    /// The integer stored in `edges.resolved_by`.
    #[must_use]
    pub fn code(self) -> i64 {
        i64::from(self as u8)
    }

    /// Decodes a stored code. `None` for a code this build does not know.
    #[must_use]
    pub fn from_code(code: i64) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.code() == code)
    }

    /// True when the resolver had a single candidate it could justify: a
    /// qualified path, a typed or constant receiver, a Go import, a unique
    /// owned WinForms handler, or a name (bare, or the tail of a `::` path)
    /// that no other node in the project carries.
    ///
    /// False for the fallbacks where a same-named symbol elsewhere could be
    /// the real target: the tail of a dotted receiver call (`recv.method`,
    /// receiver type unknown), a winner picked by scoring among several
    /// candidates, a blocklisted common name, and a build-variant copy.
    #[must_use]
    pub fn is_exact(self) -> bool {
        matches!(
            self,
            ResolvedBy::ExactMatch
                | ResolvedBy::QualifiedMatch
                | ResolvedBy::PathTailMatch
                | ResolvedBy::GoSelectorImport
                | ResolvedBy::RubySelfReceiver
                | ResolvedBy::RubyConstantReceiver
                | ResolvedBy::RailsRoute
                | ResolvedBy::GdscriptTypedReceiver
                | ResolvedBy::RelativeImport
                | ResolvedBy::WinFormsEvent
        )
    }
}

/// What kind of file a [`FileRecord`] describes.
///
/// Artifacts are tracked so that path-shaped questions ("where are the
/// `.feature` files?") can be answered from the graph instead of a blocked
/// shell command (#323). They are deliberately distinguishable from source:
/// a source file with no extractable symbols is a fact about the code, while
/// an artifact never had symbols to begin with, and analyses that mean "code"
/// must not count them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    /// A source file processed by a language extractor.
    #[default]
    Code,
    /// A non-source file tracked by path only; never parsed.
    Artifact,
}

impl FileKind {
    /// Returns the stored string form.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Artifact => "artifact",
        }
    }

    /// Parses the stored string form, defaulting to [`FileKind::Code`].
    ///
    /// Rows written before the `kind` column existed are source files, and so
    /// is anything unrecognized: mislabelling an artifact as code hides it from
    /// one filter, while the reverse would drop real source out of analyses.
    #[must_use]
    pub fn from_str_or_code(value: &str) -> Self {
        if value == "artifact" {
            Self::Artifact
        } else {
            Self::Code
        }
    }
}

/// Record tracking an indexed file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileRecord {
    pub path: String,
    pub content_hash: String,
    pub size: u64,
    pub modified_at: i64,
    pub indexed_at: i64,
    pub node_count: u32,
    #[serde(default)]
    pub kind: FileKind,
}

/// An unresolved reference found during parsing, to be resolved later.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnresolvedRef {
    pub from_node_id: String,
    pub reference_name: String,
    pub reference_kind: EdgeKind,
    pub line: u32,
    pub column: u32,
    pub file_path: String,
}

/// Result of extracting code entities from a file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionResult {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub unresolved_refs: Vec<UnresolvedRef>,
    pub errors: Vec<String>,
    pub duration_ms: u64,
}

impl ExtractionResult {
    /// Strip nodes with empty names and remove any edges or unresolved refs
    /// that reference their IDs. Tree-sitter can produce empty-name nodes
    /// from complex declarators (especially C/C++); if we skip the node at
    /// insert time but keep its edges, we get FK constraint violations.
    pub fn sanitize(&mut self) {
        let before = self.nodes.len();
        let bad_ids: std::collections::HashSet<String> = self
            .nodes
            .iter()
            .filter(|n| n.name.is_empty())
            .map(|n| n.id.clone())
            .collect();

        if bad_ids.is_empty() {
            return;
        }

        self.nodes.retain(|n| !n.name.is_empty());
        self.edges
            .retain(|e| !bad_ids.contains(&e.source) && !bad_ids.contains(&e.target));
        self.unresolved_refs
            .retain(|r| !bad_ids.contains(&r.from_node_id));

        let removed = before - self.nodes.len();
        if removed > 0 {
            self.errors
                .push(format!("stripped {removed} node(s) with empty names"));
        }
    }
}

/// A subgraph containing a subset of nodes and edges.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Subgraph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub roots: Vec<String>,
}

/// A search result pairing a node with a relevance score.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchResult {
    pub node: Node,
    pub score: f64,
}

/// Search document persisted for an executable node's source body.
/// `node_id` and `file_path` are unindexed metadata columns in the FTS table;
/// only `body` participates in full-text matching.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecutableBodyDocument {
    pub node_id: String,
    pub file_path: String,
    pub body: String,
}

/// Direction for graph traversal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TraversalDirection {
    Outgoing,
    Incoming,
    Both,
}

/// Options controlling graph traversal behavior.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraversalOptions {
    pub max_depth: u32,
    pub edge_kinds: Option<Vec<EdgeKind>>,
    pub node_kinds: Option<Vec<NodeKind>>,
    pub direction: TraversalDirection,
    pub limit: u32,
    pub include_start: bool,
}

impl Default for TraversalOptions {
    fn default() -> Self {
        TraversalOptions {
            max_depth: 3,
            edge_kinds: None,
            node_kinds: None,
            direction: TraversalDirection::Outgoing,
            limit: 100,
            include_start: true,
        }
    }
}

/// Statistics about the code graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphStats {
    pub node_count: u64,
    pub edge_count: u64,
    pub file_count: u64,
    pub nodes_by_kind: HashMap<String, u64>,
    pub edges_by_kind: HashMap<String, u64>,
    pub db_size_bytes: u64,
    pub last_updated: u64,
    /// Total bytes of all indexed source files.
    pub total_source_bytes: u64,
    /// Number of indexed files per language (e.g. "Rust" -> 42).
    pub files_by_language: HashMap<String, u64>,
    /// Timestamp of the most recent incremental sync (0 if never synced).
    pub last_sync_at: u64,
    /// Timestamp of the most recent full (re)index (0 if never indexed).
    pub last_full_sync_at: u64,
    /// tokensave version that performed the most recent full (re)index.
    /// Empty when the project has never been fully indexed by a recorded
    /// version, so consumers can tell "graph built by X" as a fact rather
    /// than inferring it from `last_indexed_version` (#554).
    pub last_full_index_version: String,
    /// Duration in milliseconds of the most recent sync (0 if unknown).
    pub last_sync_duration_ms: u64,
}

/// Options for building an LLM context from the graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BuildContextOptions {
    pub max_nodes: usize,
    pub max_code_blocks: usize,
    pub max_code_block_size: usize,
    pub include_code: bool,
    pub format: OutputFormat,
    pub search_limit: usize,
    pub traversal_depth: usize,
    pub min_score: f64,
    /// Additional keywords to search for beyond those extracted from the query.
    /// Enables agent-driven synonym expansion (e.g. `"authentication"` → `["login", "session"]`).
    pub extra_keywords: Vec<String>,
    /// Node IDs to exclude from results (for session deduplication across calls).
    pub exclude_node_ids: HashSet<String>,
    /// When true, merge code blocks from the same file whose line ranges are
    /// adjacent or overlapping into a single block.
    pub merge_adjacent: bool,
    /// Maximum symbols from a single file in context results. Prevents one
    /// large file from dominating the output. `None` means no cap (defaults
    /// to `max_nodes`).
    pub max_per_file: Option<usize>,
    /// When set, only nodes whose `file_path` starts with this prefix are
    /// considered as entry points. Graph expansion may still traverse outside
    /// the prefix (traversals are unscoped).
    pub path_prefix: Option<String>,
    /// When non-empty, only entry-point nodes whose `file_path` contains at
    /// least one of these substrings are kept (backslashes normalized to `/`).
    pub path_include: Vec<String>,
    /// Entry-point nodes whose `file_path` contains any of these substrings are
    /// dropped (backslashes normalized to `/`). Takes precedence over
    /// `path_include`.
    pub path_exclude: Vec<String>,
    /// Project-level query-time ignore patterns (from `.tokensave/queryignore`).
    /// Entry-point candidates whose `file_path` matches any pattern are
    /// dropped before ranking. Not serialized — it is recomputed per query
    /// from the project root, never round-tripped through config snapshots.
    #[serde(skip)]
    pub query_ignore: crate::config::QueryIgnore,
    /// Caps each code block at this many lines. `None` leaves the block bounded
    /// only by `max_code_block_size`.
    ///
    /// Complements the existing byte limit with a predictable structural cap:
    /// callers can request a deliberately short prefix such as the signature and
    /// first 20 lines, while `max_code_block_size` remains the absolute size bound
    /// (#324).
    pub max_code_lines: Option<usize>,
}

impl Default for BuildContextOptions {
    fn default() -> Self {
        BuildContextOptions {
            max_nodes: 20,
            max_code_blocks: 5,
            max_code_block_size: 1500,
            include_code: true,
            format: OutputFormat::Markdown,
            search_limit: 3,
            traversal_depth: 1,
            min_score: 0.0,
            extra_keywords: Vec::new(),
            exclude_node_ids: HashSet::new(),
            merge_adjacent: false,
            max_per_file: None,
            path_prefix: None,
            path_include: Vec::new(),
            path_exclude: Vec::new(),
            query_ignore: crate::config::QueryIgnore::default(),
            max_code_lines: None,
        }
    }
}

/// Output format for CLI results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum OutputFormat {
    Markdown,
    Json,
}

/// Context assembled for a task, combining graph data with code blocks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskContext {
    pub query: String,
    pub summary: String,
    pub subgraph: Subgraph,
    pub entry_points: Vec<Node>,
    pub code_blocks: Vec<CodeBlock>,
    pub related_files: Vec<String>,
    /// IDs of all nodes returned as entry points (pass to next call's `exclude_node_ids` for dedup).
    pub seen_node_ids: Vec<String>,
    /// Retrieval quality signals for this query (which terms hit, best match tier).
    #[serde(default)]
    pub diagnostics: RetrievalDiagnostics,
}

/// Per-query retrieval diagnostics: which search terms found candidates and
/// how strong the best entry-point match was. Lets the caller distinguish a
/// strong answer from a vocabulary miss and re-query instead of trusting
/// weak results.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RetrievalDiagnostics {
    /// `(term, candidate_count)` for each FTS search term, in search order.
    pub term_hits: Vec<(String, usize)>,
    /// Highest candidate score after all ranking boosts (`None` if no candidates).
    pub best_score: Option<f64>,
    /// Tier of the best match: "exact" (name or source literal), "strong"
    /// (body/co-occurrence supplement), or "fts-only" (lexical BM25 only).
    pub match_quality: Option<String>,
}

/// A block of source code extracted from a file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CodeBlock {
    pub content: String,
    pub file_path: String,
    pub start_line: u32,
    pub end_line: u32,
    pub node_id: Option<String>,
}

/// Generates a deterministic node ID from file path, kind, name, and line number.
///
/// The ID format is `"kind:32hexchars"` where the hex portion is the first 32
/// characters of the SHA-256 hash of the input components.
pub fn generate_node_id(file_path: &str, kind: &NodeKind, name: &str, line: u32) -> String {
    debug_assert!(
        !name.is_empty(),
        "generate_node_id called with empty name for {file_path}:{line}"
    );
    let input = format!("{}:{}:{}:{}", file_path, kind.as_str(), name, line);
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let hash = hasher.finalize();
    let hex_str = hex::encode(hash);
    format!("{}:{}", kind.as_str(), &hex_str[..32])
}

/// Result of resolving references in the graph.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolutionResult {
    pub resolved: Vec<ResolvedRef>,
    /// Positions in the slice passed to `resolve_all` of the references that
    /// did **not** resolve, in input order.
    ///
    /// Indices rather than the references themselves (#483). This used to be a
    /// `Vec<UnresolvedRef>`, which meant cloning one owned record — several
    /// `String`s each — for every reference that failed. On tokensave's own
    /// tree that is ~160,000 clones per sync, since 189,446 references go in
    /// and 28,849 resolve, and `resolve_all` was the single largest allocation
    /// in a sync at +97.7 MiB.
    ///
    /// The clones bought nothing: the caller already owns the slice it passed
    /// in, so an index is the same information. Nothing in the product read
    /// the field at all — its only consumers are assertions in
    /// `tests/resolution_test.rs`, which is why it went unnoticed.
    pub unresolved: Vec<u32>,
    pub total: usize,
    pub resolved_count: usize,
    /// Calls that had several equally-plausible targets (#412). Not resolved,
    /// but not silently dropped either.
    #[serde(default)]
    pub ambiguous: Vec<AmbiguousCall>,
}

/// A call the resolver could not disambiguate, kept instead of discarded.
///
/// When several candidates tie on every scoring dimension, no edge is created
/// — an edge is an assertion, and "one of these" is not one. The alternatives
/// are still worth having: a model reading the source can pick the intended
/// target, which a scoring heuristic that cannot see the receiver's type
/// cannot (#412).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AmbiguousCall {
    /// The node containing the call site.
    pub from_node_id: String,
    /// The reference as written, e.g. `thing.dispose`.
    pub reference_name: String,
    /// File containing the call site.
    pub file_path: String,
    /// Line of the call site.
    pub line: u32,
    /// Column of the call site. Held in memory only, to tell apart two calls
    /// on one line while a resolution pass runs (#597); it is not stored, so
    /// a record read back from the database carries 0.
    #[serde(skip)]
    pub column: u32,
    /// The candidates that could not be separated.
    pub candidate_node_ids: Vec<String>,
}

/// One extracted call reference together with the resolver's recorded result.
///
/// Unlike a `calls` edge, this record exists even when resolution chose a
/// different same-named definition or could not choose a target (#687).
#[derive(Debug, Clone)]
pub struct CallReference {
    pub reference: UnresolvedRef,
    /// Same-named targets reached by call edges at this source location.
    pub resolved_targets: Vec<(String, String)>,
    /// Candidate node ids recorded when resolution ended in a tie.
    pub ambiguous_candidate_ids: Vec<String>,
}

/// A reference that has been resolved to a target node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedRef {
    pub original: UnresolvedRef,
    pub target_node_id: String,
    pub confidence: f64,
    pub resolved_by: String,
}

/// Result of `tokensave_create_file` (#920).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateFileResult {
    pub success: bool,
    /// Project-relative, forward-slash path of the file; the path as given
    /// when it was refused before it could be resolved.
    pub file_path: String,
    /// Canonical absolute path written, or empty when refused.
    pub resolved_path: String,
    /// Bytes written.
    pub bytes: usize,
    /// True when an existing file was replaced (`overwrite`).
    pub overwritten: bool,
    /// True when the file is in the index after the call. A file in a
    /// language tokensave does not index is written but not indexed.
    pub indexed: bool,
    pub message: String,
    /// SHA-256 hex digest of the content written, or empty when refused.
    pub digest: String,
}

/// Result of a single string replacement edit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditResult {
    pub success: bool,
    pub file_path: String,
    /// Fully-resolved absolute filesystem path that was actually read/written.
    /// Callers (e.g. a worktree caller passing `project_root`) should verify
    /// this to confirm the edit landed where they intended, since `file_path`
    /// may be project-relative and ambiguous across trees.
    pub resolved_path: String,
    pub matched_str: String,
    pub new_str: String,
    pub message: String,
    /// 1-based inclusive line range changed by the edit.
    pub changed_lines: (u32, u32),
    /// SHA-256 hex digest of the file after the edit.
    pub digest: String,
    /// Nearest candidate line when the edit failed to find its target.
    pub nearest: Option<String>,
}

/// Result of a multi-string replacement edit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultiEditResult {
    pub success: bool,
    pub file_path: String,
    /// Fully-resolved absolute filesystem path that was actually read/written.
    pub resolved_path: String,
    pub applied_count: usize,
    pub message: String,
}

/// Result of an insert-at operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InsertResult {
    pub success: bool,
    pub file_path: String,
    /// Fully-resolved absolute filesystem path that was actually read/written.
    pub resolved_path: String,
    pub anchor_line: u32,
    pub content: String,
    pub before: bool,
    pub message: String,
    /// 1-based inclusive line range changed by the edit.
    pub changed_lines: (u32, u32),
    /// SHA-256 hex digest of the file after the edit.
    pub digest: String,
    /// Nearest candidate line when the edit failed to find its anchor.
    pub nearest: Option<String>,
}

/// Result of a line-range replacement edit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LineReplaceResult {
    pub success: bool,
    pub file_path: String,
    /// Fully-resolved absolute filesystem path that was actually read/written.
    pub resolved_path: String,
    /// 1-based inclusive line range replaced.
    pub changed_lines: (u32, u32),
    /// SHA-256 hex digest of the file after the edit.
    pub digest: String,
    pub message: String,
}

/// Result of an ast-grep rewrite operation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AstGrepResult {
    pub success: bool,
    pub file_path: String,
    /// Fully-resolved absolute filesystem path that was actually read/written.
    pub resolved_path: String,
    pub pattern: String,
    pub rewrite: String,
    pub message: String,
}

/// A single parsed turn from a Claude Code session transcript,
/// ready for DB insertion into the `turns` table.
#[derive(Debug, Clone)]
pub struct CostTurn {
    pub message_id: String,
    pub project_hash: String,
    pub session_id: String,
    pub model: String,
    pub timestamp: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub cost_usd: f64,
    pub category: String,
    pub tool_names: String,
    /// Source agent identity. Values include "claude" or "droid".
    pub agent: String,
    /// Agent-native credit units (Droid only). None for Claude turns.
    pub credits: Option<u64>,
}
