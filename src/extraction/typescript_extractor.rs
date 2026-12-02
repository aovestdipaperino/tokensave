/// Tree-sitter based TypeScript/JavaScript source code extractor.
///
/// Parses TypeScript (.ts, .tsx, .mts, .cts) and JavaScript (.js, .jsx, .mjs, .cjs)
/// source files and emits nodes and edges for the code graph.
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use tree_sitter::{Node as TsNode, Parser, Range, Tree};

use crate::extraction::complexity::{count_complexity, TYPESCRIPT_COMPLEXITY};
use crate::extraction::ts_state::{find_child_by_kind, strip_type_arguments};
use crate::types::{
    generate_node_id, Edge, EdgeKind, ExtractionResult, Node, NodeKind, UnresolvedRef, Visibility,
};

/// Extracts code graph nodes and edges from TypeScript/JavaScript source files
/// using tree-sitter.
pub struct TypeScriptExtractor;

/// Internal state used during AST traversal.
struct ExtractionState {
    nodes: Vec<Node>,
    edges: Vec<Edge>,
    unresolved_refs: Vec<UnresolvedRef>,
    errors: Vec<String>,
    /// Stack of (name, `node_id`) for building qualified names and parent edges.
    node_stack: Vec<(String, String)>,
    file_path: String,
    source: Vec<u8>,
    timestamp: u64,
    /// Whether the current declaration is inside an `export_statement`.
    in_export: bool,
}

impl ExtractionState {
    fn new(file_path: &str, source: &str) -> Self {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        Self {
            nodes: Vec::new(),
            edges: Vec::new(),
            unresolved_refs: Vec::new(),
            errors: Vec::new(),
            node_stack: Vec::new(),
            file_path: file_path.to_string(),
            source: source.as_bytes().to_vec(),
            timestamp,
            in_export: false,
        }
    }

    /// Returns the current qualified name prefix from the node stack.
    fn qualified_prefix(&self) -> String {
        let mut parts = vec![self.file_path.clone()];
        for (name, _) in &self.node_stack {
            parts.push(name.clone());
        }
        parts.join("::")
    }

    /// Returns the current parent node ID, or None if at file root level.
    fn parent_node_id(&self) -> Option<&str> {
        self.node_stack.last().map(|(_, id)| id.as_str())
    }

    /// Gets the text of a tree-sitter node from the source.
    fn node_text(&self, node: TsNode<'_>) -> String {
        node.utf8_text(&self.source)
            .unwrap_or("<invalid utf8>")
            .to_string()
    }
}

impl TypeScriptExtractor {
    /// Extract code graph nodes and edges from a TypeScript/JavaScript source file.
    ///
    /// `file_path` is used for qualified names and node IDs (not for I/O).
    /// `source` is the source code to parse.
    pub fn extract_typescript(file_path: &str, source: &str) -> ExtractionResult {
        let ext = file_path.rsplit('.').next().unwrap_or("ts");
        Self::extract_regions(file_path, source, std::iter::once((ext, None)))
    }

