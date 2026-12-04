//! Edge queries and graph-edge lookups.
use super::*;
use crate::profile::DbOp;

/// Allowed container node kinds for `get_god_classes` and `tokensave_god_class` filtering.
const DEFAULT_GOD_CLASS_KINDS: &[&str] = &["class", "struct", "inner_class", "object", "record"];

/// Case-insensitive non-code file extensions excluded from `doc_coverage`
/// public-symbol audits while leaving Markdown/doc nodes indexed in the graph.
const DOC_COVERAGE_EXCLUDED_EXTENSIONS: &[&str] = &[
    ".md",
    ".markdown",
    ".mdx",
    ".rst",
    ".txt",
    ".json",
    ".yaml",
    ".yml",
    ".toml",
    ".canvas",
];

fn non_code_extension_exclusion_sql() -> String {
    DOC_COVERAGE_EXCLUDED_EXTENSIONS
        .iter()
        .map(|ext| format!("AND LOWER(file_path) NOT LIKE '%{ext}'"))
        .collect::<Vec<_>>()
        .join("\n                       ")
}

// ---------------------------------------------------------------------------
// Edge operations
// ---------------------------------------------------------------------------

impl Database {
    /// Link later Ruby declarations to a stable representative of the same constant.
    /// Keep declaration nodes separate so their source locations and members survive.
    /// Recomputing the full relation after each Ruby change also repairs links after deletions and moves.
    pub async fn rebuild_ruby_reopenings(&self) -> Result<()> {
        let _write_guard = self.lock_writes().await;
        let tx_span = super::super::profiled::transaction_span();
        self.conn()
            .execute("BEGIN", ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to begin Ruby reopening rebuild: {e}"),
                operation: "rebuild_ruby_reopenings".to_string(),
            })?;

        // Ruby extraction currently writes file::file::name; the single-prefix branch accepts older or alternate rows, and ltrim removes the absolute :: marker from names such as class ::Entry.
        let result = async {
            self.conn()
                .execute("DELETE FROM edges WHERE kind = 'reopens'", ())
                .await?;
            self.conn()
                .execute(
                    "INSERT INTO edges (source, target, kind, line)
                     SELECT id, canonical_id, 'reopens', start_line
                     FROM (
                         SELECT id, start_line,
                                FIRST_VALUE(id) OVER declaration AS canonical_id,
                                ROW_NUMBER() OVER declaration AS declaration_number
                         FROM (
                             SELECT id, kind, file_path, start_line, start_column,
                                    ltrim(CASE
                                        WHEN substr(qualified_name, 1, length(file_path) * 2 + 4) = file_path || '::' || file_path || '::'
                                        THEN substr(qualified_name, length(file_path) * 2 + 5)
                                        ELSE substr(qualified_name, length(file_path) + 3)
                                    END, ':') AS constant_name
                             FROM nodes
                             WHERE kind IN ('class', 'module')
                               AND (file_path LIKE '%.rb' OR file_path LIKE '%.rake' OR file_path LIKE '%.erb' OR file_path LIKE '%.slim')
                               AND qualified_name NOT LIKE '%<anonymous>%'
                               AND substr(qualified_name, 1, length(file_path) + 2) = file_path || '::'
                         )
                         WINDOW declaration AS (
                             PARTITION BY kind, constant_name
                             ORDER BY file_path, start_line, start_column, id
                         )
                     )
                     WHERE declaration_number > 1",
                    (),
                )
                .await?;
            Ok::<(), libsql::Error>(())
        }
        .await;

