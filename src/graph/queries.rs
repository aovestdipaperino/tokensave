// Rust guideline compliant 2025-10-17
use std::collections::{HashMap, HashSet};

use crate::db::Database;
use crate::errors::{Result, TokenSaveError};
use crate::profile::DbOp;
use crate::types::{EdgeKind, Node, NodeKind, Visibility};

/// Godot virtual callbacks that the engine invokes on `Object`, `Node`,
/// `CanvasItem`, `Control`, `Resource` and the physics bodies. A `.gd`
/// method with one of these names has no caller in project code (#598).
const GODOT_ENGINE_VIRTUALS: &[&str] = &[
    "_init",
    "_static_init",
    "_ready",
    "_enter_tree",
    "_exit_tree",
    "_process",
    "_physics_process",
    "_input",
    "_unhandled_input",
    "_unhandled_key_input",
    "_shortcut_input",
    "_gui_input",
    "_notification",
    "_draw",
    "_to_string",
    "_get",
    "_set",
    "_get_property_list",
    "_validate_property",
    "_property_can_revert",
    "_property_get_revert",
    "_get_configuration_warnings",
    "_integrate_forces",
    "_has_point",
    "_get_minimum_size",
    "_make_custom_tooltip",
    "_get_drag_data",
    "_can_drop_data",
    "_drop_data",
    "_structured_text_parser",
    "_setup_local_to_scene",
    "_run",
];

/// Metrics describing the connectivity and structure around a single node.
#[derive(Debug, Clone)]
pub struct NodeMetrics {
    /// Number of incoming edges (all kinds).
    pub incoming_edge_count: usize,
    /// Number of outgoing edges (all kinds).
    pub outgoing_edge_count: usize,
    /// Number of outgoing `Calls` edges (functions this node calls).
    pub call_count: usize,
    /// Number of incoming `Calls` edges (functions that call this node).
    pub caller_count: usize,
    /// Number of outgoing `Contains` edges (direct children).
    pub child_count: usize,
    /// Depth of the node in the containment hierarchy.
    pub depth: usize,
}

/// Provides analytical query operations over the code graph.
pub struct GraphQueryManager<'a> {
    db: &'a Database,
}

fn row_to_node_dead_code(row: &libsql::Row) -> std::result::Result<Node, libsql::Error> {
    let kind_str = get_string_lossy(row, 1)?;
    let vis_str = get_string_lossy(row, 11)?;
    let is_async_int = row.get::<i64>(12)?;
    let start_line = row.get::<u32>(5)?;
    // Pre-v7 rows lack attrs_start_line; fall back to start_line. The dead-code
    // SELECT below does not include the new column, so attempts to read at 21
    // will always error here — keep the fallback path explicit.
    let attrs_raw = row.get::<u32>(21).unwrap_or(0);
    let attrs_start_line = if attrs_raw == 0 {
        start_line
    } else {
        attrs_raw
    };

    Ok(Node {
        id: get_string_lossy(row, 0)?,
        kind: kind_str.parse::<NodeKind>().unwrap_or(NodeKind::Function),
        name: get_string_lossy(row, 2)?,
        qualified_name: get_string_lossy(row, 3)?,
        file_path: get_string_lossy(row, 4)?,
        start_line,
        attrs_start_line,
        end_line: row.get::<u32>(6)?,
        start_column: row.get::<u32>(7)?,
        end_column: row.get::<u32>(8)?,
        signature: get_opt_string_lossy(row, 10)?,
        docstring: get_opt_string_lossy(row, 9)?,
        visibility: vis_str.parse::<Visibility>().unwrap_or_default(),
        is_async: is_async_int != 0,
        branches: row.get::<u32>(13)?,
        loops: row.get::<u32>(14)?,
        returns: row.get::<u32>(15)?,
        max_nesting: row.get::<u32>(16)?,
        unsafe_blocks: row.get::<u32>(17)?,
        unchecked_calls: row.get::<u32>(18)?,
        assertions: row.get::<u32>(19)?,
        // The dead-code SELECT does not request the issue #150 health columns;
        // they are irrelevant to dead-code analysis, so default them to 0.
        cognitive_complexity: 0,
        distinct_operators: 0,
        distinct_operands: 0,
        total_operators: 0,
        total_operands: 0,
        updated_at: row.get::<u64>(20)?,
        parent_id: None,
    })
}