    /// Extract independent script regions while retaining their original source positions.
    pub(super) fn extract_regions<'a>(
        file_path: &str,
        source: &str,
        regions: impl IntoIterator<Item = (&'a str, Option<Range>)>,
    ) -> ExtractionResult {
        let start = Instant::now();
        let mut state = ExtractionState::new(file_path, source);

        // Create the File root node.
        let file_node = Node {
            id: generate_node_id(file_path, &NodeKind::File, file_path, 0),
            kind: NodeKind::File,
            name: file_path.to_string(),
            qualified_name: file_path.to_string(),
            file_path: file_path.to_string(),
            start_line: 0,
            attrs_start_line: 0,
            end_line: source.lines().count().saturating_sub(1) as u32,
            start_column: 0,
            end_column: 0,
            signature: None,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        let file_node_id = file_node.id.clone();
        state.nodes.push(file_node);
        state.node_stack.push((file_path.to_string(), file_node_id));

        for (extension, range) in regions {
            match Self::parse_source(source, extension, range) {
                Ok(tree) => Self::visit_children(&mut state, tree.root_node()),
                Err(message) if range.is_none() => {
                    state.nodes.clear();
                    state.errors.push(message);
                    break;
                }
                Err(message) => state.errors.push(message),
            }
        }

        state.node_stack.pop();

        Self::build_result(state, start)
    }

    /// Parse source code into a tree-sitter AST, selecting grammar by file extension.
    fn parse_source(source: &str, extension: &str, range: Option<Range>) -> Result<Tree, String> {
        let mut parser = Parser::new();
        let (key, label) = match extension {
            "tsx" => ("tsx", "TSX"),
            "js" | "jsx" | "mjs" | "cjs" => ("javascript", "JavaScript"),
            _ => ("typescript", "TypeScript"), // ts, mts, cts
        };
        let language = crate::extraction::ts_provider::language(key);
        parser
            .set_language(&language)
            .map_err(|e| format!("failed to load {label} grammar: {e}"))?;
        if let Some(range) = range {
            parser
                .set_included_ranges(&[range])
                .map_err(|e| format!("invalid {label} script range: {e}"))?;
        }
        parser
            .parse(source, None)
            .ok_or_else(|| "tree-sitter parse returned None".to_string())
    }

    /// Visit all children of a node.
    fn visit_children(state: &mut ExtractionState, node: TsNode<'_>) {
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                Self::visit_node(state, child);
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Visit a single AST node, dispatching on its type.
    fn visit_node(state: &mut ExtractionState, node: TsNode<'_>) {
        match node.kind() {
            "export_statement" => Self::visit_export_statement(state, node),
            "function_declaration" => Self::visit_function(state, node),
            "lexical_declaration" => Self::visit_lexical_declaration(state, node),
            // `abstract class` parses as its own node kind, not as a
            // `class_declaration` with a modifier. Dispatching only on the
            // latter dropped the class, every method on it, and every edge
            // into them — and in TypeScript an abstract base is usually where
            // the shared interface lives, so those are the methods most likely
            // to be called (#413).
            "class_declaration" | "abstract_class_declaration" => Self::visit_class(state, node),
            "interface_declaration" => Self::visit_interface(state, node),
            "enum_declaration" => Self::visit_enum(state, node),
            "type_alias_declaration" => Self::visit_type_alias(state, node),
            "import_statement" => Self::visit_import(state, node),
            "expression_statement" => {
                // Namespace declarations appear as expression_statement > internal_module.
                if let Some(internal) = find_child_by_kind(node, "internal_module") {
                    Self::visit_namespace(state, internal);
                } else if let Some(call) = find_child_by_kind(node, "call_expression") {
                    // Top-level describe()/it()/test() suites (#211).
                    if !Self::maybe_visit_test_call(state, call) {
                        // Any other statement-level call — module side effects
                        // such as `registerHandlers();` run at import time and
                        // are a real use of the callee. They sit inside no
                        // function, so before this they were attributed
                        // nowhere and the callee looked dead (#346). The
                        // enclosing scope is the file node at module level.
                        if let Some(scope_id) = state.parent_node_id().map(str::to_string) {
                            Self::extract_call_sites(state, node, &scope_id);
                        }
                    }
                }
            }
            _ => {
                // For other node types, skip — children are visited explicitly
                // by the specific visit_* methods when needed.
            }
        }
    }

    /// Visit an `export_statement`. Sets `in_export` flag and recurses into the
    /// inner declaration.
    fn visit_export_statement(state: &mut ExtractionState, node: TsNode<'_>) {
        let prev_in_export = state.in_export;
        state.in_export = true;

        // Also create an Export node to track the export itself.
        let start_line = node.start_position().row as u32;

        // Recurse into children to find the actual declaration.
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                match child.kind() {
                    "function_declaration" => Self::visit_function(state, child),
                    // See `visit_node`: `export abstract class` reaches here
                    // as `abstract_class_declaration` (#413).
                    "class_declaration" | "abstract_class_declaration" => {
                        Self::visit_class(state, child);
                    }
                    "interface_declaration" => Self::visit_interface(state, child),
                    "enum_declaration" => Self::visit_enum(state, child),
                    "type_alias_declaration" => Self::visit_type_alias(state, child),
                    "lexical_declaration" => Self::visit_lexical_declaration(state, child),
                    // Re-export or bare export like `export { foo }`
                    "export_clause" => {
                        let text = state.node_text(node);
                        let name = "export";
                        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
                        let id = generate_node_id(
                            &state.file_path,
                            &NodeKind::Export,
                            &text,
                            start_line,
                        );
                        let graph_node = Node {
                            id: id.clone(),
                            kind: NodeKind::Export,
                            name: name.to_string(),
                            qualified_name,
                            file_path: state.file_path.clone(),
                            start_line,
                            attrs_start_line: start_line,
                            end_line: node.end_position().row as u32,
                            start_column: node.start_position().column as u32,
                            end_column: node.end_position().column as u32,
                            signature: Some(text),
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
                            updated_at: state.timestamp,
                            parent_id: None,
                        };
                        state.nodes.push(graph_node);
                        if let Some(parent_id) = state.parent_node_id() {
                            state.edges.push(Edge {
                                source: parent_id.to_string(),
                                target: id,
                                kind: EdgeKind::Contains,
                                line: Some(start_line),
                                resolved_by: None,
                            });
                        }
                    }
                    _ => {}
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }

        state.in_export = prev_in_export;
    }

    /// Extract a function declaration node.
    fn visit_function(state: &mut ExtractionState, node: TsNode<'_>) {
        let name = find_child_by_kind(node, "identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let visibility = if state.in_export {
            Visibility::Pub
        } else {
            Visibility::Private
        };
        let is_async = Self::has_child_kind(node, "async");
        let signature = Some(Self::extract_signature(state, node));
        let docstring = Self::extract_jsdoc(state, node);
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Function, &name, start_line);
        let metrics = count_complexity(node, &TYPESCRIPT_COMPLEXITY, &state.source);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Function,
            name: name.clone(),
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature,
            docstring,
            visibility,
            is_async,
            branches: metrics.branches,
            loops: metrics.loops,
            returns: metrics.returns,
            max_nesting: metrics.max_nesting,
            unsafe_blocks: metrics.unsafe_blocks,
            unchecked_calls: metrics.unchecked_calls,
            assertions: metrics.assertions,
            cognitive_complexity: metrics.cognitive_complexity,
            distinct_operators: metrics.distinct_operators,
            distinct_operands: metrics.distinct_operands,
            total_operators: metrics.total_operators,
            total_operands: metrics.total_operands,
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent.
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        // Extract type references from parameter and return type annotations.
        Self::extract_type_refs(state, node, &id);

        // Extract call sites from the function body.
        if let Some(body) = find_child_by_kind(node, "statement_block") {
            Self::extract_call_sites(state, body, &id);
            Self::extract_receiver_typed_calls(state, node, body, &id);
        }
    }

    /// Extract a lexical declaration (const/let/var) looking for arrow functions
    /// and constant declarations.
    fn visit_lexical_declaration(state: &mut ExtractionState, node: TsNode<'_>) {
        let is_const = Self::has_child_kind(node, "const");

        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                if child.kind() == "variable_declarator" {
                    // Check if this is an arrow function assignment.
                    if let Some(arrow) = find_child_by_kind(child, "arrow_function") {
                        Self::visit_arrow_function(state, child, arrow);
                    } else if is_const {
                        // It's a const variable (not an arrow function).
                        Self::visit_const_variable(state, child);
                    }
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Extract an arrow function from a `variable_declarator` node.
    fn visit_arrow_function(
        state: &mut ExtractionState,
        declarator: TsNode<'_>,
        arrow_node: TsNode<'_>,
    ) {
        let name = find_child_by_kind(declarator, "identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let visibility = if state.in_export {
            Visibility::Pub
        } else {
            Visibility::Private
        };
        let is_async = Self::has_child_kind(arrow_node, "async");

        // Use the declarator's parent (lexical_declaration) for docstring lookup.
        let docstring = if let Some(parent) = declarator.parent() {
            Self::extract_jsdoc(state, parent)
        } else {
            None
        };

        let signature = Some(Self::extract_arrow_signature(state, declarator));
        let start_line = declarator.start_position().row as u32;
        let end_line = arrow_node.end_position().row as u32;
        let start_column = declarator.start_position().column as u32;
        let end_column = arrow_node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(
            &state.file_path,
            &NodeKind::ArrowFunction,
            &name,
            start_line,
        );
        let metrics = count_complexity(arrow_node, &TYPESCRIPT_COMPLEXITY, &state.source);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::ArrowFunction,
            name: name.clone(),
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature,
            docstring,
            visibility,
            is_async,
            branches: metrics.branches,
            loops: metrics.loops,
            returns: metrics.returns,
            max_nesting: metrics.max_nesting,
            unsafe_blocks: metrics.unsafe_blocks,
            unchecked_calls: metrics.unchecked_calls,
            assertions: metrics.assertions,
            cognitive_complexity: metrics.cognitive_complexity,
            distinct_operators: metrics.distinct_operators,
            distinct_operands: metrics.distinct_operands,
            total_operators: metrics.total_operators,
            total_operands: metrics.total_operands,
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent.
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        // Extract type references from parameter and return type annotations.
        Self::extract_type_refs(state, arrow_node, &id);

        // Extract call sites from the arrow function body. Expression bodies
        // (`const C = () => <Child />` or `() => helper()`) count too (#209/#210).
        if let Some(body) = arrow_node.child_by_field_name("body") {
            // extract_call_sites only inspects children, so handle an
            // expression body that *is* the call/JSX element itself.
            match body.kind() {
                "call_expression" => {
                    if !Self::maybe_visit_test_call(state, body) {
                        if let Some(callee) = body.named_child(0) {
                            let callee_name = state.node_text(callee);
                            state.unresolved_refs.push(UnresolvedRef {
                                from_node_id: id.clone(),
                                reference_name: callee_name,
                                reference_kind: EdgeKind::Calls,
                                line: body.start_position().row as u32,
                                column: body.start_position().column as u32,
                                file_path: state.file_path.clone(),
                            });
                        }
                        Self::extract_call_sites(state, body, &id);
                    }
                }
                "jsx_self_closing_element" => {
                    Self::extract_jsx_component_ref(state, body, &id);
                }
                _ => Self::extract_call_sites(state, body, &id),
            }
            if body.kind() == "statement_block" {
                Self::extract_receiver_typed_calls(state, arrow_node, body, &id);
            }
        }
    }

    /// Extract a const variable declaration (not an arrow function).
    fn visit_const_variable(state: &mut ExtractionState, declarator: TsNode<'_>) {
        let name = find_child_by_kind(declarator, "identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let visibility = if state.in_export {
            Visibility::Pub
        } else {
            Visibility::Private
        };
        let text = state.node_text(declarator);
        let start_line = declarator.start_position().row as u32;
        let end_line = declarator.end_position().row as u32;
        let start_column = declarator.start_position().column as u32;
        let end_column = declarator.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Const, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Const,
            name,
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature: Some(text.trim().to_string()),
            docstring: None,
            visibility,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent.
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        // Calls made while computing the value belong to this binding. The
        // initializer is frequently where the work happens — a store built by
        // `defineStore("x", () => { helper() })`, a memoized value, a factory
        // call — and the arrow passed as an argument gets no graph node of its
        // own, so without this the helpers it calls look uncalled and are
        // reported as dead code (#346).
        Self::extract_call_sites(state, declarator, &id);
    }

    /// Extract a class declaration node.
    fn visit_class(state: &mut ExtractionState, node: TsNode<'_>) {
        // TS uses type_identifier, JS uses identifier for class names.
        let name = find_child_by_kind(node, "type_identifier")
            .or_else(|| find_child_by_kind(node, "identifier"))
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let visibility = if state.in_export {
            Visibility::Pub
        } else {
            Visibility::Private
        };
        let docstring = Self::extract_jsdoc(state, node);
        let signature = Some(Self::extract_signature(state, node));
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Class, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Class,
            name: name.clone(),
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature,
            docstring,
            visibility,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent.
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        // Extract decorators from the class declaration itself. When the class
        // is exported (`@Controller() export class ...`), the decorators are
        // siblings inside the export_statement instead (#206).
        Self::extract_decorators(state, node, &id);
        if let Some(parent) = node.parent() {
            if parent.kind() == "export_statement" {
                Self::extract_decorators(state, parent, &id);
            }
        }

        // Extract extends/implements from class_heritage.
        Self::extract_class_heritage(state, node, &id);

        // Recurse into class_body for methods and fields.
        if let Some(body) = find_child_by_kind(node, "class_body") {
            state.node_stack.push((name, id.clone()));
            Self::visit_class_body(state, body);
            state.node_stack.pop();
        }
    }

    /// Visit the body of a class, extracting methods and fields.
    fn visit_class_body(state: &mut ExtractionState, body: TsNode<'_>) {
        let mut cursor = body.walk();
        // Member decorators (`@Get()`) are siblings preceding the member in
        // class_body; buffer them until the decorated member is seen (#206).
        let mut pending_decorators: Vec<TsNode<'_>> = Vec::new();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                match child.kind() {
                    "decorator" => pending_decorators.push(child),
                    "method_definition" => {
                        let id = Self::visit_method(state, child);
                        for dec in pending_decorators.drain(..) {
                            Self::emit_decorator(state, dec, &id);
                        }
                    }
                    "public_field_definition" => {
                        let id = Self::visit_field(state, child);
                        for dec in pending_decorators.drain(..) {
                            Self::emit_decorator(state, dec, &id);
                        }
                    }
                    // `abstract foo(): void;` is its own node kind, and it used
                    // to fall through the arm below and reach nothing (#424).
                    "abstract_method_signature" => {
                        let id = Self::visit_abstract_method(state, child);
                        for dec in pending_decorators.drain(..) {
                            Self::emit_decorator(state, dec, &id);
                        }
                    }
                    _ => {}
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Extract an `abstract_method_signature` from a class body. A declaration
    /// with no body still names a callable, and the resolver already accepts
    /// `AbstractMethod` as a `Calls` target, so it becomes a node of that kind
    /// rather than being dropped (#424). Returns the node ID so sibling
    /// decorators can attach to it.
    fn visit_abstract_method(state: &mut ExtractionState, node: TsNode<'_>) -> String {
        let name = find_child_by_kind(node, "property_identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let text = state.node_text(node);
        let visibility = Self::extract_ts_accessibility(state, node);
        let docstring = Self::extract_jsdoc(state, node);
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(
            &state.file_path,
            &NodeKind::AbstractMethod,
            &name,
            start_line,
        );

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::AbstractMethod,
            name,
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature: Some(text.trim().to_string()),
            docstring,
            visibility,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent (the abstract class).
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        id
    }

    /// Extract a `method_definition` from a class body. Returns the method's
    /// node ID so sibling decorators can attach to it.
    fn visit_method(state: &mut ExtractionState, node: TsNode<'_>) -> String {
        let name = find_child_by_kind(node, "property_identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));

        let kind = if name == "constructor" {
            NodeKind::Constructor
        } else {
            NodeKind::Method
        };

        // Check for accessibility_modifier (public/private/protected).
        let visibility = Self::extract_ts_accessibility(state, node);
        let is_async = Self::has_child_kind(node, "async");
        let signature = Some(Self::extract_signature(state, node));
        let docstring = Self::extract_jsdoc(state, node);
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &kind, &name, start_line);
        let metrics = count_complexity(node, &TYPESCRIPT_COMPLEXITY, &state.source);

        let graph_node = Node {
            id: id.clone(),
            kind,
            name,
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature,
            docstring,
            visibility,
            is_async,
            branches: metrics.branches,
            loops: metrics.loops,
            returns: metrics.returns,
            max_nesting: metrics.max_nesting,
            unsafe_blocks: metrics.unsafe_blocks,
            unchecked_calls: metrics.unchecked_calls,
            assertions: metrics.assertions,
            cognitive_complexity: metrics.cognitive_complexity,
            distinct_operators: metrics.distinct_operators,
            distinct_operands: metrics.distinct_operands,
            total_operators: metrics.total_operators,
            total_operands: metrics.total_operands,
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent (the class).
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        // Method decorators (`@Get()`) and parameter decorators (`@Body()`)
        // both annotate the method (#206).
        Self::extract_decorators(state, node, &id);
        if let Some(params) = find_child_by_kind(node, "formal_parameters") {
            let mut pc = params.walk();
            if pc.goto_first_child() {
                loop {
                    Self::extract_decorators(state, pc.node(), &id);
                    if !pc.goto_next_sibling() {
                        break;
                    }
                }
            }
        }

        // Extract type references from parameter and return type annotations.
        Self::extract_type_refs(state, node, &id);

        // Extract call sites from the method body.
        if let Some(body) = find_child_by_kind(node, "statement_block") {
            Self::extract_call_sites(state, body, &id);
            Self::extract_receiver_typed_calls(state, node, body, &id);
        }
        id
    }

    /// Extract a field from a class body (`public_field_definition`).
    /// Returns the field's node ID so sibling decorators can attach to it.
    fn visit_field(state: &mut ExtractionState, node: TsNode<'_>) -> String {
        let name = find_child_by_kind(node, "property_identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let visibility = Self::extract_ts_accessibility(state, node);
        let text = state.node_text(node);
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Field, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Field,
            name,
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature: Some(text.trim().to_string()),
            docstring: None,
            visibility,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent (the class).
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }
        id
    }

    /// Extract an interface declaration node.
    fn visit_interface(state: &mut ExtractionState, node: TsNode<'_>) {
        let name = find_child_by_kind(node, "type_identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let visibility = if state.in_export {
            Visibility::Pub
        } else {
            Visibility::Private
        };
        let docstring = Self::extract_jsdoc(state, node);
        let signature = Some(Self::extract_signature(state, node));
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Interface, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Interface,
            name: name.clone(),
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature,
            docstring,
            visibility,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent.
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        // `interface I extends A, B<T>`: every extended interface is recorded
        // as `Implements`, like a C# interface's base list, which is what
        // `tokensave_implementations` reads (#671).
        if let Some(clause) = find_child_by_kind(node, "extends_type_clause") {
            Self::extract_heritage_types(state, clause, &id, EdgeKind::Implements);
        }

        // Extract methods from interface body.
        if let Some(body) = find_child_by_kind(node, "interface_body") {
            state.node_stack.push((name, id.clone()));
            Self::visit_interface_body(state, body);
            state.node_stack.pop();
        }
    }

    /// Visit the body of an interface, extracting method signatures.
    fn visit_interface_body(state: &mut ExtractionState, body: TsNode<'_>) {
        let mut cursor = body.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                if child.kind() == "method_signature" {
                    Self::visit_interface_method(state, child);
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Extract a `method_signature` from an interface body.
    fn visit_interface_method(state: &mut ExtractionState, node: TsNode<'_>) {
        let name = find_child_by_kind(node, "property_identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let text = state.node_text(node);
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Method, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Method,
            name,
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature: Some(text.trim().to_string()),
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent (the interface).
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id,
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }
    }

    /// Extract an enum declaration node.
    fn visit_enum(state: &mut ExtractionState, node: TsNode<'_>) {
        let name = find_child_by_kind(node, "identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let visibility = if state.in_export {
            Visibility::Pub
        } else {
            Visibility::Private
        };
        let docstring = Self::extract_jsdoc(state, node);
        let text = state.node_text(node);
        let signature = text.find('{').map(|pos| text[..pos].trim().to_string());
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Enum, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Enum,
            name: name.clone(),
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature,
            docstring,
            visibility,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent.
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        // Extract enum members from enum_body.
        if let Some(body) = find_child_by_kind(node, "enum_body") {
            state.node_stack.push((name, id.clone()));
            Self::visit_enum_body(state, body);
            state.node_stack.pop();
        }
    }

    /// Visit the body of an enum, extracting variants.
    fn visit_enum_body(state: &mut ExtractionState, body: TsNode<'_>) {
        let mut cursor = body.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                if child.kind() == "property_identifier" {
                    Self::visit_enum_member(state, child);
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Extract an enum member (variant).
    fn visit_enum_member(state: &mut ExtractionState, node: TsNode<'_>) {
        let name = state.node_text(node);
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::EnumVariant, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::EnumVariant,
            name,
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature: None,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent (the enum).
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id,
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }
    }

    /// Extract a type alias declaration.
    fn visit_type_alias(state: &mut ExtractionState, node: TsNode<'_>) {
        let name = find_child_by_kind(node, "type_identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let visibility = if state.in_export {
            Visibility::Pub
        } else {
            Visibility::Private
        };
        let text = state.node_text(node);
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::TypeAlias, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::TypeAlias,
            name,
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature: Some(text.trim().to_string()),
            docstring: None,
            visibility,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent.
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id,
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }
    }

    /// Extract an import statement.
    fn visit_import(state: &mut ExtractionState, node: TsNode<'_>) {
        let text = state.node_text(node);
        // Extract the module path from the string literal.
        let module_path = Self::extract_import_path(state, node);
        let name = module_path.clone().unwrap_or_else(|| text.clone());
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Use, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Use,
            name: name.clone(),
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature: Some(text.trim().to_string()),
            docstring: None,
            visibility: Visibility::Private,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent (File).
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        // Unresolved Uses reference.
        state.unresolved_refs.push(UnresolvedRef {
            from_node_id: id,
            reference_name: name,
            reference_kind: EdgeKind::Uses,
            line: start_line,
            column: start_column,
            file_path: state.file_path.clone(),
        });
    }

    /// Extract a namespace (`internal_module`) declaration.
    fn visit_namespace(state: &mut ExtractionState, node: TsNode<'_>) {
        let name = find_child_by_kind(node, "identifier")
            .map_or_else(|| "<anonymous>".to_string(), |n| state.node_text(n));
        let visibility = if state.in_export {
            Visibility::Pub
        } else {
            Visibility::Private
        };
        let docstring = Self::extract_jsdoc(state, node);
        let text = state.node_text(node);
        let signature = text.find('{').map(|pos| text[..pos].trim().to_string());
        let start_line = node.start_position().row as u32;
        let end_line = node.end_position().row as u32;
        let start_column = node.start_position().column as u32;
        let end_column = node.end_position().column as u32;
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Namespace, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Namespace,
            name: name.clone(),
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature,
            docstring,
            visibility,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Contains edge from parent.
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        // Recurse into the namespace body.
        if let Some(body) = find_child_by_kind(node, "statement_block") {
            state.node_stack.push((name, id));
            Self::visit_children(state, body);
            state.node_stack.pop();
        }
    }

    // ----------------------------
    // Helper extraction methods
    // ----------------------------

    /// Extract decorators from a class or method declaration.
    fn extract_decorators(state: &mut ExtractionState, node: TsNode<'_>, parent_id: &str) {
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                if child.kind() == "decorator" {
                    Self::emit_decorator(state, child, parent_id);
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Creates a Decorator node for `child` and an Annotates edge to
    /// `parent_id` (the decorated class/method/field).
    fn emit_decorator(state: &mut ExtractionState, child: TsNode<'_>, parent_id: &str) {
        let text = state.node_text(child);
        // Get the decorator name (strip @ and potential arguments).
        let name = text
            .trim_start_matches('@')
            .split('(')
            .next()
            .unwrap_or(&text)
            .trim()
            .to_string();
        let start_line = child.start_position().row as u32;
        let end_line = child.end_position().row as u32;
        let start_column = child.start_position().column as u32;
        let end_column = child.end_position().column as u32;
        let qualified_name = format!("{}::@{}", state.qualified_prefix(), name);
        let id = generate_node_id(&state.file_path, &NodeKind::Decorator, &name, start_line);

        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Decorator,
            name: name.clone(),
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line,
            start_column,
            end_column,
            signature: Some(text),
            docstring: None,
            visibility: Visibility::Private,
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
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);

        // Annotates edge from decorator to parent.
        state.edges.push(Edge {
            source: id,
            target: parent_id.to_string(),
            kind: EdgeKind::Annotates,
            line: Some(start_line),
            resolved_by: None,
        });
    }

    /// Extract extends/implements from a class heritage clause.
    fn extract_class_heritage(state: &mut ExtractionState, node: TsNode<'_>, class_id: &str) {
        if let Some(heritage) = find_child_by_kind(node, "class_heritage") {
            let mut cursor = heritage.walk();
            if cursor.goto_first_child() {
                loop {
                    let child = cursor.node();
                    match child.kind() {
                        "extends_clause" => {
                            // Find the extended class name (identifier or type_identifier).
                            let ext_name = find_child_by_kind(child, "identifier")
                                .or_else(|| find_child_by_kind(child, "type_identifier"))
                                .map(|n| state.node_text(n));
                            if let Some(name) = ext_name {
                                state.unresolved_refs.push(UnresolvedRef {
                                    from_node_id: class_id.to_string(),
                                    reference_name: name,
                                    reference_kind: EdgeKind::Extends,
                                    line: child.start_position().row as u32,
                                    column: child.start_position().column as u32,
                                    file_path: state.file_path.clone(),
                                });
                            }
                        }
                        "implements_clause" => {
                            // May implement multiple interfaces.
                            Self::extract_heritage_types(
                                state,
                                child,
                                class_id,
                                EdgeKind::Implements,
                            );
                        }
                        _ => {}
                    }
                    if !cursor.goto_next_sibling() {
                        break;
                    }
                }
            }
        }
    }

    /// Records one `kind` reference per type listed in a heritage clause
    /// (`implements_clause` or an interface's `extends_type_clause`).
    ///
    /// A type written with type arguments (`IRenderer<Row>`) is a
    /// `generic_type` node, and a qualified one (`ns.IRenderer`) is a
    /// `nested_type_identifier`; both name the declaration without their
    /// type arguments, or the reference never matches it (#671).
    fn extract_heritage_types(
        state: &mut ExtractionState,
        clause: TsNode<'_>,
        from_id: &str,
        kind: EdgeKind,
    ) {
        let mut cursor = clause.walk();
        if !cursor.goto_first_child() {
            return;
        }
        loop {
            let ty = cursor.node();
            if matches!(
                ty.kind(),
                "type_identifier" | "generic_type" | "nested_type_identifier"
            ) {
                let name = strip_type_arguments(&state.node_text(ty));
                state.unresolved_refs.push(UnresolvedRef {
                    from_node_id: from_id.to_string(),
                    reference_name: name,
                    reference_kind: kind,
                    line: ty.start_position().row as u32,
                    column: ty.start_position().column as u32,
                    file_path: state.file_path.clone(),
                });
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }

    /// Extract the import path from an `import_statement`.
    fn extract_import_path(state: &ExtractionState, node: TsNode<'_>) -> Option<String> {
        // The string child contains the module path.
        if let Some(string_node) = find_child_by_kind(node, "string") {
            let text = state.node_text(string_node);
            // Strip quotes.
            let path = text.trim().trim_matches('\'').trim_matches('"').to_string();
            if !path.is_empty() {
                return Some(path);
            }
        }
        None
    }

    /// Recursively find `call_expression` nodes inside a node and create
    /// unresolved Calls references.
    /// Type name of the nearest enclosing class (for `this` receivers).
    fn enclosing_class_type(state: &ExtractionState) -> Option<String> {
        state
            .node_stack
            .iter()
            .rev()
            .find(|(_, id)| id.starts_with("class:"))
            .map(|(name, _)| name.clone())
    }

    /// Normalizes a TS type expression to a bare type name: drops a leading
    /// `:` (annotation), `new`, generics/array/union suffixes, and any
    /// namespace prefix. `: Service<T>` -> `Service`, `ns.Foo[]` -> `Foo`.
    fn normalize_type_name(raw: &str) -> Option<String> {
        let mut s = raw.trim();
        s = s.trim_start_matches(':').trim();
        if let Some(r) = s.strip_prefix("new ") {
            s = r.trim_start();
        }
        if let Some(p) = s.find(['<', '[', '(', '|', '&', ' ', '?']) {
            s = &s[..p];
        }
        let seg = s.rsplit('.').next().unwrap_or(s).trim();
        let first = seg.chars().next()?;
        if !first.is_alphabetic() && first != '_' {
            return None;
        }
        Some(seg.to_string())
    }

    /// Infers a variable's type from its initializer: `new Foo()` -> `Foo`.
    fn infer_value_type(state: &ExtractionState, value: TsNode<'_>) -> Option<String> {
        if value.kind() == "new_expression" {
            let ctor = value
                .child_by_field_name("constructor")
                .unwrap_or_else(|| value.named_child(0).unwrap_or(value));
            return Self::normalize_type_name(&state.node_text(ctor));
        }
        None
    }

    /// Builds a `var-name -> type-name` table from typed parameters, typed/
    /// constructor-initialized `let`/`const` bindings, and `this`.
    fn collect_var_types(
        state: &ExtractionState,
        fn_node: TsNode<'_>,
        self_type: Option<&str>,
    ) -> std::collections::HashMap<String, String> {
        let mut map = std::collections::HashMap::new();
        if let Some(t) = self_type {
            map.insert("this".to_string(), t.to_string());
        }
        if let Some(params) = find_child_by_kind(fn_node, "formal_parameters") {
            let mut cursor = params.walk();
            if cursor.goto_first_child() {
                loop {
                    let p = cursor.node();
                    if matches!(p.kind(), "required_parameter" | "optional_parameter") {
                        if let (Some(pat), Some(ty)) = (
                            p.child_by_field_name("pattern"),
                            p.child_by_field_name("type"),
                        ) {
                            if pat.kind() == "identifier" {
                                if let Some(tn) = Self::normalize_type_name(&state.node_text(ty)) {
                                    map.insert(state.node_text(pat), tn);
                                }
                            }
                        }
                    }
                    if !cursor.goto_next_sibling() {
                        break;
                    }
                }
            }
        }
        if let Some(body) = find_child_by_kind(fn_node, "statement_block") {
            Self::collect_let_types(state, body, &mut map);
        }
        map
    }

    /// Records the enclosing class's field types under `this.<field>` keys.
    ///
    /// Without this, `this.statusBar.dispose()` had no type to resolve against:
    /// `collect_var_types` tracked bare `this`, typed parameters and typed
    /// bindings, but never a field. The call fell through to the bare-name
    /// fallback, where two classes both defining `dispose` are indistinguishable
    /// and the winner was whichever the file scan reached first (#378, #412).
    ///
    /// The type is right there in the source. Both shapes are read: an
    /// annotation (`private worker: Beta`, the constructor-injection shape) and
    /// an initializer (`private statusBar = new StatusBar()`). An annotation
    /// wins when both are present, since it is the declared intent.
    fn collect_field_types(
        state: &ExtractionState,
        class_body: TsNode<'_>,
        map: &mut std::collections::HashMap<String, String>,
    ) {
        let mut cursor = class_body.walk();
        if !cursor.goto_first_child() {
            return;
        }
        loop {
            let member = cursor.node();
            // A constructor parameter property (`constructor(private worker:
            // Beta) {}`) declares a field, but the declaration sits in the
            // parameter list rather than the class body, so the member scan
            // below never sees it. This is the standard dependency-injection
            // form, and the one most likely to appear in code where a call on
            // `this.<field>` needs resolving (#414).
            if member.kind() == "method_definition"
                && member
                    .child_by_field_name("name")
                    .is_some_and(|n| state.node_text(n) == "constructor")
            {
                Self::collect_constructor_param_properties(state, member, map);
            }
            if matches!(
                member.kind(),
                "public_field_definition" | "property_signature" | "field_definition"
            ) {
                if let Some(name) = member.child_by_field_name("name") {
                    let ty = member
                        .child_by_field_name("type")
                        .and_then(|t| Self::normalize_type_name(&state.node_text(t)))
                        .or_else(|| {
                            member
                                .child_by_field_name("value")
                                .and_then(|v| Self::infer_value_type(state, v))
                        });
                    if let Some(ty) = ty {
                        map.insert(format!("this.{}", state.node_text(name)), ty);
                    }
                }
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }

    /// Records field types declared as constructor parameter properties.
    ///
    /// TypeScript treats `constructor(private readonly worker: Beta) {}` as
    /// both a parameter and a field declaration. The grammar marks the
    /// accessibility modifier on the parameter, which is what distinguishes a
    /// property from an ordinary constructor argument — an unmodified
    /// parameter is local to the constructor and must not become a field.
    fn collect_constructor_param_properties(
        state: &ExtractionState,
        ctor: TsNode<'_>,
        map: &mut std::collections::HashMap<String, String>,
    ) {
        let Some(params) = find_child_by_kind(ctor, "formal_parameters") else {
            return;
        };
        let mut cursor = params.walk();
        if !cursor.goto_first_child() {
            return;
        }
        loop {
            let param = cursor.node();
            let is_property = param.kind() == "required_parameter"
                && (find_child_by_kind(param, "accessibility_modifier").is_some()
                    || find_child_by_kind(param, "override_modifier").is_some()
                    || param
                        .children(&mut param.walk())
                        .any(|c| c.kind() == "readonly"));
            if is_property {
                if let (Some(pat), Some(ty)) = (
                    param.child_by_field_name("pattern"),
                    param.child_by_field_name("type"),
                ) {
                    if pat.kind() == "identifier" {
                        if let Some(tn) = Self::normalize_type_name(&state.node_text(ty)) {
                            map.insert(format!("this.{}", state.node_text(pat)), tn);
                        }
                    }
                }
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }

    /// Recursively records `variable_declarator` types, skipping nested
    /// function scopes.
    fn collect_let_types(
        state: &ExtractionState,
        node: TsNode<'_>,
        map: &mut std::collections::HashMap<String, String>,
    ) {
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                let c = cursor.node();
                if c.kind() == "variable_declarator" {
                    if let Some(name) = c.child_by_field_name("name") {
                        if name.kind() == "identifier" {
                            let ty = c
                                .child_by_field_name("type")
                                .and_then(|t| Self::normalize_type_name(&state.node_text(t)))
                                .or_else(|| {
                                    c.child_by_field_name("value")
                                        .and_then(|v| Self::infer_value_type(state, v))
                                });
                            if let Some(t) = ty {
                                map.insert(state.node_text(name), t);
                            }
                        }
                    }
                }
                if !matches!(
                    c.kind(),
                    "arrow_function" | "function" | "function_declaration" | "method_definition"
                ) {
                    Self::collect_let_types(state, c, map);
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Emits a precise `Type::method` Calls ref for `recv.method(...)` whose
    /// receiver type is known, so the resolver binds to the right class method.
    fn emit_typed_method_calls(
        state: &mut ExtractionState,
        node: TsNode<'_>,
        fn_node_id: &str,
        var_types: &std::collections::HashMap<String, String>,
    ) {
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                if child.kind() == "call_expression" {
                    if let Some(func) = child.child_by_field_name("function") {
                        if func.kind() == "member_expression" {
                            if let (Some(obj), Some(prop)) = (
                                func.child_by_field_name("object"),
                                func.child_by_field_name("property"),
                            ) {
                                let ty = match obj.kind() {
                                    "this" => var_types.get("this").cloned(),
                                    "identifier" => var_types.get(&state.node_text(obj)).cloned(),
                                    // `this.<field>.method()` — the object is
                                    // itself a member expression. Looked up
                                    // under the `this.<field>` key recorded by
                                    // `collect_field_types` (#412).
                                    "member_expression" => obj
                                        .child_by_field_name("object")
                                        .filter(|inner| inner.kind() == "this")
                                        .and_then(|_| obj.child_by_field_name("property"))
                                        .and_then(|field| {
                                            var_types
                                                .get(&format!("this.{}", state.node_text(field)))
                                                .cloned()
                                        }),
                                    _ => None,
                                };
                                if let Some(ty) = ty {
                                    let method = state.node_text(prop);
                                    state.unresolved_refs.push(UnresolvedRef {
                                        from_node_id: fn_node_id.to_string(),
                                        reference_name: format!("{ty}::{method}"),
                                        reference_kind: EdgeKind::Calls,
                                        line: child.start_position().row as u32,
                                        column: child.start_position().column as u32,
                                        file_path: state.file_path.clone(),
                                    });
                                }
                            }
                        }
                    }
                }
                // Recurse into arrow callbacks too (#209): they have no graph
                // node of their own, and `this` is lexically inherited there.
                if !matches!(child.kind(), "function_declaration" | "method_definition") {
                    Self::emit_typed_method_calls(state, child, fn_node_id, var_types);
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Receiver-type-aware method-call extraction (#141): mirrors the Rust
    /// pass. Builds the local var->type table and emits `Type::method` refs.
    fn extract_receiver_typed_calls(
        state: &mut ExtractionState,
        fn_node: TsNode<'_>,
        body: TsNode<'_>,
        fn_node_id: &str,
    ) {
        let self_type = Self::enclosing_class_type(state);
        let mut var_types = Self::collect_var_types(state, fn_node, self_type.as_deref());
        // Field types of the class this method belongs to, so a call through
        // `this.<field>` resolves precisely instead of falling through to the
        // bare-name fallback (#412). The method's parent in the tree is the
        // class body when there is one; a free function has none.
        if let Some(class_body) = fn_node.parent().filter(|p| p.kind() == "class_body") {
            Self::collect_field_types(state, class_body, &mut var_types);
        }
        Self::emit_typed_method_calls(state, body, fn_node_id, &var_types);
    }

    fn extract_call_sites(state: &mut ExtractionState, node: TsNode<'_>, fn_node_id: &str) {
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                let child = cursor.node();
                match child.kind() {
                    "call_expression" => {
                        // Test-wrapper calls (describe/it/...) become their own
                        // graph nodes; their inner calls are attributed there.
                        if !Self::maybe_visit_test_call(state, child) {
                            // Get the callee name.
                            let callee = child.named_child(0);
                            if let Some(callee) = callee {
                                let callee_name = state.node_text(callee);
                                state.unresolved_refs.push(UnresolvedRef {
                                    from_node_id: fn_node_id.to_string(),
                                    reference_name: callee_name,
                                    reference_kind: EdgeKind::Calls,
                                    line: child.start_position().row as u32,
                                    column: child.start_position().column as u32,
                                    file_path: state.file_path.clone(),
                                });
                            }
                            // Recurse: arguments may hold nested calls, arrow
                            // callbacks (#209), or JSX.
                            Self::extract_call_sites(state, child, fn_node_id);
                        }
                    }
                    // A JSX render is a dependency on the component (#210).
                    "jsx_opening_element" | "jsx_self_closing_element" => {
                        Self::extract_jsx_component_ref(state, child, fn_node_id);
                        Self::extract_call_sites(state, child, fn_node_id);
                    }
                    _ => {
                        // Recurse everywhere, including nested arrow/function
                        // bodies (#209): locally-defined callbacks have no graph
                        // node of their own, so their calls belong to the
                        // enclosing named function.
                        Self::extract_call_sites(state, child, fn_node_id);
                    }
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// Emits a Calls ref from the enclosing function to a JSX component when
    /// the element name is capitalized (lowercase tags are intrinsic HTML).
    fn extract_jsx_component_ref(
        state: &mut ExtractionState,
        element: TsNode<'_>,
        fn_node_id: &str,
    ) {
        let Some(name_node) = element.child_by_field_name("name") else {
            return;
        };
        let raw = state.node_text(name_node);
        // For `Ns.Component` take the last member segment.
        let name = raw.rsplit('.').next().unwrap_or(&raw).trim().to_string();
        if !name.chars().next().is_some_and(char::is_uppercase) {
            return;
        }
        state.unresolved_refs.push(UnresolvedRef {
            from_node_id: fn_node_id.to_string(),
            reference_name: name,
            reference_kind: EdgeKind::Calls,
            line: element.start_position().row as u32,
            column: element.start_position().column as u32,
            file_path: state.file_path.clone(),
        });
    }

    /// Test-framework wrapper callees whose callbacks define test scopes.
    const TEST_WRAPPERS: &'static [&'static str] = &["describe", "it", "test", "suite"];

    /// If `call` is a `describe`/`it`/`test`/`suite` invocation, creates a
    /// Function node for the test scope and attributes calls inside its
    /// callback to that node (#211). Returns true when handled.
    fn maybe_visit_test_call(state: &mut ExtractionState, call: TsNode<'_>) -> bool {
        let Some(func) = call.child_by_field_name("function") else {
            return false;
        };
        // `it.each(...)`, `describe.skip` → base identifier before the dot.
        let callee_text = state.node_text(func);
        let base = callee_text.split('.').next().unwrap_or("").trim();
        if !Self::TEST_WRAPPERS.contains(&base) {
            return false;
        }
        let Some(args) = call.child_by_field_name("arguments") else {
            return false;
        };
        // Require a function/arrow callback argument, otherwise this is just
        // an ordinary call that happens to share a name.
        let mut callback = None;
        let mut title = None;
        let mut cursor = args.walk();
        if cursor.goto_first_child() {
            loop {
                let a = cursor.node();
                match a.kind() {
                    "string" | "template_string" if title.is_none() => {
                        let t = state.node_text(a);
                        title = Some(
                            t.trim_matches(|c| c == '\'' || c == '"' || c == '`')
                                .to_string(),
                        );
                    }
                    "arrow_function" | "function" | "function_expression" if callback.is_none() => {
                        callback = Some(a);
                    }
                    _ => {}
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
        let Some(callback) = callback else {
            return false;
        };

        let name = format!(
            "{} {}",
            base,
            title.unwrap_or_else(|| "<anonymous>".to_string())
        );
        let start_line = call.start_position().row as u32;
        let id = generate_node_id(&state.file_path, &NodeKind::Function, &name, start_line);
        let qualified_name = format!("{}::{}", state.qualified_prefix(), name);
        let metrics = count_complexity(callback, &TYPESCRIPT_COMPLEXITY, &state.source);
        let graph_node = Node {
            id: id.clone(),
            kind: NodeKind::Function,
            name: name.clone(),
            qualified_name,
            file_path: state.file_path.clone(),
            start_line,
            attrs_start_line: start_line,
            end_line: call.end_position().row as u32,
            start_column: call.start_position().column as u32,
            end_column: call.end_position().column as u32,
            signature: Some(format!(
                "{callee_text}(\"{}\", ...)",
                name[base.len()..].trim_start()
            )),
            docstring: None,
            visibility: Visibility::Private,
            is_async: Self::has_child_kind(callback, "async"),
            branches: metrics.branches,
            loops: metrics.loops,
            returns: metrics.returns,
            max_nesting: metrics.max_nesting,
            unsafe_blocks: metrics.unsafe_blocks,
            unchecked_calls: metrics.unchecked_calls,
            assertions: metrics.assertions,
            cognitive_complexity: metrics.cognitive_complexity,
            distinct_operators: metrics.distinct_operators,
            distinct_operands: metrics.distinct_operands,
            total_operators: metrics.total_operators,
            total_operands: metrics.total_operands,
            updated_at: state.timestamp,
            parent_id: None,
        };
        state.nodes.push(graph_node);
        if let Some(parent_id) = state.parent_node_id() {
            state.edges.push(Edge {
                source: parent_id.to_string(),
                target: id.clone(),
                kind: EdgeKind::Contains,
                line: Some(start_line),
                resolved_by: None,
            });
        }

        let body = callback.child_by_field_name("body").unwrap_or(callback);
        state.node_stack.push((name, id.clone()));
        Self::extract_call_sites(state, body, &id);
        state.node_stack.pop();
        true
    }

    /// Extract type references from parameter annotations and return type.
    ///
    /// In tree-sitter-typescript, type annotations appear as `type_annotation`
    /// children on parameter nodes and on the function itself (return type).
    /// Each `type_identifier` inside creates a "uses" unresolved ref.
    fn extract_type_refs(state: &mut ExtractionState, node: TsNode<'_>, fn_node_id: &str) {
        let mut cursor = node.walk();
        if !cursor.goto_first_child() {
            return;
        }
        loop {
            let child = cursor.node();
            match child.kind() {
                // Parameter nodes contain type_annotation children; also the return type annotation
                "required_parameter" | "optional_parameter" | "rest_parameter"
                | "type_annotation" => {
                    Self::collect_type_identifiers(state, child, fn_node_id);
                }
                // Formal parameters container
                "formal_parameters" => {
                    Self::extract_type_refs(state, child, fn_node_id);
                }
                _ => {}
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }

    /// Recursively collect `type_identifier` nodes and emit "uses" refs.
    fn collect_type_identifiers(state: &mut ExtractionState, node: TsNode<'_>, fn_node_id: &str) {
        let mut cursor = node.walk();
        if !cursor.goto_first_child() {
            return;
        }
        loop {
            let child = cursor.node();
            if child.kind() == "type_identifier" {
                let type_name = state.node_text(child);
                // Skip built-in types
                if !matches!(
                    type_name.as_str(),
                    "string"
                        | "number"
                        | "boolean"
                        | "void"
                        | "null"
                        | "undefined"
                        | "any"
                        | "never"
                        | "unknown"
                        | "object"
                        | "symbol"
                        | "bigint"
                ) {
                    state.unresolved_refs.push(UnresolvedRef {
                        from_node_id: fn_node_id.to_string(),
                        reference_name: type_name,
                        reference_kind: EdgeKind::Uses,
                        line: child.start_position().row as u32,
                        column: child.start_position().column as u32,
                        file_path: state.file_path.clone(),
                    });
                }
            } else {
                Self::collect_type_identifiers(state, child, fn_node_id);
            }
            if !cursor.goto_next_sibling() {
                break;
            }
        }
    }

    /// Extract the function/method signature (everything up to the body `{`).
    fn extract_signature(state: &ExtractionState, node: TsNode<'_>) -> String {
        // Cut at the body node's start, not at the first `{`: destructured
        // parameters like `({ label, value }: Props)` contain braces (#205).
        let body_start = node
            .child_by_field_name("body")
            .map_or_else(|| node.end_byte(), |b| b.start_byte());
        let start = node.start_byte();
        std::str::from_utf8(&state.source[start..body_start])
            .unwrap_or("<invalid utf8>")
            .trim()
            .to_string()
    }

    /// Extract the signature for an arrow function from its `variable_declarator`.
    fn extract_arrow_signature(state: &ExtractionState, declarator: TsNode<'_>) -> String {
        // Everything up to the arrow body's start byte; a textual `=>` search
        // would mis-split when parameter defaults contain arrows (#205).
        if let Some(arrow) = find_child_by_kind(declarator, "arrow_function") {
            if let Some(body) = arrow.child_by_field_name("body") {
                let start = declarator.start_byte();
                return std::str::from_utf8(&state.source[start..body.start_byte()])
                    .unwrap_or("<invalid utf8>")
                    .trim()
                    .to_string();
            }
        }
        state.node_text(declarator).trim().to_string()
    }

    /// Extract `JSDoc` docstrings from preceding comment nodes.
    /// Only picks up `/** ... */` style comments (`JSDoc`).
    fn extract_jsdoc(state: &ExtractionState, node: TsNode<'_>) -> Option<String> {
        // In TS, we also need to check the parent if this is inside an export_statement.
        let mut target = node;
        if let Some(parent) = node.parent() {
            if parent.kind() == "export_statement" {
                target = parent;
            }
        }

        let current = target.prev_named_sibling();
        if let Some(sibling) = current {
            if sibling.kind() == "comment" {
                let text = state.node_text(sibling);
                if text.starts_with("/**") {
                    return Some(Self::clean_jsdoc(&text));
                }
            }
        }
        None
    }

    /// Clean `JSDoc` comment markers.
    fn clean_jsdoc(comment: &str) -> String {
        let trimmed = comment.trim();
        if trimmed.starts_with("/**") && trimmed.ends_with("*/") {
            let inner = &trimmed[3..trimmed.len() - 2];
            inner
                .lines()
                .map(|line| {
                    let l = line.trim();
                    l.strip_prefix("* ")
                        .or_else(|| l.strip_prefix('*'))
                        .unwrap_or(l)
                })
                .collect::<Vec<_>>()
                .join("\n")
                .trim()
                .to_string()
        } else {
            trimmed.to_string()
        }
    }

    /// Extract TypeScript accessibility modifier (public/private/protected).
    fn extract_ts_accessibility(state: &ExtractionState, node: TsNode<'_>) -> Visibility {
        if let Some(modifier) = find_child_by_kind(node, "accessibility_modifier") {
            let text = state.node_text(modifier);
            match text.as_str() {
                "private" => Visibility::Private,
                "protected" => Visibility::PubSuper,
                _ => Visibility::Pub,
            }
        } else {
            // In TypeScript, class members without explicit modifier are public by default.
            Visibility::Pub
        }
    }

    /// Check if a node has a direct child of a given kind.
    fn has_child_kind(node: TsNode<'_>, kind: &str) -> bool {
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                if cursor.node().kind() == kind {
                    return true;
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
        false
    }

    /// Build the final `ExtractionResult` from the accumulated state.
    fn build_result(state: ExtractionState, start: Instant) -> ExtractionResult {
        ExtractionResult {
            nodes: state.nodes,
            edges: state.edges,
            unresolved_refs: state.unresolved_refs,
            errors: state.errors,
            duration_ms: start.elapsed().as_millis() as u64,
        }
    }
}

impl crate::extraction::LanguageExtractor for TypeScriptExtractor {
    fn extensions(&self) -> &[&str] {
        &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"]
    }

    fn language_name(&self) -> &'static str {
        "TypeScript"
    }

    fn extract(&self, file_path: &str, source: &str) -> ExtractionResult {
        TypeScriptExtractor::extract_typescript(file_path, source)
    }
}