        match result {
            Ok(()) => self
                .conn()
                .execute("COMMIT", ())
                .await
                .map(|_| tx_span.finish())
                .map_err(|e| TokenSaveError::Database {
                    message: format!("failed to commit Ruby reopening rebuild: {e}"),
                    operation: "rebuild_ruby_reopenings".to_string(),
                }),
            Err(e) => {
                let _ = self.conn().execute("ROLLBACK", ()).await;
                Err(TokenSaveError::Database {
                    message: format!("failed to rebuild Ruby reopenings: {e}"),
                    operation: "rebuild_ruby_reopenings".to_string(),
                })
            }
        }
    }

    /// Inserts a single edge, skipping silently if either endpoint is missing.
    pub async fn insert_edge(&self, edge: &Edge) -> Result<()> {
        // Contains is denormalized to nodes.parent_id since v9. Fold the
        // edge into an UPDATE rather than writing a row to the edges table.
        if edge.kind == EdgeKind::Contains {
            self.conn()
                .execute(
                    "UPDATE nodes SET parent_id = ?1 WHERE id = ?2",
                    params![edge.source.as_str(), edge.target.as_str()],
                )
                .await
                .map_err(|e| TokenSaveError::Database {
                    message: format!("failed to set parent_id: {e}"),
                    operation: "insert_edge".to_string(),
                })?;
            return Ok(());
        }
        self.conn()
            .execute(
                &format!(
                    "INSERT INTO edges (source, target, kind, line, resolved_by) \
                     SELECT ?1, ?2, ?3, ?4, ?5 \
                     WHERE EXISTS (SELECT 1 FROM nodes WHERE id = ?1) \
                       AND EXISTS (SELECT 1 FROM nodes WHERE id = ?2){EDGE_UPSERT_CLAUSE}"
                ),
                params![
                    edge.source.as_str(),
                    edge.target.as_str(),
                    edge.kind.as_str(),
                    edge.line.map(i64::from),
                    edge.resolved_by.map(ResolvedBy::code)
                ],
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to insert edge: {e}"),
                operation: "insert_edge".to_string(),
            })?;
        self.refresh_trait_dispatch_callers().await?;
        Ok(())
    }

    /// Inserts a batch of edges inside a single transaction.
    ///
    /// Edges whose source or target node does not yet exist are silently
    /// skipped (#58). They will be picked up on a future sync once the
    /// referenced file is indexed. `Contains` edges are denormalized into
    /// `nodes.parent_id` via UPDATE; they do not produce edge rows.
    pub async fn insert_edges(&self, edges: &[Edge]) -> Result<()> {
        crate::profile::measure_write(
            DbOp::InsertEdges,
            edges.len(),
            self.insert_edges_unprofiled(edges),
        )
        .await
    }

    /// Unprofiled body of [`Self::insert_edges`].
    async fn insert_edges_unprofiled(&self, edges: &[Edge]) -> Result<()> {
        if edges.is_empty() {
            return Ok(());
        }

        self.conn()
            .execute("BEGIN", ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to begin: {e}"),
                operation: "insert_edges".to_string(),
            })?;

        // Conditional INSERT: only insert when both endpoints exist in
        // `nodes`. This avoids FK violations during incremental sync
        // when an edge references a node from a not-yet-indexed file.
        let stmt = self
            .conn()
            .prepare(&format!(
                "INSERT INTO edges (source, target, kind, line, resolved_by) \
                     SELECT ?1, ?2, ?3, ?4, ?5 \
                     WHERE EXISTS (SELECT 1 FROM nodes WHERE id = ?1) \
                       AND EXISTS (SELECT 1 FROM nodes WHERE id = ?2){EDGE_UPSERT_CLAUSE}"
            ))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to prepare: {e}"),
                operation: "insert_edges".to_string(),
            })?;

        let parent_stmt = self
            .conn()
            .prepare("UPDATE nodes SET parent_id = ?1 WHERE id = ?2")
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to prepare parent update: {e}"),
                operation: "insert_edges".to_string(),
            })?;

        for edge in edges {
            if edge.kind == EdgeKind::Contains {
                parent_stmt
                    .execute(params![edge.source.as_str(), edge.target.as_str()])
                    .await
                    .map_err(|e| TokenSaveError::Database {
                        message: format!("failed to set parent_id: {e}"),
                        operation: "insert_edges".to_string(),
                    })?;
                parent_stmt.reset();
                continue;
            }
            stmt.execute(params![
                edge.source.as_str(),
                edge.target.as_str(),
                edge.kind.as_str(),
                edge.line.map(i64::from),
                edge.resolved_by.map(ResolvedBy::code),
            ])
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to insert edge: {e}"),
                operation: "insert_edges".to_string(),
            })?;
            stmt.reset();
        }

        self.conn()
            .execute("COMMIT", ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to commit: {e}"),
                operation: "insert_edges".to_string(),
            })?;
        self.refresh_trait_dispatch_callers().await?;
        Ok(())
    }

    /// Returns outgoing edges from a source node, optionally filtered by edge kinds.
    ///
    /// If `kinds` is empty, all outgoing edges are returned.
    pub async fn get_outgoing_edges(
        &self,
        source_id: &str,
        kinds: &[EdgeKind],
    ) -> Result<Vec<Edge>> {
        if kinds.is_empty() {
            let mut rows = self
                .profiled_query(
                    DbOp::GetOutgoingEdges,
                    "SELECT source, target, kind, line, resolved_by FROM edges WHERE source = ?1",
                    params![source_id],
                )
                .await
                .map_err(|e| TokenSaveError::Database {
                    message: format!("failed to query outgoing edges: {e}"),
                    operation: "get_outgoing_edges".to_string(),
                })?;

            collect_rows(&mut rows, row_to_edge, "get_outgoing_edges").await
        } else {
            let placeholders: Vec<String> = kinds
                .iter()
                .enumerate()
                .map(|(i, _)| format!("?{}", i + 2))
                .collect();
            let sql = format!(
                "SELECT source, target, kind, line, resolved_by FROM edges WHERE source = ?1 AND kind IN ({})",
                placeholders.join(", ")
            );

            let mut param_values: Vec<libsql::Value> = Vec::new();
            param_values.push(libsql::Value::Text(source_id.to_string()));
            for k in kinds {
                param_values.push(libsql::Value::Text(k.as_str().to_string()));
            }

            let mut rows = self
                .profiled_query(
                    DbOp::GetOutgoingEdges,
                    &sql,
                    libsql::params_from_iter(param_values),
                )
                .await
                .map_err(|e| TokenSaveError::Database {
                    message: format!("failed to query outgoing edges: {e}"),
                    operation: "get_outgoing_edges".to_string(),
                })?;

            collect_rows(&mut rows, row_to_edge, "get_outgoing_edges").await
        }
    }

    /// Returns incoming edges to a target node, optionally filtered by edge kinds.
    ///
    /// If `kinds` is empty, all incoming edges are returned.
    pub async fn get_incoming_edges(
        &self,
        target_id: &str,
        kinds: &[EdgeKind],
    ) -> Result<Vec<Edge>> {
        if kinds.is_empty() {
            let mut rows = self
                .profiled_query(
                    DbOp::GetIncomingEdges,
                    "SELECT source, target, kind, line, resolved_by FROM edges WHERE target = ?1",
                    params![target_id],
                )
                .await
                .map_err(|e| TokenSaveError::Database {
                    message: format!("failed to query incoming edges: {e}"),
                    operation: "get_incoming_edges".to_string(),
                })?;

            collect_rows(&mut rows, row_to_edge, "get_incoming_edges").await
        } else {
            let placeholders: Vec<String> = kinds
                .iter()
                .enumerate()
                .map(|(i, _)| format!("?{}", i + 2))
                .collect();
            let sql = format!(
                "SELECT source, target, kind, line, resolved_by FROM edges WHERE target = ?1 AND kind IN ({})",
                placeholders.join(", ")
            );

            let mut param_values: Vec<libsql::Value> = Vec::new();
            param_values.push(libsql::Value::Text(target_id.to_string()));
            for k in kinds {
                param_values.push(libsql::Value::Text(k.as_str().to_string()));
            }

            let mut rows = self
                .profiled_query(
                    DbOp::GetIncomingEdges,
                    &sql,
                    libsql::params_from_iter(param_values),
                )
                .await
                .map_err(|e| TokenSaveError::Database {
                    message: format!("failed to query incoming edges: {e}"),
                    operation: "get_incoming_edges".to_string(),
                })?;

            collect_rows(&mut rows, row_to_edge, "get_incoming_edges").await
        }
    }

    /// Rebuilds the materialized reverse-dispatch caller map after graph edges
    /// change. This shifts trait joins to indexing so hot caller queries need
    /// only two indexed probes.
    pub async fn rebuild_trait_dispatch_callers(&self) -> Result<()> {
        self.conn()
            .execute_batch(
                "DELETE FROM trait_dispatch_callers;
                 INSERT OR IGNORE INTO trait_dispatch_callers
                     (concrete_method_id, trait_method_id, caller_id, line)
                 SELECT concrete.id, trait_method.id, call.source, COALESCE(call.line, -1)
                   FROM edges dispatch
                   JOIN nodes trait_method
                     ON trait_method.parent_id = dispatch.target
                    AND trait_method.kind IN ('method', 'function')
                   JOIN nodes concrete
                     ON concrete.parent_id = dispatch.source
                    AND concrete.name = trait_method.name
                    AND concrete.kind IN ('method', 'function')
                   JOIN edges call
                     ON call.target = trait_method.id
                    AND call.kind = 'calls'
                  WHERE dispatch.kind = 'implements';",
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to rebuild reverse trait dispatch callers: {e}"),
                operation: "rebuild_trait_dispatch_callers".to_string(),
            })?;
        self.refresh_trait_dispatch_callers().await?;
        Ok(())
    }

    pub async fn refresh_trait_dispatch_callers(&self) -> Result<()> {
        let mut rows = self
            .conn()
            .query(
                "SELECT caller.id, caller.kind, caller.name, caller.qualified_name, caller.file_path,
                        caller.start_line, caller.end_line, caller.start_column, caller.end_column,
                        caller.docstring, caller.signature, caller.visibility, caller.is_async,
                        caller.branches, caller.loops, caller.returns, caller.max_nesting,
                        caller.unsafe_blocks, caller.unchecked_calls, caller.assertions,
                        caller.updated_at, caller.attrs_start_line, caller.parent_id,
                        caller.cognitive_complexity, caller.distinct_operators,
                        caller.distinct_operands, caller.total_operators, caller.total_operands,
                        dispatch.concrete_method_id, dispatch.trait_method_id, dispatch.line,
                        EXISTS(
                            SELECT 1 FROM edges upstream
                             WHERE upstream.target = caller.id
                               AND upstream.kind = 'calls'
                        )
                   FROM trait_dispatch_callers dispatch
                   JOIN nodes caller ON caller.id = dispatch.caller_id
                  ORDER BY dispatch.concrete_method_id, caller.file_path, caller.start_line",
                (),
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to refresh trait dispatch method cache: {e}"),
                operation: "refresh_trait_dispatch_callers".to_string(),
            })?;
        let mut callers: std::collections::HashMap<String, Vec<CachedTraitDispatchCaller>> =
            std::collections::HashMap::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read trait dispatch method cache: {e}"),
            operation: "refresh_trait_dispatch_callers".to_string(),
        })? {
            let caller = row_to_node(&row).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map cached trait dispatch caller: {e}"),
                operation: "refresh_trait_dispatch_callers".to_string(),
            })?;
            let concrete_method_id: String = row.get(28).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map cached concrete method: {e}"),
                operation: "refresh_trait_dispatch_callers".to_string(),
            })?;
            let trait_method_id: String = row.get(29).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map cached trait method: {e}"),
                operation: "refresh_trait_dispatch_callers".to_string(),
            })?;
            let stored_line: i64 = row.get(30).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map cached trait dispatch line: {e}"),
                operation: "refresh_trait_dispatch_callers".to_string(),
            })?;
            let has_upstream: i64 = row.get(31).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map cached caller fan-in: {e}"),
                operation: "refresh_trait_dispatch_callers".to_string(),
            })?;
            let edge = Edge {
                source: caller.id.clone(),
                target: trait_method_id.clone(),
                kind: EdgeKind::Calls,
                line: (stored_line >= 0).then_some(stored_line as u32),
                resolved_by: None,
            };
            callers.entry(concrete_method_id).or_default().push((
                caller,
                edge,
                trait_method_id,
                has_upstream != 0,
            ));
        }
        *self
            .trait_dispatch_callers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = callers;
        Ok(())
    }

    #[must_use]
    pub fn has_trait_dispatch_callers(&self, node_id: &str) -> bool {
        self.trait_dispatch_callers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(node_id)
    }

    #[must_use]
    pub fn cached_trait_dispatch_callers(&self, node_id: &str) -> Vec<CachedTraitDispatchCaller> {
        self.trait_dispatch_callers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(node_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Returns all incoming edges for many target nodes in a single query.
    ///
    /// Used by the bulk `callers_for` MCP tool: clients pass a list of item
    /// IDs and get back, for each id, the set of nodes pointing at it via
    /// the requested edge kinds. One round-trip replaces N round-trips
    /// through `get_incoming_edges`.
    ///
    /// When `kinds` is empty, all edge kinds are returned.
    pub async fn get_incoming_edges_bulk(
        &self,
        target_ids: &[String],
        kinds: &[EdgeKind],
    ) -> Result<Vec<Edge>> {
        if target_ids.is_empty() {
            return Ok(Vec::new());
        }

        let target_placeholders: Vec<String> =
            (1..=target_ids.len()).map(|i| format!("?{i}")).collect();
        let mut param_values: Vec<libsql::Value> = target_ids
            .iter()
            .map(|id| libsql::Value::Text(id.clone()))
            .collect();

        let sql = if kinds.is_empty() {
            format!(
                "SELECT source, target, kind, line, resolved_by FROM edges WHERE target IN ({})",
                target_placeholders.join(", ")
            )
        } else {
            let kind_placeholders: Vec<String> = (1..=kinds.len())
                .map(|i| format!("?{}", target_ids.len() + i))
                .collect();
            for k in kinds {
                param_values.push(libsql::Value::Text(k.as_str().to_string()));
            }
            format!(
                "SELECT source, target, kind, line, resolved_by FROM edges \
                 WHERE target IN ({}) AND kind IN ({})",
                target_placeholders.join(", "),
                kind_placeholders.join(", ")
            )
        };

        let mut rows = self
            .profiled_query(
                DbOp::GetIncomingEdgesBulk,
                &sql,
                libsql::params_from_iter(param_values),
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query bulk incoming edges: {e}"),
                operation: "get_incoming_edges_bulk".to_string(),
            })?;

        collect_rows(&mut rows, row_to_edge, "get_incoming_edges_bulk").await
    }

    /// Returns the subset of `candidate_ids` that are annotated with `#[test]`
    /// (i.e. targeted by an `Annotates` edge from an `annotation_usage` node
    /// named `"test"`).
    pub async fn get_test_annotated_node_ids(
        &self,
        candidate_ids: &[String],
    ) -> Result<HashSet<String>> {
        if candidate_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let placeholders: Vec<String> =
            (1..=candidate_ids.len()).map(|i| format!("?{i}")).collect();
        let sql = format!(
            "SELECT DISTINCT e.target \
             FROM edges e \
             JOIN nodes n ON e.source = n.id \
             WHERE n.kind = 'annotation_usage' \
               AND n.name = 'test' \
               AND e.kind = 'annotates' \
               AND e.target IN ({})",
            placeholders.join(", ")
        );
        let param_values: Vec<libsql::Value> = candidate_ids
            .iter()
            .map(|id| libsql::Value::Text(id.clone()))
            .collect();
        let mut rows = self
            .conn()
            .query(&sql, libsql::params_from_iter(param_values))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query test-annotated nodes: {e}"),
                operation: "get_test_annotated_node_ids".to_string(),
            })?;
        let mut result = HashSet::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read test-annotated row: {e}"),
            operation: "get_test_annotated_node_ids".to_string(),
        })? {
            if let Ok(id) = row.get::<String>(0) {
                result.insert(id);
            }
        }
        Ok(result)
    }

    /// Histogram of annotation / attribute / decorator usages across the
    /// project. Each row is `(annotation_name, count)` sorted descending by
    /// count. Optional `path_prefix` restricts to nodes in that file or under
    /// that directory.
    ///
    /// "Annotation" here is the language-neutral term for Rust attributes
    /// (`#[derive(...)]`, `#[cfg(test)]`), Python decorators (`@pytest.fixture`),
    /// Java annotations (`@Override`), TS decorators, etc. — anything the
    /// extractors store as a `NodeKind::AnnotationUsage` node.
    pub async fn get_annotation_histogram(
        &self,
        path_prefix: Option<&str>,
    ) -> Result<Vec<(String, u64)>> {
        let (sql, args) = if let Some(prefix) = path_prefix {
            let mut sql = String::from(
                "SELECT name, COUNT(*) AS n \
                 FROM nodes \
                 WHERE kind = 'annotation_usage' AND ",
            );
            push_path_prefix_filter(&mut sql, "", prefix);
            sql.push_str(" GROUP BY name ORDER BY n DESC, name ASC");
            (sql, libsql::params_from_iter(Vec::<libsql::Value>::new()))
        } else {
            (
                "SELECT name, COUNT(*) AS n \
                 FROM nodes \
                 WHERE kind = 'annotation_usage' \
                 GROUP BY name ORDER BY n DESC, name ASC"
                    .to_string(),
                libsql::params_from_iter(Vec::<libsql::Value>::new()),
            )
        };
        let mut rows =
            self.conn()
                .query(&sql, args)
                .await
                .map_err(|e| TokenSaveError::Database {
                    message: format!("failed to query annotation histogram: {e}"),
                    operation: "get_annotation_histogram".to_string(),
                })?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read annotation row: {e}"),
            operation: "get_annotation_histogram".to_string(),
        })? {
            let name: String = row.get(0).unwrap_or_default();
            let count: i64 = row.get(1).unwrap_or(0);
            if !name.is_empty() {
                out.push((name, count.max(0) as u64));
            }
        }
        Ok(out)
    }

    /// Sites where annotations attach to targets, returned as JSON rows for
    /// MCP-tool consumption. Filters:
    ///
    /// - `name`: annotation name (`"test"`, `"derive"`, `"cfg"`, etc.). When
    ///   `None`, returns sites for *all* annotations — useful with `path_prefix`
    ///   to enumerate every annotation in a sub-tree.
    /// - `path_prefix`: restrict to target nodes in this file or under this
    ///   directory.
    /// - `target_kind`: restrict to targets of this kind
    ///   (`"function"`, `"method"`, `"struct"`, `"module"`, …).
    /// - `limit`: cap the number of rows returned (callers typically pass
    ///   50–200 to keep MCP payloads bounded).
    pub async fn get_annotation_sites(
        &self,
        name: Option<&str>,
        path_prefix: Option<&str>,
        target_kind: Option<&str>,
        limit: usize,
    ) -> Result<Vec<serde_json::Value>> {
        use std::fmt::Write;
        let mut sql = String::from(
            "SELECT a.name AS annotation, a.file_path AS a_file, a.start_line AS a_line, \
                    t.id AS target_id, t.name AS target_name, t.kind AS target_kind, \
                    t.file_path AS target_file, t.start_line AS target_line, t.qualified_name AS target_qname \
             FROM edges e \
             JOIN nodes a ON e.source = a.id \
             JOIN nodes t ON e.target = t.id \
             WHERE a.kind = 'annotation_usage' AND e.kind = 'annotates'",
        );
        let mut params: Vec<libsql::Value> = Vec::new();
        if let Some(n) = name {
            params.push(libsql::Value::Text(n.to_string()));
            let _ = write!(sql, " AND a.name = ?{}", params.len());
        }
        if let Some(prefix) = path_prefix {
            sql.push_str(" AND ");
            push_path_prefix_filter(&mut sql, "t.", prefix);
        }
        if let Some(k) = target_kind {
            params.push(libsql::Value::Text(k.to_string()));
            let _ = write!(sql, " AND t.kind = ?{}", params.len());
        }
        sql.push_str(" ORDER BY a.name ASC, t.file_path ASC, t.start_line ASC");
        params.push(libsql::Value::Integer(limit as i64));
        let _ = write!(sql, " LIMIT ?{}", params.len());

        let mut rows = self
            .conn()
            .query(&sql, libsql::params_from_iter(params))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query annotation sites: {e}"),
                operation: "get_annotation_sites".to_string(),
            })?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read annotation site row: {e}"),
            operation: "get_annotation_sites".to_string(),
        })? {
            let annotation: String = row.get(0).unwrap_or_default();
            let a_file: String = row.get(1).unwrap_or_default();
            let a_line: i64 = row.get(2).unwrap_or(0);
            let target_id: String = row.get(3).unwrap_or_default();
            let target_name: String = row.get(4).unwrap_or_default();
            let target_kind: String = row.get(5).unwrap_or_default();
            let target_file: String = row.get(6).unwrap_or_default();
            let target_line: i64 = row.get(7).unwrap_or(0);
            let target_qname: String = row.get(8).unwrap_or_default();
            out.push(serde_json::json!({
                "annotation": annotation,
                "annotation_file": a_file,
                "annotation_line": a_line,
                "target": {
                    "id": target_id,
                    "name": target_name,
                    "kind": target_kind,
                    "file": target_file,
                    "line": target_line,
                    "qualified_name": target_qname,
                },
            }));
        }
        Ok(out)
    }

    /// Returns all file paths that contain at least one node annotated with
    /// `#[test]` (useful for detecting inline test modules in source files).
    pub async fn get_files_with_test_annotations(&self) -> Result<HashSet<String>> {
        let sql = "SELECT DISTINCT t.file_path \
                   FROM edges e \
                   JOIN nodes n ON e.source = n.id \
                   JOIN nodes t ON e.target = t.id \
                   WHERE n.kind = 'annotation_usage' \
                     AND n.name = 'test' \
                     AND e.kind = 'annotates' \
                     AND t.kind IN ('function', 'method', 'singleton_method')";
        let mut rows = self
            .conn()
            .query(sql, ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query test-annotation files: {e}"),
                operation: "get_files_with_test_annotations".to_string(),
            })?;
        let mut result = HashSet::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read test-annotation file row: {e}"),
            operation: "get_files_with_test_annotations".to_string(),
        })? {
            if let Ok(path) = row.get::<String>(0) {
                result.insert(path);
            }
        }
        Ok(result)
    }

    /// Returns all node IDs whose docstring contains `skip-test-coverage`.
    pub async fn get_skip_test_coverage_node_ids(&self) -> Result<HashSet<String>> {
        let sql = "SELECT id FROM nodes WHERE docstring LIKE '%skip-test-coverage%'";
        let mut rows = self
            .conn()
            .query(sql, ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query skip-test-coverage nodes: {e}"),
                operation: "get_skip_test_coverage_node_ids".to_string(),
            })?;
        let mut result = HashSet::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read skip-test-coverage row: {e}"),
            operation: "get_skip_test_coverage_node_ids".to_string(),
        })? {
            if let Ok(id) = row.get::<String>(0) {
                result.insert(id);
            }
        }
        Ok(result)
    }

    /// Returns all nodes whose `name` column matches the given bare identifier.
    ///
    /// Pure index lookup against `idx_nodes_name` — O(log n) with no BM25
    /// scoring, no fuzzy match, no fallback. Use this when you already know
    /// the exact symbol name and don't want the relevance-ranked behavior of
    /// `search`. Multiple nodes can share a name (overloads, same-named items
    /// across modules); `LIMIT 200` caps pathological cases.
    pub async fn get_nodes_by_name(&self, name: &str) -> Result<Vec<Node>> {
        let sql = "SELECT id, kind, name, qualified_name, file_path,
                          start_line, end_line, start_column, end_column,
                          docstring, signature, visibility, is_async, branches, loops, returns, max_nesting, unsafe_blocks, unchecked_calls, assertions, updated_at, attrs_start_line, parent_id, cognitive_complexity, distinct_operators, distinct_operands, total_operators, total_operands
                   FROM nodes
                   WHERE name = ?1
                   LIMIT 200";
        let mut rows = self
            .profiled_query(DbOp::GetNodesByName, sql, params![name])
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query by name: {e}"),
                operation: "get_nodes_by_name".to_string(),
            })?;
        collect_rows(&mut rows, row_to_node, "get_nodes_by_name").await
    }

    /// Returns all nodes whose `qualified_name` matches the given string.
    ///
    /// Multiple rows can share a qualified name (overloads, generic
    /// specialisations, separate `impl Trait for T` blocks). Uses the
    /// `idx_nodes_qualified_name` index for cross-run lookups by name,
    /// independent of content-hash IDs that change on edits.
    pub async fn get_nodes_by_qualified_name(&self, qname: &str) -> Result<Vec<Node>> {
        // Exact match first — preserves the precise-lookup contract.
        let exact_sql = "SELECT id, kind, name, qualified_name, file_path,
                          start_line, end_line, start_column, end_column,
                          docstring, signature, visibility, is_async, branches, loops, returns, max_nesting, unsafe_blocks, unchecked_calls, assertions, updated_at, attrs_start_line, parent_id, cognitive_complexity, distinct_operators, distinct_operands, total_operators, total_operands
                   FROM nodes
                   WHERE qualified_name = ?1";
        let mut rows = self
            .profiled_query(DbOp::GetNodesByQualifiedName, exact_sql, params![qname])
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query by qualified_name: {e}"),
                operation: "get_nodes_by_qualified_name".to_string(),
            })?;

        let exact: Vec<Node> =
            collect_rows(&mut rows, row_to_node, "get_nodes_by_qualified_name").await?;
        if !exact.is_empty() {
            return Ok(exact);
        }

        // Fallback strategy depends on whether the user passed a qualified
        // form or just a bare identifier:
        //
        // - `Type::method` (contains `::`) → suffix match. Recovers from
        //   extractor quirks (duplicated path segments, file-path prefixes
        //   the caller doesn't know about) and lets callers pass partial
        //   module paths. The leading `%` defeats `idx_nodes_qualified_name`,
        //   so this is a full table scan bounded by `LIMIT 50` — cheap at
        //   typical graph sizes.
        //
        // - `foo` (no `::`) → exact `name = ?` match. Uses `idx_nodes_name`,
        //   so it stays fast. Multiple nodes may share a name (overloads,
        //   `new()` constructors), `LIMIT 50` is a safety net.
        let (sql, pattern) = if qname.contains("::") {
            (
                "SELECT id, kind, name, qualified_name, file_path,
                        start_line, end_line, start_column, end_column,
                        docstring, signature, visibility, is_async, branches, loops, returns, max_nesting, unsafe_blocks, unchecked_calls, assertions, updated_at, attrs_start_line, parent_id, cognitive_complexity, distinct_operators, distinct_operands, total_operators, total_operands
                 FROM nodes
                 WHERE qualified_name LIKE ?1 ESCAPE '\\'
                 LIMIT 50",
                format!("%::{}", escape_like(qname)),
            )
        } else {
            (
                "SELECT id, kind, name, qualified_name, file_path,
                        start_line, end_line, start_column, end_column,
                        docstring, signature, visibility, is_async, branches, loops, returns, max_nesting, unsafe_blocks, unchecked_calls, assertions, updated_at, attrs_start_line, parent_id, cognitive_complexity, distinct_operators, distinct_operands, total_operators, total_operands
                 FROM nodes
                 WHERE name = ?1
                 LIMIT 50",
                qname.to_string(),
            )
        };
        let mut fallback_rows = self
            .profiled_query(
                DbOp::GetNodesByQualifiedName,
                sql,
                params![pattern.as_str()],
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query by qualified_name fallback: {e}"),
                operation: "get_nodes_by_qualified_name".to_string(),
            })?;
        collect_rows(
            &mut fallback_rows,
            row_to_node,
            "get_nodes_by_qualified_name",
        )
        .await
    }

    /// Returns nodes ranked by edge count for a given edge kind and direction,
    /// optionally filtered by node kind.
    ///
    /// When `incoming` is true, ranks target nodes by incoming edge count
    /// (e.g. "most implemented interface"). When false, ranks source nodes
    /// by outgoing edge count (e.g. "class that implements the most interfaces").
    ///
    /// The query is performed entirely in SQL for efficiency — no need to load
    /// all edges into memory. Results are ordered by count descending.
    pub async fn get_ranked_nodes_by_edge_kind(
        &self,
        edge_kind: &EdgeKind,
        node_kind: Option<&NodeKind>,
        incoming: bool,
        path_prefix: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(Node, u64)>> {
        debug_assert!(
            limit > 0,
            "get_ranked_nodes_by_edge_kind limit must be positive"
        );
        debug_assert!(
            !edge_kind.as_str().is_empty(),
            "edge_kind must not be empty"
        );
        let (join_col, group_col) = if incoming {
            ("e.target", "e.target")
        } else {
            ("e.source", "e.source")
        };

        let mut conditions = vec!["e.kind = ?1".to_string()];
        let mut param_values: Vec<libsql::Value> =
            vec![libsql::Value::Text(edge_kind.as_str().to_string())];
        let mut param_idx = 2;

        if let Some(nk) = node_kind {
            conditions.push(format!("n.kind = ?{param_idx}"));
            param_values.push(libsql::Value::Text(nk.as_str().to_string()));
            param_idx += 1;
        }
        if let Some(prefix) = path_prefix {
            let mut filter = String::new();
            push_path_prefix_filter(&mut filter, "n.", prefix);
            conditions.push(filter);
        }

        let where_clause = conditions.join(" AND ");
        let sql = format!(
            "SELECT n.id, n.kind, n.name, n.qualified_name, n.file_path,
                    n.start_line, n.end_line, n.start_column, n.end_column,
                    n.docstring, n.signature, n.visibility, n.is_async, n.branches, n.loops, n.returns, n.max_nesting, n.unsafe_blocks, n.unchecked_calls, n.assertions, n.updated_at, n.attrs_start_line, n.parent_id, n.cognitive_complexity, n.distinct_operators, n.distinct_operands, n.total_operators, n.total_operands,
                    COUNT(*) AS cnt
             FROM edges e
             JOIN nodes n ON {join_col} = n.id
             WHERE {where_clause}
             GROUP BY {group_col}
             ORDER BY cnt DESC
             LIMIT ?{param_idx}"
        );
        param_values.push(libsql::Value::Integer(limit as i64));

        let op = "get_ranked_nodes_by_edge_kind";
        let mut rows = self
            .conn()
            .query(&sql, libsql::params_from_iter(param_values))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query ranked nodes: {e}"),
                operation: op.to_string(),
            })?;

        let mut items = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: op.to_string(),
        })? {
            let node = row_to_node(&row).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map row: {e}"),
                operation: op.to_string(),
            })?;
            let count = row.get::<u64>(28).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read count column: {e}"),
                operation: op.to_string(),
            })?;
            items.push((node, count));
        }

        Ok(items)
    }

    /// Returns nodes ranked by line span (`end_line` - `start_line` + 1), optionally
    /// filtered by node kind. Results are ordered by size descending.
    pub async fn get_largest_nodes(
        &self,
        node_kind: Option<&NodeKind>,
        path_prefix: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(Node, u32)>> {
        let mut conditions: Vec<String> = Vec::new();
        let mut param_values: Vec<libsql::Value> = Vec::new();
        let mut param_idx = 1;

        if let Some(nk) = node_kind {
            conditions.push(format!("kind = ?{param_idx}"));
            param_values.push(libsql::Value::Text(nk.as_str().to_string()));
            param_idx += 1;
        }
        if let Some(prefix) = path_prefix {
            let mut filter = String::new();
            push_path_prefix_filter(&mut filter, "", prefix);
            conditions.push(filter);
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        let sql = format!(
            "SELECT id, kind, name, qualified_name, file_path,
                    start_line, end_line, start_column, end_column,
                    docstring, signature, visibility, is_async, branches, loops, returns, max_nesting, unsafe_blocks, unchecked_calls, assertions, updated_at, attrs_start_line, parent_id, cognitive_complexity, distinct_operators, distinct_operands, total_operators, total_operands,
                    (end_line - start_line + 1) AS lines
             FROM nodes
             {where_clause}
             ORDER BY lines DESC
             LIMIT ?{param_idx}"
        );
        param_values.push(libsql::Value::Integer(limit as i64));

        let op = "get_largest_nodes";
        let mut rows = self
            .conn()
            .query(&sql, libsql::params_from_iter(param_values))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query largest nodes: {e}"),
                operation: op.to_string(),
            })?;

        let mut items = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: op.to_string(),
        })? {
            let node = row_to_node(&row).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map row: {e}"),
                operation: op.to_string(),
            })?;
            let lines = row.get::<u32>(28).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read lines column: {e}"),
                operation: op.to_string(),
            })?;
            items.push((node, lines));
        }

        Ok(items)
    }

    /// Returns files ranked by coupling (number of distinct other files connected
    /// via cross-file edges). `fan_in` mode counts how many files depend on each
    /// file; `fan_out` counts how many files each file depends on.
    ///
    /// Only `calls`, `uses`, `implements`, and `extends` edges are considered.
    pub async fn get_file_coupling(
        &self,
        fan_in: bool,
        path_prefix: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(String, u64)>> {
        let (group_alias, count_alias) = if fan_in {
            ("n_tgt", "n_src")
        } else {
            ("n_src", "n_tgt")
        };

        let path_filter = match path_prefix {
            Some(prefix) => {
                let mut f = String::from("AND ");
                push_path_prefix_filter(&mut f, &format!("{group_alias}."), prefix);
                f
            }
            None => String::new(),
        };

        let sql = format!(
            "SELECT {group_alias}.file_path, COUNT(DISTINCT {count_alias}.file_path) AS coupling
             FROM edges e
             JOIN nodes n_src ON e.source = n_src.id
             JOIN nodes n_tgt ON e.target = n_tgt.id
             WHERE e.kind IN ('calls', 'uses', 'implements', 'extends')
               AND n_src.file_path != n_tgt.file_path
               {path_filter}
             GROUP BY {group_alias}.file_path
             ORDER BY coupling DESC
             LIMIT ?1"
        );

        let op = "get_file_coupling";
        let mut rows = self
            .conn()
            .query(&sql, params![limit as i64])
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query file coupling: {e}"),
                operation: op.to_string(),
            })?;

        let mut items = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: op.to_string(),
        })? {
            let file_path = row.get::<String>(0).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read file_path: {e}"),
                operation: op.to_string(),
            })?;
            let count = row.get::<u64>(1).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read coupling count: {e}"),
                operation: op.to_string(),
            })?;
            items.push((file_path, count));
        }

        Ok(items)
    }

    /// Returns the maximum inheritance depth for classes/interfaces reachable
    /// via `extends` edges. Uses a recursive CTE to walk the hierarchy.
    ///
    /// Each result is a (`leaf_node`, depth) pair where depth is the number of
    /// `extends` hops from the leaf to the root of its hierarchy.
    pub async fn get_inheritance_depth(
        &self,
        path_prefix: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(Node, u64)>> {
        let path_filter = match path_prefix {
            Some(prefix) => {
                let mut f = String::from("WHERE ");
                push_path_prefix_filter(&mut f, "n.", prefix);
                f
            }
            None => String::new(),
        };

        // Track visited node IDs in `path` to avoid blowing up on cycles in the
        // `extends` graph. Without this guard, a cycle (or trait bound that
        // points back to itself through generics, common in Rust workspaces
        // like polkadot-sdk) makes the CTE explore the cycle up to the depth
        // bound, multiplied by every entry point — `get_inheritance_depth` then
        // takes >60s on polkadot vs 0.3s with cycle detection.
        //
        // Note the predicate order in the recursive step: `h.depth < 50` is a
        // cheap integer compare and is evaluated before the path `instr`
        // string-scan, so cycles still under the depth bound short-circuit
        // without paying for the substring search. Reducing the hierarchy to
        // `(leaf_id, max_depth)` in an inner subquery before joining `nodes`
        // means the `LIKE` path filter only runs against distinct leaves,
        // not against the (potentially huge) full hierarchy table.
        let sql = format!(
            "WITH RECURSIVE hierarchy(leaf_id, current_id, depth, path) AS (
                 SELECT e.source, e.target, 1,
                        ',' || e.source || ',' || e.target || ','
                 FROM edges e
                 WHERE e.kind = 'extends'
                 UNION ALL
                 SELECT h.leaf_id, e.target, h.depth + 1,
                        h.path || e.target || ','
                 FROM hierarchy h
                 JOIN edges e ON e.source = h.current_id AND e.kind = 'extends'
                 WHERE h.depth < 50
                   AND instr(h.path, ',' || e.target || ',') = 0
             ),
             leaf_depths AS (
                 SELECT leaf_id, MAX(depth) AS max_depth
                 FROM hierarchy
                 GROUP BY leaf_id
             )
             SELECT n.id, n.kind, n.name, n.qualified_name, n.file_path,
                    n.start_line, n.end_line, n.start_column, n.end_column,
                    n.docstring, n.signature, n.visibility, n.is_async, n.branches, n.loops, n.returns, n.max_nesting, n.unsafe_blocks, n.unchecked_calls, n.assertions, n.updated_at, n.attrs_start_line, n.parent_id, n.cognitive_complexity, n.distinct_operators, n.distinct_operands, n.total_operators, n.total_operands,
                    ld.max_depth
             FROM leaf_depths ld
             JOIN nodes n ON ld.leaf_id = n.id
             {path_filter}
             ORDER BY ld.max_depth DESC
             LIMIT ?1"
        );

        let op = "get_inheritance_depth";
        let mut rows = self
            .conn()
            .query(&sql, params![limit as i64])
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query inheritance depth: {e}"),
                operation: op.to_string(),
            })?;

        let mut items = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: op.to_string(),
        })? {
            let node = row_to_node(&row).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map row: {e}"),
                operation: op.to_string(),
            })?;
            let depth = row.get::<u64>(28).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read depth column: {e}"),
                operation: op.to_string(),
            })?;
            items.push((node, depth));
        }

        Ok(items)
    }

    /// Returns node kind counts grouped by file or directory prefix.
    ///
    /// If `path_prefix` is provided, only files under that path are included.
    /// Results are grouped by (`file_path`, kind) and ordered by file then count.
    pub async fn get_node_distribution(
        &self,
        path_prefix: Option<&str>,
    ) -> Result<Vec<(String, String, u64)>> {
        let mut sql = String::from("SELECT file_path, kind, COUNT(*) AS cnt FROM nodes");
        if let Some(prefix) = path_prefix {
            sql.push_str(" WHERE ");
            push_path_prefix_filter(&mut sql, "", prefix);
        }
        sql.push_str(" GROUP BY file_path, kind ORDER BY file_path, cnt DESC");

        let op = "get_node_distribution";
        let mut rows = self
            .conn()
            .query(&sql, ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query node distribution: {e}"),
                operation: op.to_string(),
            })?;

        let mut items = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: op.to_string(),
        })? {
            let file_path = row.get::<String>(0).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read file_path: {e}"),
                operation: op.to_string(),
            })?;
            let kind = row.get::<String>(1).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read kind: {e}"),
                operation: op.to_string(),
            })?;
            let count = row.get::<u64>(2).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read count: {e}"),
                operation: op.to_string(),
            })?;
            items.push((file_path, kind, count));
        }

        Ok(items)
    }

    /// Returns all `calls` edges for cycle detection in the call graph.
    ///
    /// Returns `(source_id, target_id)` pairs for every `calls` edge.
    pub async fn get_call_edges(&self, path_prefix: Option<&str>) -> Result<Vec<(String, String)>> {
        let op = "get_call_edges";
        let (sql, param_values): (String, Vec<libsql::Value>) = match path_prefix {
            Some(prefix) => {
                let mut sql = String::from(
                    "SELECT e.source, e.target FROM edges e
                 JOIN nodes n ON e.source = n.id
                 WHERE e.kind = 'calls' AND ",
                );
                push_path_prefix_filter(&mut sql, "n.", prefix);
                (sql, vec![])
            }
            None => (
                "SELECT source, target FROM edges WHERE kind = 'calls'".to_string(),
                vec![],
            ),
        };
        let mut rows = self
            .profiled_query(
                DbOp::GetCallEdges,
                &sql,
                libsql::params_from_iter(param_values),
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query call edges: {e}"),
                operation: op.to_string(),
            })?;

        let mut items = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: op.to_string(),
        })? {
            let source = row.get::<String>(0).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read source: {e}"),
                operation: op.to_string(),
            })?;
            let target = row.get::<String>(1).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read target: {e}"),
                operation: op.to_string(),
            })?;
            items.push((source, target));
        }

        Ok(items)
    }

    /// Returns all `calls` edges with their source line for cycle detection.
    ///
    /// Returns `(source_id, target_id, line)` tuples for every `calls` edge.
    pub async fn get_call_edges_with_lines(
        &self,
        path_prefix: Option<&str>,
    ) -> Result<Vec<(String, String, Option<u32>)>> {
        let op = "get_call_edges_with_lines";
        let (sql, param_values): (String, Vec<libsql::Value>) = match path_prefix {
            Some(prefix) => {
                let mut sql = String::from(
                    "SELECT e.source, e.target, e.line FROM edges e
                 JOIN nodes n ON e.source = n.id
                 WHERE e.kind = 'calls' AND ",
                );
                push_path_prefix_filter(&mut sql, "n.", prefix);
                (sql, vec![])
            }
            None => (
                "SELECT source, target, line FROM edges WHERE kind = 'calls'".to_string(),
                vec![],
            ),
        };
        let mut rows = self
            .conn()
            .query(&sql, libsql::params_from_iter(param_values))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query call edges with lines: {e}"),
                operation: op.to_string(),
            })?;

        let mut items = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: op.to_string(),
        })? {
            let source = row.get::<String>(0).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read source: {e}"),
                operation: op.to_string(),
            })?;
            let target = row.get::<String>(1).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read target: {e}"),
                operation: op.to_string(),
            })?;
            let line = row.get::<u32>(2).ok();
            items.push((source, target, line));
        }

        Ok(items)
    }

    /// Returns functions/methods ranked by a composite complexity score.
    ///
    /// Complexity = `line_count` + (`call_fan_out` * 3) + `call_fan_in`.
    /// Line count reflects size, fan-out reflects cognitive load, fan-in
    /// reflects coupling. Results are ordered by score descending.
    pub async fn get_complexity_ranked(
        &self,
        node_kind: Option<&NodeKind>,
        path_prefix: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(Node, u32, u64, u64, u64)>> {
        debug_assert!(limit > 0, "get_complexity_ranked limit must be positive");
        let mut conditions: Vec<String> = Vec::new();
        let mut param_values: Vec<libsql::Value> = Vec::new();
        let mut param_idx = 1;

        match node_kind {
            Some(nk) => {
                conditions.push(format!("n.kind = ?{param_idx}"));
                param_values.push(libsql::Value::Text(nk.as_str().to_string()));
                param_idx += 1;
            }
            None => {
                conditions.push("n.kind IN ('function', 'method', 'singleton_method')".to_string());
            }
        }
        if let Some(prefix) = path_prefix {
            let mut filter = String::new();
            push_path_prefix_filter(&mut filter, "n.", prefix);
            conditions.push(filter);
        }

        let where_clause = conditions.join(" AND ");
        let sql = format!(
            "SELECT n.id, n.kind, n.name, n.qualified_name, n.file_path,
                    n.start_line, n.end_line, n.start_column, n.end_column,
                    n.docstring, n.signature, n.visibility, n.is_async, n.branches, n.loops, n.returns, n.max_nesting, n.unsafe_blocks, n.unchecked_calls, n.assertions, n.updated_at, n.attrs_start_line, n.parent_id, n.cognitive_complexity, n.distinct_operators, n.distinct_operands, n.total_operators, n.total_operands,
                    (n.end_line - n.start_line + 1) AS lines,
                    COALESCE(out_calls.cnt, 0) AS fan_out,
                    COALESCE(in_calls.cnt, 0) AS fan_in,
                    ((n.end_line - n.start_line + 1) + COALESCE(out_calls.cnt, 0) * 3 + COALESCE(in_calls.cnt, 0)) AS score
             FROM nodes n
             LEFT JOIN (SELECT source, COUNT(*) AS cnt FROM edges WHERE kind = 'calls' GROUP BY source) out_calls ON out_calls.source = n.id
             LEFT JOIN (SELECT target, COUNT(*) AS cnt FROM edges WHERE kind = 'calls' GROUP BY target) in_calls ON in_calls.target = n.id
             WHERE {where_clause}
             ORDER BY score DESC
             LIMIT ?{param_idx}"
        );
        param_values.push(libsql::Value::Integer(limit as i64));

        let op = "get_complexity_ranked";
        let mut rows = self
            .conn()
            .query(&sql, libsql::params_from_iter(param_values))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query complexity ranking: {e}"),
                operation: op.to_string(),
            })?;

        let mut items = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: op.to_string(),
        })? {
            let node = row_to_node(&row).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map row: {e}"),
                operation: op.to_string(),
            })?;
            let lines = row.get::<u32>(28).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read lines: {e}"),
                operation: op.to_string(),
            })?;
            let fan_out = row.get::<u64>(29).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read fan_out: {e}"),
                operation: op.to_string(),
            })?;
            let fan_in = row.get::<u64>(30).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read fan_in: {e}"),
                operation: op.to_string(),
            })?;
            let score = row.get::<u64>(31).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read score: {e}"),
                operation: op.to_string(),
            })?;
            items.push((node, lines, fan_out, fan_in, score));
        }

        Ok(items)
    }

    /// Returns public symbols that are missing docstrings.
    ///
    /// Filters to kinds that conventionally carry per-declaration docs
    /// (functions, methods, types, fields, variants, constants, modules, …).
    /// Excludes `namespace` and `package` because they are aggregators that
    /// almost never carry their own doc — reporting them would drown
    /// actionable items in noise. Checks for `NULL` or empty docstring.
    const DOC_COVERAGE_KINDS: &'static str =
        "'function', 'method', 'singleton_method', 'class', 'interface', 'trait', \
            'struct', 'enum', 'module', 'field', 'enum_variant', 'const', 'static', 'type_alias', \
            'property', 'csharp_property', 'record', 'data_class', 'sealed_class', 'object', \
            'case_class', 'kotlin_object', 'inner_class', 'abstract_method', 'constructor', \
            'struct_method', 'val', 'var', 'mixin', 'extension', 'union', 'typedef'";

    /// Total number of undocumented public symbols matching an optional path prefix.
    pub async fn count_undocumented_public_symbols(
        &self,
        path_prefix: Option<&str>,
    ) -> Result<u64> {
        let kinds = Self::DOC_COVERAGE_KINDS;
        let non_code_filter = non_code_extension_exclusion_sql();
        let path_filter = path_prefix.map(|prefix| {
            let mut filter = String::new();
            push_path_prefix_filter(&mut filter, "", prefix);
            filter
        });
        let sql = match &path_filter {
            Some(path_filter) => format!(
                "SELECT COUNT(*)
                 FROM nodes
                 WHERE visibility = 'public'
                   AND (docstring IS NULL OR docstring = '')
                   AND kind IN ({kinds})
                   {non_code_filter}
                   AND {path_filter}"
            ),
            None => format!(
                "SELECT COUNT(*)
                 FROM nodes
                 WHERE visibility = 'public'
                   AND (docstring IS NULL OR docstring = '')
                   AND kind IN ({kinds})
                   {non_code_filter}"
            ),
        };
        let op = "count_undocumented_public_symbols";
        let mut rows = self
            .conn()
            .query(&sql, ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to count undocumented symbols: {e}"),
                operation: op.to_string(),
            })?;
        match rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read undocumented symbol count: {e}"),
            operation: op.to_string(),
        })? {
            Some(row) => Ok(row.get::<i64>(0).unwrap_or(0).max(0) as u64),
            None => Ok(0),
        }
    }

    pub async fn get_undocumented_public_symbols(
        &self,
        path_prefix: Option<&str>,
        limit: usize,
    ) -> Result<Vec<Node>> {
        let kinds = Self::DOC_COVERAGE_KINDS;

        let non_code_filter = non_code_extension_exclusion_sql();
        let path_filter = path_prefix.map(|prefix| {
            let mut filter = String::new();
            push_path_prefix_filter(&mut filter, "", prefix);
            filter
        });
        let (sql, param_values): (String, Vec<libsql::Value>) = match &path_filter {
            Some(path_filter) => (
                format!(
                    "SELECT id, kind, name, qualified_name, file_path,
                            start_line, end_line, start_column, end_column,
                            docstring, signature, visibility, is_async, branches, loops, returns, max_nesting, unsafe_blocks, unchecked_calls, assertions, updated_at, attrs_start_line, parent_id, cognitive_complexity, distinct_operators, distinct_operands, total_operators, total_operands
                     FROM nodes
                     WHERE visibility = 'public'
                       AND (docstring IS NULL OR docstring = '')
                       AND kind IN ({kinds})
                       {non_code_filter}
                       AND {path_filter}
                     ORDER BY file_path, start_line
                     LIMIT ?1"
                ),
                vec![libsql::Value::Integer(limit as i64)],
            ),
            None => (
                format!(
                    "SELECT id, kind, name, qualified_name, file_path,
                            start_line, end_line, start_column, end_column,
                            docstring, signature, visibility, is_async, branches, loops, returns, max_nesting, unsafe_blocks, unchecked_calls, assertions, updated_at, attrs_start_line, parent_id, cognitive_complexity, distinct_operators, distinct_operands, total_operators, total_operands
                     FROM nodes
                     WHERE visibility = 'public'
                       AND (docstring IS NULL OR docstring = '')
                       AND kind IN ({kinds})
                       {non_code_filter}
                     ORDER BY file_path, start_line
                     LIMIT ?1"
                ),
                vec![libsql::Value::Integer(limit as i64)],
            ),
        };

        let op = "get_undocumented_public_symbols";
        let mut rows = self
            .conn()
            .query(&sql, libsql::params_from_iter(param_values))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query undocumented symbols: {e}"),
                operation: op.to_string(),
            })?;

        collect_rows(&mut rows, row_to_node, op).await
    }

    /// Returns classes/structs ranked by number of contained members
    /// (methods, fields, constructors). Identifies "god classes" with
    /// excessive responsibility.
    pub async fn get_god_classes(
        &self,
        path_prefix: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(Node, u64, u64, u64)>> {
        self.get_god_classes_filtered(path_prefix, limit, None, false)
            .await
    }

    /// Returns classes/structs ranked by contained member count with optional
    /// container `kinds` filtering and data-struct exclusion (`struct` containers
    /// with zero methods).
    pub async fn get_god_classes_filtered(
        &self,
        path_prefix: Option<&str>,
        limit: usize,
        kinds: Option<&[&str]>,
        exclude_data_structs: bool,
    ) -> Result<Vec<(Node, u64, u64, u64)>> {
        let selected_kinds: &[&str] = match kinds {
            Some([]) => {
                return Err(TokenSaveError::Config {
                    message: format!(
                        "god_class `kinds` must not be empty; allowed kinds: {}",
                        DEFAULT_GOD_CLASS_KINDS.join(", ")
                    ),
                });
            }
            Some(requested) => {
                for kind in requested {
                    if !DEFAULT_GOD_CLASS_KINDS.contains(kind) {
                        return Err(TokenSaveError::Config {
                            message: format!(
                                "invalid god_class kind `{kind}`; allowed kinds: {}",
                                DEFAULT_GOD_CLASS_KINDS.join(", ")
                            ),
                        });
                    }
                }
                requested
            }
            None => DEFAULT_GOD_CLASS_KINDS,
        };

        let path_filter = match path_prefix {
            Some(prefix) => {
                let mut f = String::from("AND ");
                push_path_prefix_filter(&mut f, "n.", prefix);
                f
            }
            None => String::new(),
        };

        let kind_placeholders: String = (1..=selected_kinds.len())
            .map(|idx| format!("?{idx}"))
            .collect::<Vec<_>>()
            .join(", ");
        let limit_param_idx = selected_kinds.len() + 1;
        let having_clause = if exclude_data_structs {
            "HAVING NOT (n.kind = 'struct' AND SUM(CASE WHEN c.kind IN ('method', 'singleton_method', 'abstract_method', 'constructor') THEN 1 ELSE 0 END) = 0)"
        } else {
            ""
        };

        // After v9, containment is `nodes.parent_id`, not Contains edges.
        // Join each candidate container directly to its children via parent_id.
        let sql = format!(
            "SELECT n.id, n.kind, n.name, n.qualified_name, n.file_path,
                    n.start_line, n.end_line, n.start_column, n.end_column,
                    n.docstring, n.signature, n.visibility, n.is_async, n.branches, n.loops, n.returns, n.max_nesting, n.unsafe_blocks, n.unchecked_calls, n.assertions, n.updated_at, n.attrs_start_line, n.parent_id, n.cognitive_complexity, n.distinct_operators, n.distinct_operands, n.total_operators, n.total_operands,
                    SUM(CASE WHEN c.kind IN ('method', 'singleton_method', 'abstract_method', 'constructor') THEN 1 ELSE 0 END) AS methods,
                    SUM(CASE WHEN c.kind IN ('field', 'val', 'var') THEN 1 ELSE 0 END) AS fields,
                    COUNT(*) AS total
             FROM nodes n
             JOIN nodes c ON c.parent_id = n.id
             WHERE n.kind IN ({kind_placeholders})
               AND c.kind NOT IN ('annotation_usage', 'decorator', 'use')
               {path_filter}
             GROUP BY n.id
             {having_clause}
             ORDER BY total DESC
             LIMIT ?{limit_param_idx}"
        );

        let mut param_values: Vec<libsql::Value> = selected_kinds
            .iter()
            .map(|kind| libsql::Value::Text((*kind).to_string()))
            .collect();
        param_values.push(libsql::Value::Integer(limit as i64));

        let op = "get_god_classes";
        let mut rows = self
            .conn()
            .query(&sql, libsql::params_from_iter(param_values))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query god classes: {e}"),
                operation: op.to_string(),
            })?;

        let mut items = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read row: {e}"),
            operation: op.to_string(),
        })? {
            let node = row_to_node(&row).map_err(|e| TokenSaveError::Database {
                message: format!("failed to map row: {e}"),
                operation: op.to_string(),
            })?;
            let methods = row.get::<u64>(28).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read methods: {e}"),
                operation: op.to_string(),
            })?;
            let fields = row.get::<u64>(29).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read fields: {e}"),
                operation: op.to_string(),
            })?;
            let total = row.get::<u64>(30).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read total: {e}"),
                operation: op.to_string(),
            })?;
            items.push((node, methods, fields, total));
        }

        Ok(items)
    }

    /// Returns every edge in the database.
    pub async fn get_all_edges(&self) -> Result<Vec<Edge>> {
        let mut rows = self
            .conn()
            .query(
                "SELECT source, target, kind, line, resolved_by FROM edges",
                (),
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query all edges: {e}"),
                operation: "get_all_edges".to_string(),
            })?;

        collect_rows(&mut rows, row_to_edge, "get_all_edges").await
    }

    /// Returns every edge of one kind.
    ///
    /// The predicate belongs in SQL: `calls` is 19,282 of this repository's
    /// 25,580 edges, so a consumer that filters on kind after the fact carries
    /// a quarter of the table for nothing (#418).
    pub async fn get_edges_by_kind(&self, kind: EdgeKind) -> Result<Vec<Edge>> {
        let mut rows = self
            .conn()
            .query(
                "SELECT source, target, kind, line, resolved_by FROM edges WHERE kind = ?1",
                params![kind.as_str()],
            )
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query edges by kind: {e}"),
                operation: "get_edges_by_kind".to_string(),
            })?;

        collect_rows(&mut rows, row_to_edge, "get_edges_by_kind").await
    }

    /// Returns every edge whose kind is in `kinds`.
    ///
    /// Empty `kinds` returns nothing, not everything: a caller asking for no
    /// kinds wants no rows, and silently widening that to the whole table is
    /// how #418's loads got there.
    pub async fn get_edges_by_kinds(&self, kinds: &[EdgeKind]) -> Result<Vec<Edge>> {
        if kinds.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders: Vec<String> = (0..kinds.len()).map(|i| format!("?{}", i + 1)).collect();
        let sql = format!(
            "SELECT source, target, kind, line, resolved_by FROM edges WHERE kind IN ({})",
            placeholders.join(", ")
        );
        let param_values: Vec<libsql::Value> = kinds
            .iter()
            .map(|k| libsql::Value::Text(k.as_str().to_string()))
            .collect();
        let mut rows = self
            .conn()
            .query(&sql, libsql::params_from_iter(param_values))
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query edges by kinds: {e}"),
                operation: "get_edges_by_kinds".to_string(),
            })?;

        collect_rows(&mut rows, row_to_edge, "get_edges_by_kinds").await
    }

    /// Candidate build-variant members: `(group key, node id)` (#481).
    ///
    /// `propagate_variant_edges` used to derive these by loading every node and
    /// every `annotates`/`calls` edge, then filtering in Rust — a whole-graph
    /// pass to find a set that is tiny by construction. On this repository the
    /// grouping keeps 3 groups out of 19,331 nodes, and the pass emitted 0
    /// edges while holding the sync's peak RSS.
    ///
    /// Two languages, two shapes:
    ///
    /// - **Rust** — a callable in a `.rs` file that is the target of an
    ///   `annotates` edge from a `cfg`/`cfg_attr` annotation. The cfg gate is
    ///   what keeps two unrelated impls that share a `qualified_name`
    ///   (`From<A>`/`From<B>`, both named `from`) from being fused, so it is a
    ///   correctness condition rather than an optimisation. Highly selective:
    ///   237 annotated nodes here.
    /// - **Go** — a package-level `function` in a `.go` file. Two such
    ///   declarations can only coexist under build constraints, so >= 2 members
    ///   in a package directory is itself the signal. There is no cfg-equivalent
    ///   to narrow on, so this pre-filters on *name* repeating anywhere, which
    ///   is a superset of the real groups and bounded by duplicate names rather
    ///   than by graph size. The caller does the exact `(directory, name)`
    ///   grouping, since SQLite has no `dirname`.
    ///
    /// Group keys match the ones [`crate::resolution::propagate_variant_edges`]
    /// builds, except that the Go key is completed by the caller.
    pub async fn variant_group_candidates(&self) -> Result<Vec<(String, String)>> {
        let kinds = crate::resolution::CALLABLE_KIND_NAMES
            .iter()
            .map(|k| format!("'{k}'"))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!(
            "SELECT 'rs' || char(1) || n.qualified_name, n.id \
             FROM nodes n \
             JOIN edges e ON e.target = n.id AND e.kind = 'annotates' \
             JOIN nodes a ON a.id = e.source \
             WHERE a.kind = 'annotation_usage' AND a.name IN ('cfg', 'cfg_attr') \
               AND lower(n.file_path) LIKE '%.rs' \
               AND n.kind IN ({kinds})"
        );
        let mut rows = self
            .conn()
            .query(&sql, ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query rust variant candidates: {e}"),
                operation: "variant_group_candidates".to_string(),
            })?;
        let mut out = Vec::new();
        while let Ok(Some(row)) = rows.next().await {
            if let (Ok(key), Ok(id)) = (row.get::<String>(0), row.get::<String>(1)) {
                out.push((key, id));
            }
        }
        Ok(out)
    }

    /// Go package-level functions whose name repeats somewhere in the graph:
    /// `(file_path, name, node id)` (#481).
    ///
    /// A superset of the real Go variant groups — the caller narrows to the
    /// same directory — but bounded by how often a name repeats rather than by
    /// the node count, and three columns rather than a whole `Node`.
    pub async fn go_variant_candidates(&self) -> Result<Vec<(String, String, String)>> {
        let sql = "SELECT file_path, name, id FROM nodes                    WHERE kind = 'function' AND lower(file_path) LIKE '%.go'                      AND name IN (                        SELECT name FROM nodes                        WHERE kind = 'function' AND lower(file_path) LIKE '%.go'                        GROUP BY name HAVING COUNT(*) >= 2                      )";
        let mut rows = self
            .conn()
            .query(sql, ())
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query go variant candidates: {e}"),
                operation: "go_variant_candidates".to_string(),
            })?;
        let mut out = Vec::new();
        while let Ok(Some(row)) = rows.next().await {
            if let (Ok(path), Ok(name), Ok(id)) = (
                row.get::<String>(0),
                row.get::<String>(1),
                row.get::<String>(2),
            ) {
                out.push((path, name, id));
            }
        }
        Ok(out)
    }

    /// Every `calls` edge whose target is one of `targets` (#481).
    ///
    /// Chunked, because SQLite caps a statement at 999 bound parameters and a
    /// large Go corpus can exceed that in variant members alone.
    pub async fn calls_edges_into(&self, targets: &[String]) -> Result<Vec<Edge>> {
        const CHUNK: usize = 900;
        let mut out = Vec::new();
        for chunk in targets.chunks(CHUNK) {
            let placeholders: Vec<String> =
                (0..chunk.len()).map(|i| format!("?{}", i + 1)).collect();
            let sql = format!(
                "SELECT source, target, kind, line, resolved_by FROM edges \
                 WHERE kind = 'calls' AND target IN ({})",
                placeholders.join(", ")
            );
            let values: Vec<libsql::Value> = chunk
                .iter()
                .map(|t| libsql::Value::Text(t.clone()))
                .collect();
            let mut rows = self
                .profiled_query(DbOp::CallsEdgesInto, &sql, libsql::params_from_iter(values))
                .await
                .map_err(|e| TokenSaveError::Database {
                    message: format!("failed to query calls edges into targets: {e}"),
                    operation: "calls_edges_into".to_string(),
                })?;
            out.extend(collect_rows(&mut rows, row_to_edge, "calls_edges_into").await?);
        }
        Ok(out)
    }

    /// Returns `(node_id, in_degree, out_degree)` for the `limit` nodes with the
    /// highest combined degree, computed in SQL.
    ///
    /// The caller wants at most `limit` rows — `tokensave_hotspots` defaults to
    /// 10 and caps at 100 — so materialising every edge to tally degrees in
    /// memory carries the whole table to emit a hundred rows at most (#418).
    ///
    /// A self-edge counts toward neither degree, so a recursive call does not
    /// make a symbol look more connected to the rest of the graph than it is.
    /// This matches the `gini` fan arms, which have always excluded them on the
    /// same reasoning — a recursive call is not a dependant of itself — and
    /// #431 settled the disagreement in their favour. The 405 self-edges in
    /// this repository are all `calls`, 1.6% of 25,636, and excluding them left
    /// the top twelve in identical order.
    ///
    /// Ties are broken by `id`, so equal-degree nodes come back in a fixed
    /// order. The in-memory tally this replaced sorted a `HashMap`'s iteration
    /// order and varied between runs on an unchanged index (#418).
    pub async fn get_top_degree_nodes(&self, limit: usize) -> Result<Vec<(String, u32, u32)>> {
        let sql = "SELECT id, \
                          SUM(inc) AS in_degree, \
                          SUM(outg) AS out_degree \
                   FROM ( \
                     SELECT target AS id, 1 AS inc, 0 AS outg FROM edges \
                       WHERE source <> target \
                     UNION ALL \
                     SELECT source AS id, 0 AS inc, 1 AS outg FROM edges \
                       WHERE source <> target \
                   ) \
                   GROUP BY id \
                   ORDER BY (in_degree + out_degree) DESC, id ASC \
                   LIMIT ?1";
        let mut rows = self
            .conn()
            .query(sql, params![limit as i64])
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to query top-degree nodes: {e}"),
                operation: "get_top_degree_nodes".to_string(),
            })?;

        let mut out = Vec::new();
        while let Some(row) = rows.next().await.map_err(|e| TokenSaveError::Database {
            message: format!("failed to read top-degree row: {e}"),
            operation: "get_top_degree_nodes".to_string(),
        })? {
            let read = |i: i32, what: &str| -> Result<i64> {
                row.get::<i64>(i).map_err(|e| TokenSaveError::Database {
                    message: format!("failed to read {what}: {e}"),
                    operation: "get_top_degree_nodes".to_string(),
                })
            };
            let id = row.get::<String>(0).map_err(|e| TokenSaveError::Database {
                message: format!("failed to read id: {e}"),
                operation: "get_top_degree_nodes".to_string(),
            })?;
            let in_degree = u32::try_from(read(1, "in_degree")?).unwrap_or(u32::MAX);
            let out_degree = u32::try_from(read(2, "out_degree")?).unwrap_or(u32::MAX);
            out.push((id, in_degree, out_degree));
        }
        Ok(out)
    }

    /// Deletes all edges originating from a given source node.
    pub async fn delete_edges_by_source(&self, source_id: &str) -> Result<()> {
        self.conn()
            .execute("DELETE FROM edges WHERE source = ?1", params![source_id])
            .await
            .map_err(|e| TokenSaveError::Database {
                message: format!("failed to delete edges by source: {e}"),
                operation: "delete_edges_by_source".to_string(),
            })?;
        Ok(())
    }

    /// Removes prior resolver answers for a bounded batch before re-resolution.
    /// Null provenance also covers legacy rows, which cannot safely be distinguished
    /// from extractor-written edges and must be preserved.
    pub async fn delete_resolved_edges_for_refs(&self, refs: &[UnresolvedRef]) -> Result<()> {
        if refs.is_empty() {
            return Ok(());
        }
        let statement = self
            .conn()
            .prepare(
                "DELETE FROM edges WHERE source = ?1 AND line = ?2 AND kind = ?3
             AND resolved_by IS NOT NULL
             AND target IN (SELECT id FROM nodes WHERE name = ?4)",
            )
            .await?;
        for reference in refs {
            statement
                .execute(params![
                    reference.from_node_id.as_str(),
                    i64::from(reference.line),
                    reference.reference_kind.as_str(),
                    crate::resolution::simple_ref_name(&reference.reference_name),
                ])
                .await?;
            statement.reset();
        }
        Ok(())
    }

    /// Deletes the `calls` edges that call sites may have produced, each site
    /// given as (caller id, line, callee bare name), so a re-resolution of
    /// every reference at those sites can write them afresh (#597).
    pub async fn delete_call_edges_at_sites(&self, sites: &[(String, u32, String)]) -> Result<()> {
        if sites.is_empty() {
            return Ok(());
        }
        for (source, line, name) in sites {
            self.conn()
                .execute(
                    "DELETE FROM edges
                     WHERE kind = 'calls' AND source = ?1 AND line = ?2
                       AND resolved_by IS NOT NULL
                       AND target IN (SELECT id FROM nodes WHERE name = ?3)",
                    params![source.as_str(), i64::from(*line), name.as_str()],
                )
                .await
                .map_err(|e| TokenSaveError::Database {
                    message: format!("failed to delete call edges at a site: {e}"),
                    operation: "delete_call_edges_at_sites".to_string(),
                })?;
        }
        Ok(())
    }
}