fn get_string_lossy(row: &libsql::Row, idx: i32) -> std::result::Result<String, libsql::Error> {
    let val = row.get::<libsql::Value>(idx)?;
    match val {
        libsql::Value::Text(s) => Ok(s),
        libsql::Value::Blob(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        libsql::Value::Null => Ok(String::new()),
        libsql::Value::Integer(i) => Ok(i.to_string()),
        libsql::Value::Real(f) => Ok(f.to_string()),
    }
}

fn get_opt_string_lossy(
    row: &libsql::Row,
    idx: i32,
) -> std::result::Result<Option<String>, libsql::Error> {
    let val = row.get::<libsql::Value>(idx)?;
    match val {
        libsql::Value::Text(s) => Ok(Some(s)),
        libsql::Value::Blob(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        libsql::Value::Null => Ok(None),
        libsql::Value::Integer(i) => Ok(Some(i.to_string())),
        libsql::Value::Real(f) => Ok(Some(f.to_string())),
    }
}

impl<'a> GraphQueryManager<'a> {
    /// Creates a new `GraphQueryManager` backed by the given database.
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    /// Finds nodes with zero incoming edges, indicating potentially dead code.
    ///
    /// Excludes:
    /// - Nodes named `"main"` (program entry points).
    /// - Nodes named `"_bind_methods"` (godot-cpp `GDExtension` binding
    ///   callbacks). This method is invoked by the Godot engine's `ClassDB`
    ///   registration machinery, never by indexed code, so it carries no
    ///   incoming edge and was misreported as dead (issue #269). It is an
    ///   engine-contract name, exempted like other entry points.
    /// - Nodes whose name starts with `"test"` (likely test functions).
    /// - Nodes annotated with a test-marker attribute — `#[test]`,
    ///   `#[tokio::test]`, `#[async_std::test]`, `#[wasm_bindgen_test]`, etc.
    ///   The libtest harness is the implicit caller of these and never shows
    ///   up as a graph edge, so without this filter most Rust tests with
    ///   non-`test*` names get misreported as dead.
    /// - By default, `pub` items (they may be part of a public API). Pass
    ///   `include_public=true` to drop this exclusion — useful when
    ///   auditing a workspace where most items are `pub` but only a subset
    ///   actually have callers in the indexed scope. Without the flag,
    ///   `pub`-heavy codebases were reporting 0 dead symbols.
    ///
    /// If `kinds` is non-empty, only nodes of the specified kinds are checked.
    pub async fn find_dead_code(
        &self,
        kinds: &[NodeKind],
        include_public: bool,
        include_trait_impls: bool,
    ) -> Result<Vec<Node>> {
        let kind_filter = if kinds.is_empty() {
            String::new()
        } else {
            let kind_strs: Vec<String> =
                kinds.iter().map(|k| format!("'{}'", k.as_str())).collect();
            format!(" AND kind IN ({})", kind_strs.join(", "))
        };
        let visibility_filter = if include_public {
            ""
        } else {
            " AND visibility != 'public'"
        };

        // Trait-impl methods (Rust `impl Trait for Type` blocks) are reached
        // implicitly by the compiler — `Display::fmt` via `{}`, `Deref::deref`
        // via auto-deref, `Drop::drop` via drop glue, `From::from` via `?`/
        // `.into()` — so they carry no explicit incoming `calls` edge. They
        // also can't be written `pub` in Rust, so they're stored as `private`
        // and the visibility filter above never excludes them. The result is
        // a flood of false positives (issue #137). Exclude any method whose
        // parent is an `Impl`-kind node that is a *trait* impl (vs an inherent
        // `impl Type` block, whose un-called methods are genuine dead code).
        //
        // We detect a trait impl two ways, OR'd together:
        //   1) the impl node's signature contains ` for ` — i.e. the header is
        //      `impl <Trait> for <Type>`. This is the PRIMARY signal and the
        //      only one that works for the common case, because…
        //   2) …the impl node bears an outgoing `implements` edge. This edge
        //      only materializes when the trait resolves to an indexed node,
        //      which it does NOT for stdlib/external traits (`Display`, `Drop`,
        //      `Deref`, `From`, `AsRef`, …) — precisely the traits in the bug
        //      report. So the edge alone misses almost every real case (mex has
        //      zero `implements` edges); the signature scan is what carries the
        //      fix. The edge is kept as a fallback for multi-line impl headers
        //      where `extract_first_line` truncates before the ` for `.
        //
        // Inherent-impl signatures (`impl Type`) and ObjC `@implementation Foo`
        // blocks contain no ` for `, so they are untouched — inherent dead
        // methods are still reported. Class-based languages attach `implements`
        // to the `Class` node (not an `impl`) and store interface methods
        // `public`, so the visibility filter already covers them. The guarding
        // `parent_id IS NULL OR` is required: `NULL NOT IN (...)` is NULL, not
        // true, which would silently drop every top-level function.
        let trait_impl_filter = if include_trait_impls {
            ""
        } else {
            " AND (parent_id IS NULL OR parent_id NOT IN (
                 SELECT p.id FROM nodes p
                 WHERE p.kind = 'impl'
                   AND (p.signature LIKE '% for %'
                        OR p.id IN (SELECT source FROM edges WHERE kind = 'implements'))
             ))
             AND NOT (file_path LIKE '%.cs' AND signature LIKE '% override %')"
        };

        // Only true "use sites" count as evidence that a symbol is alive:
        // `calls`, `implements`, `extends`, `type_of`, `returns`, `receives`,
        // `uses`. Bookkeeping edges (`contains`, `annotates`, `derives_macro`)
        // are emitted by the extractor even for unused code — every Rust
        // function tagged `#[inline]`, every `#[derive(Debug)]` on an unused
        // struct, every annotation_usage adds an incoming edge that is NOT a
        // real reference. Previously we excluded only `contains`, so any
        // attribute on an otherwise-unused function masked it from
        // dead-code detection — which is why the sonium run reported zero
        // dead functions across 5,715. The narrower allowlist below restores
        // the intended semantics: "no real caller / referencer = dead".
        // Test-marker exclusion uses a two-step "resolve + filter in SQL":
        //   1) `collect_test_marker_ids` runs the leading-wildcard `LIKE`
        //      scan exactly once over `kind = 'annotation_usage'`.
        //   2) The marker ids go to the dead-code SELECT as ONE bound
        //      parameter, a JSON array built with `serde_json`, and the
        //      SELECT drops test-annotated candidates with
        //      `id NOT IN (SELECT target FROM edges WHERE kind = 'annotates'
        //      AND source IN (SELECT value FROM json_each(?)))`.
        //      The subquery is uncorrelated, so SQLite plans it as a
        //      `LIST SUBQUERY`: it walks the JSON array once, probes
        //      `idx_edges_source_kind` per marker, and builds a transient
        //      in-memory index of the targets that each candidate probes.
        //      That is the same shape as the old two-temp-table form,
        //      without writing anything: selected graphs are opened with
        //      `PRAGMA query_only = 1`, and the transient index is not a
        //      database write. A single parameter also avoids SQLite's
        //      bound-parameter limit, so there is no chunking.
        //
        // History — DO NOT regress this:
        // - The pre-4.14.8 form joined `nodes a ON a.id = e2.source` inside
        //   the correlated `NOT EXISTS` and ran the `a.name LIKE '%::test'`
        //   chain per matching edge. Fast on scirs (0.1 s, 76 K
        //   annotation_usage) but timed out on chromium at the 25 s probe
        //   ceiling, cascade-poisoning every subsequent MCP tool call.
        // - 4.14.8's `WITH test_marker_ids AS (...)` CTE attempt was even
        //   worse: SQLite inlined the single-reference CTE, turning every
        //   dead-candidate row into a full annotation_usage scan. Regressed
        //   scirs from 0.1 s to >60 s, reverted in 4.14.9.
        // - 4.14.12's first attempt (single temp table + correlated
        //   `IN (SELECT id FROM temp.test_markers)` inside `NOT EXISTS`)
        //   also failed on chromium: SQLite picked `idx_edges_unique
        //   (source, target, kind)` for the subquery and iterated every
        //   marker as the outer driver for every candidate
        //   (~13K markers × ~134K candidates ≈ 1.7B probes). Timed out.
        // - The next pre-join form (two temp tables, indexed `NOT IN`)
        //   measured 0.75 s on chromium and 0.6 s on scirs. The
        //   wildcard scan ran exactly once per call; the per-row
        //   probe was against a ~15K-row indexed lookup table, not a
        //   correlated subquery the optimiser can re-shape.
        // - The two-temp-table form above wrote `temp.test_markers` and
        //   `temp.test_annotated_targets`, which fails on selected graphs
        //   (opened with `PRAGMA query_only = 1`) and let concurrent
        //   read-only calls on the shared connection drop or refill each
        //   other's tables.
        // - The next form collected the targets into an in-memory `HashSet`
        //   (chunked SELECTs of 500 marker ids) and skipped matching rows
        //   while reading the main query. It was read-only safe but ~11%
        //   slower per call: rows SQL used to filter out (~2,200 of ~2,970
        //   candidates on a 24 K-node project) were read and decoded, then
        //   discarded. Filtering in SQL with `json_each` restores that.
        let marker_ids = self.db.collect_test_marker_ids().await?;
        // Always bind the array, even when empty: `NOT IN` over an empty
        // set is true, so every candidate is kept.
        let marker_ids_json =
            serde_json::to_string(&marker_ids).map_err(|e| TokenSaveError::Database {
                message: format!("failed to encode test marker ids: {e}"),
                operation: "find_dead_code".to_string(),
            })?;
        drop(marker_ids);
        let godot_virtuals = GODOT_ENGINE_VIRTUALS
            .iter()
            .map(|n| format!("'{n}'"))
            .collect::<Vec<_>>()
            .join(", ");

        let sql = format!(
            "SELECT id, kind, name, qualified_name, file_path, start_line, end_line,
                    start_column, end_column, docstring, signature, visibility,
                    is_async, branches, loops, returns, max_nesting, unsafe_blocks,
                    unchecked_calls, assertions, updated_at, attrs_start_line
             FROM nodes
             WHERE kind != 'route'
             AND name != 'main'
             AND name != '_bind_methods'
             AND name NOT LIKE 'test%'
             -- Go package-level `init` is invoked implicitly by the runtime at
             -- package load and can never be called explicitly, so it carries
             -- no incoming `calls` edge — the same reason `main`, `test*`, and
             -- Rust trait-impl methods are exempt. Scoped to `.go` so a callable
             -- function named `init` in another language is still checked (#346).
             AND NOT (name = 'init' AND file_path LIKE '%.go')
             -- Godot engine virtuals (`_ready`, `_process`, ...) are called by the
             -- engine, never by project code, so they have no incoming edge either.
             -- Scoped to `.gd` for the same reason as Go `init` (#598).
             AND NOT (file_path LIKE '%.gd' AND name IN ({godot_virtuals}))
             {visibility_filter}
             {kind_filter}
             {trait_impl_filter}
             AND NOT EXISTS (
                 SELECT 1 FROM edges
                 WHERE target = nodes.id
                 AND kind IN ('calls', 'implements', 'extends', 'type_of', 'returns', 'receives', 'uses')
             )
             AND id NOT IN (
                 SELECT target FROM edges
                 WHERE kind = 'annotates'
                 AND source IN (SELECT value FROM json_each(?1))
             )"
        );

        let mut rows = self
            .db
            .profiled_query(DbOp::FindDeadCode, &sql, libsql::params![marker_ids_json])
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to find dead code: {e}"),
                operation: "find_dead_code".to_string(),
            })?;

        let mut dead = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: "find_dead_code".to_string(),
        })? {
            dead.push(row_to_node_dead_code(&row)?);
        }

        if dead
            .iter()
            .any(|n| crate::resolution::is_gdscript(&n.file_path))
        {
            // Best effort: a failed lookup leaves the overrides reported, and
            // must not fail the whole dead-code query.
            let live = self.gdscript_live_overrides().await.unwrap_or_default();
            if !live.is_empty() {
                dead.retain(|n| !live.contains(&n.id));
            }
        }
        Ok(dead)
    }

    /// `GDScript` methods that override a base-class method which is called or
    /// used (#598).
    ///
    /// A base class calling `_fields()` on `self` resolves to the base
    /// declaration, yet for a subclass instance it is the override that runs.
    /// The override has no edge of its own, and adding a synthetic one would
    /// make `callers`/`callees` claim a call the source does not make, so the
    /// override is exempted here instead. Inheritance comes from resolved
    /// `extends` edges, followed transitively, so a grandchild override of a
    /// called method is live too; an override of a base method nothing
    /// reaches stays dead, like the base method itself.
    async fn gdscript_live_overrides(&self) -> Result<HashSet<String>> {
        let sql = "WITH RECURSIVE ancestry(cls, base) AS (
                 SELECT e.source, e.target FROM edges e
                 WHERE e.kind = 'extends'
                   AND e.source IN (SELECT id FROM nodes
                                    WHERE file_path LIKE '%.gd'
                                      AND kind IN ('class', 'inner_class'))
                 UNION
                 SELECT a.cls, e.target FROM ancestry a
                 JOIN edges e ON e.source = a.base AND e.kind = 'extends'
             )
             SELECT DISTINCT m.id FROM ancestry a
             JOIN nodes m ON m.parent_id = a.cls AND m.kind IN ('function', 'method')
             JOIN nodes b ON b.parent_id = a.base AND b.name = m.name
                         AND b.kind IN ('function', 'method')
             WHERE EXISTS (SELECT 1 FROM edges c
                           WHERE c.target = b.id AND c.kind IN ('calls', 'uses'))";
        let mut rows = self
            .db
            .profiled_query(DbOp::GdscriptLiveOverrides, sql, ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to find live GDScript overrides: {e}"),
                operation: "gdscript_live_overrides".to_string(),
            })?;
        let mut live = HashSet::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: "gdscript_live_overrides".to_string(),
        })? {
            live.insert(row.get::<String>(0).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read override id: {e}"),
                operation: "gdscript_live_overrides".to_string(),
            })?);
        }
        Ok(live)
    }

    /// Computes metrics for a single node describing its graph connectivity.
    pub async fn get_node_metrics(&self, node_id: &str) -> Result<NodeMetrics> {
        let incoming = self.db.get_incoming_edges(node_id, &[]).await?;
        let outgoing = self.db.get_outgoing_edges(node_id, &[]).await?;

        let caller_count = incoming
            .iter()
            .filter(|e| e.kind == EdgeKind::Calls)
            .count();
        let call_count = outgoing
            .iter()
            .filter(|e| e.kind == EdgeKind::Calls)
            .count();
        // Children come from parent_id after v9, not from Contains edges.
        let child_count = self.db.get_children_of(node_id).await?.len();

        // Compute depth by walking up the containment hierarchy.
        let depth = self.compute_depth(node_id).await?;

        Ok(NodeMetrics {
            incoming_edge_count: incoming.len(),
            outgoing_edge_count: outgoing.len(),
            call_count,
            caller_count,
            child_count,
            depth,
        })
    }

    /// Gets the file paths that the given file depends on.
    ///
    /// Examines outgoing `Uses` and `Calls` edges from all nodes in the
    /// specified file. Returns the deduplicated set of target file paths,
    /// excluding the source file itself.
    pub async fn get_file_dependencies(&self, file_path: &str) -> Result<Vec<String>> {
        let nodes = self.db.get_nodes_by_file(file_path).await?;
        if nodes.is_empty() {
            return Ok(Vec::new());
        }

        let node_ids: Vec<String> = nodes.iter().map(|n| n.id.clone()).collect();
        let placeholders: Vec<String> = (1..=node_ids.len()).map(|i| format!("?{i}")).collect();
        let kind_filter = "('uses', 'calls')";

        let sql = format!(
            "SELECT DISTINCT e.target FROM edges e \
             WHERE e.source IN ({}) AND e.kind IN {kind_filter}",
            placeholders.join(", ")
        );

        let param_values: Vec<libsql::Value> = node_ids
            .iter()
            .map(|id| libsql::Value::Text(id.clone()))
            .collect();

        let mut rows = self
            .db
            .profiled_query(
                DbOp::GetFileDependencies,
                &sql,
                libsql::params_from_iter(param_values),
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query file dependencies: {e}"),
                operation: "get_file_dependencies".to_string(),
            })?;

        let mut target_ids: Vec<String> = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read target id: {e}"),
            operation: "get_file_dependencies".to_string(),
        })? {
            if let Ok(id) = row.get::<String>(0) {
                target_ids.push(id);
            }
        }

        if target_ids.is_empty() {
            return Ok(Vec::new());
        }

        let target_nodes = self.db.get_nodes_by_ids(&target_ids).await?;
        let dep_files: HashSet<String> = target_nodes
            .into_iter()
            .filter(|n| n.file_path != file_path)
            .map(|n| n.file_path)
            .collect();

        let mut result: Vec<String> = dep_files.into_iter().collect();
        result.sort();
        Ok(result)
    }

    /// Gets the file paths that depend on the given file.
    ///
    /// Examines incoming `Uses` and `Calls` edges to all nodes in the
    /// specified file. Returns the deduplicated set of source file paths,
    /// excluding the target file itself.
    pub async fn get_file_dependents(&self, file_path: &str) -> Result<Vec<String>> {
        let nodes = self.db.get_nodes_by_file(file_path).await?;
        if nodes.is_empty() {
            return Ok(Vec::new());
        }

        let node_ids: Vec<String> = nodes.iter().map(|n| n.id.clone()).collect();
        let placeholders: Vec<String> = (1..=node_ids.len()).map(|i| format!("?{i}")).collect();
        let kind_filter = "('uses', 'calls')";

        let sql = format!(
            "SELECT DISTINCT e.source FROM edges e \
             WHERE e.target IN ({}) AND e.kind IN {kind_filter}",
            placeholders.join(", ")
        );

        let param_values: Vec<libsql::Value> = node_ids
            .iter()
            .map(|id| libsql::Value::Text(id.clone()))
            .collect();

        let mut rows = self
            .db
            .profiled_query(
                DbOp::GetFileDependents,
                &sql,
                libsql::params_from_iter(param_values),
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query file dependents: {e}"),
                operation: "get_file_dependents".to_string(),
            })?;

        let mut source_ids: Vec<String> = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read source id: {e}"),
            operation: "get_file_dependents".to_string(),
        })? {
            if let Ok(id) = row.get::<String>(0) {
                source_ids.push(id);
            }
        }

        if source_ids.is_empty() {
            return Ok(Vec::new());
        }

        let source_nodes = self.db.get_nodes_by_ids(&source_ids).await?;
        let dependent_files: HashSet<String> = source_nodes
            .into_iter()
            .filter(|n| n.file_path != file_path)
            .map(|n| n.file_path)
            .collect();

        let mut result: Vec<String> = dependent_files.into_iter().collect();
        result.sort();
        Ok(result)
    }

    /// Detects circular dependencies at the file level.
    ///
    /// Builds a file-level dependency graph and groups files into
    /// strongly-connected components via Tarjan's algorithm. Returns one
    /// component per mutually-recursive group of files; trivial
    /// single-file components without self-loops are filtered out (they
    /// aren't cycles). Replaces the prior walk-enumeration approach that
    /// reported 73 overlapping "cycles" on real codebases — each just a
    /// different DFS path through the same component.
    pub async fn find_circular_dependencies(&self) -> Result<Vec<Vec<String>>> {
        let all_files = self.db.get_all_files().await?;
        let mut adj: HashMap<String, HashSet<String>> = HashMap::new();
        for file in &all_files {
            let deps = self.get_file_dependencies(&file.path).await?;
            adj.insert(file.path.clone(), deps.into_iter().collect());
        }

        let sccs = super::scc::tarjan_scc(&adj);
        let mut cycles: Vec<Vec<String>> = sccs
            .into_iter()
            .filter(|s| super::scc::is_cyclic_scc(s, &adj))
            .collect();
        // Within each cycle, sort file paths so the output is stable
        // across runs (Tarjan's stack order is implementation-dependent).
        for cycle in &mut cycles {
            cycle.sort_unstable();
        }
        Ok(cycles)
    }

    /// Builds a file-level directed adjacency map from the code graph.
    ///
    /// For each file, collects the files it depends on via `calls` and
    /// `uses` (imports) edges. Self-edges are excluded. `implements` and
    /// `extends` are intentionally **not** followed: the Rust resolver
    /// fuzzy-binds `impl Debug for T` and similar to whatever node happens
    /// to share the trait's short name, which on real codebases produces
    /// long chains of spurious file-to-file dependencies (one bug report
    /// hit 19 levels through a chain of unrelated files terminating in a
    /// foreign crate's `lib.rs`).
    ///
    /// When `path_prefix` is `Some`, only files under that prefix are included
    /// (both as sources and targets).
    pub async fn build_file_adjacency(
        &self,
        path_prefix: Option<&str>,
    ) -> Result<HashMap<String, HashSet<String>>> {
        let sql = "SELECT DISTINCT n1.file_path AS src_file, n2.file_path AS tgt_file \
                   FROM edges e \
                   JOIN nodes n1 ON e.source = n1.id \
                   JOIN nodes n2 ON e.target = n2.id \
                   WHERE e.kind IN ('calls', 'uses') \
                   AND n1.file_path != n2.file_path";

        let mut rows = self
            .db
            .profiled_query(DbOp::BuildFileAdjacency, sql, ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query file adjacency: {e}"),
                operation: "build_file_adjacency".to_string(),
            })?;

        // Normalise the prefix once: ensure it ends with '/'.
        let prefix: Option<String> = path_prefix.map(|p| {
            if p.ends_with('/') {
                p.to_string()
            } else {
                format!("{p}/")
            }
        });

        let mut adj: HashMap<String, HashSet<String>> = HashMap::new();

        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read adjacency row: {e}"),
            operation: "build_file_adjacency".to_string(),
        })? {
            let src: String = row.get(0).unwrap_or_default();
            let tgt: String = row.get(1).unwrap_or_default();

            if let Some(ref pfx) = prefix {
                if !src.starts_with(pfx.as_str()) || !tgt.starts_with(pfx.as_str()) {
                    continue;
                }
            }

            adj.entry(src).or_default().insert(tgt);
        }

        // Ensure every known file appears as a key (even leaf nodes with no deps).
        let all_files = self.db.get_all_files().await?;
        for file in all_files {
            if let Some(ref pfx) = prefix {
                if !file.path.starts_with(pfx.as_str()) {
                    continue;
                }
            }
            adj.entry(file.path).or_default();
        }

        Ok(adj)
    }

    // -----------------------------------------------------------------------
    // Private helpers
    // -----------------------------------------------------------------------

    /// Computes the depth of a node in the containment hierarchy by walking
    /// up incoming `Contains` edges.
    async fn compute_depth(&self, node_id: &str) -> Result<usize> {
        const MAX_DEPTH: usize = 100;
        let mut depth: usize = 0;
        let mut current_id = node_id.to_string();
        let mut visited: HashSet<String> = HashSet::new();

        while depth < MAX_DEPTH {
            if visited.contains(&current_id) {
                break;
            }
            visited.insert(current_id.clone());

            // parent_id is the v9 truth for containment.
            let Some(node) = self.db.get_node_by_id(&current_id).await? else {
                break;
            };
            match node.parent_id {
                Some(parent) => {
                    current_id = parent;
                    depth += 1;
                }
                None => break,
            }
        }

        Ok(depth)
    }
}
