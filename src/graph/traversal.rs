//! Database-backed traversal, caller/callee expansion, and path searches.
use std::collections::{HashMap, HashSet, VecDeque};
use std::mem;

use crate::db::Database;
use crate::errors::Result;
use crate::profile::{self, Counted, McpPhase};
use crate::types::{
    Edge, EdgeKind, Node, NodeKind, Subgraph, TraversalDirection, TraversalOptions,
};

/// A path through the graph: a sequence of nodes, each paired with the
/// optional edge used to reach it (the first node has `None`).
// Preserve the public path shape: each pair is a node and its incoming edge,
// and callers destructure it directly. Changing this requires an API migration.
pub type GraphPath = Vec<(Node, Option<Edge>)>;

// Local `(node_id, depth)` queues and `(node_id, incoming_edge)` path lists
// mirror this path shape and are destructured immediately; larger traversal
// records use named fields below.

/// The result of a path search that has a work bound.
#[derive(Debug)]
pub struct PathSearch {
    /// The shortest path found, if any.
    pub path: Option<GraphPath>,
    /// True when the search stopped at its node budget. `path` is then
    /// `None`, and that means "not found within the budget", not "no path
    /// exists".
    pub budget_exhausted: bool,
    /// The number of nodes whose edges the search read.
    pub expanded: usize,
}

/// A queued caller/callee visit, including the edge scope of its node.
struct PendingVisit {
    node_id: String,
    depth: usize,
    hierarchy: bool,
}

/// A predecessor and the edge that reached the current node.
struct ParentLink {
    node_id: String,
    edge: Edge,
}

/// One end of a search that runs from both ends of a path.
struct SearchSide {
    /// Nodes reached in the last level, not yet expanded.
    frontier: Vec<String>,
    /// The number of levels expanded.
    depth: usize,
    /// Edges from this side's end to each node it reached.
    distance: HashMap<String, usize>,
    /// For each node reached: the node it was reached from, one step nearer
    /// to this side's end, and the edge between them.
    parent: HashMap<String, ParentLink>,
}

impl SearchSide {
    fn new(end_id: &str) -> Self {
        Self {
            frontier: vec![end_id.to_string()],
            depth: 0,
            distance: HashMap::from([(end_id.to_string(), 0)]),
            parent: HashMap::new(),
        }
    }
}

/// Reported to the profiler as a path is: one row when found, else none.
impl Counted for PathSearch {
    fn rows(&self) -> (u64, u64) {
        (u64::from(self.path.is_some()), 0)
    }
}

/// Performs graph traversal operations on the code graph.
// Keep the established public `graph::traversal` module path rather than
// renaming it to match this type during a behavior-preserving style cleanup.
pub struct GraphTraverser<'a> {
    db: &'a Database,
}

/// True for a node kind that an `instantiates` edge can connect: the same
/// set the resolver accepts as a target for one. Every other kind, which is
/// every function and method, keeps the single-kind query, so a graph with
/// no hierarchy pays nothing for it.
fn is_hierarchy_kind(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Module | NodeKind::Interface | NodeKind::InterfaceType
    )
}

/// The edge kinds a callers or callees step follows from a node.
// This private predicate result is passed directly from `is_hierarchy_kind` or
// `is_hierarchy_node`; no call site passes an ambiguous boolean literal.
fn edge_kinds_for(hierarchy: bool) -> &'static [EdgeKind] {
    if hierarchy {
        &[EdgeKind::Calls, EdgeKind::Instantiates]
    } else {
        &[EdgeKind::Calls]
    }
}

impl<'a> GraphTraverser<'a> {
    /// Whether the start node of a traversal can carry `instantiates` edges.
    /// A node that is not in the graph follows calls only.
    async fn is_hierarchy_node(&self, node_id: &str) -> Result<bool> {
        let nodes = self.db.get_nodes_by_ids(&[node_id.to_string()]).await?;
        Ok(nodes.first().is_some_and(|n| is_hierarchy_kind(&n.kind)))
    }

    /// Creates a new `GraphTraverser` backed by the given database.
    pub fn new(db: &'a Database) -> Self {
        Self { db }
    }

    /// Performs a breadth-first traversal starting from `start_id`.
    ///
    /// Respects the traversal options including max depth, edge kind filter,
    /// node kind filter, direction, and result limit. Returns a `Subgraph`
    /// containing the discovered nodes and the edges used to reach them.
    pub async fn traverse_bfs(&self, start_id: &str, opts: &TraversalOptions) -> Result<Subgraph> {
        self.traverse_bfs_filtered(start_id, opts, |_| true).await
    }

    /// Traverse beyond the seed only through nodes accepted by the membership
    /// predicate. The seed itself is deliberately unfiltered: a build-context
    /// seed may live in a referenced project while its neighbors are in scope.
    pub(crate) async fn traverse_bfs_filtered(
        &self,
        start_id: &str,
        opts: &TraversalOptions,
        contains: impl Fn(&Node) -> bool + Send + Sync,
    ) -> Result<Subgraph> {
        profile::measure(
            McpPhase::GraphTraversal,
            self.traverse_bfs_unprofiled(start_id, opts, contains),
        )
        .await
    }

    /// Unprofiled body of [`Self::traverse_bfs`].
    async fn traverse_bfs_unprofiled(
        &self,
        start_id: &str,
        opts: &TraversalOptions,
        contains: impl Fn(&Node) -> bool,
    ) -> Result<Subgraph> {
        debug_assert!(
            !start_id.is_empty(),
            "traverse_bfs called with empty start_id"
        );
        debug_assert!(
            opts.max_depth > 0,
            "traverse_bfs max_depth must be positive"
        );
        let mut visited: HashSet<String> = HashSet::new();
        let mut result_nodes: Vec<Node> = Vec::new();
        let mut result_edges: Vec<Edge> = Vec::new();
        let mut roots: Vec<String> = Vec::new();

        // Queue holds (node_id, current_depth).
        let mut queue: VecDeque<(String, u32)> = VecDeque::new();

        // Optionally include the start node.
        if let Some(start_node) = self.db.get_node_by_id(start_id).await? {
            visited.insert(start_id.to_string());
            if opts.include_start && Self::node_matches_filter(&start_node, opts) {
                roots.push(start_id.to_string());
                result_nodes.push(start_node);
            }
            queue.push_back((start_id.to_string(), 0));
        } else {
            return Ok(Subgraph {
                nodes: Vec::new(),
                edges: Vec::new(),
                roots: Vec::new(),
            });
        }

        let edge_filter = opts.edge_kinds.as_deref().unwrap_or(&[]);

        while let Some((current_id, depth)) = queue.pop_front() {
            if depth >= opts.max_depth {
                continue;
            }

            if result_nodes.len() >= opts.limit as usize {
                break;
            }

            let mut edges = self
                .get_edges_for_direction(&current_id, edge_filter, &opts.direction)
                .await?;

            // Order `calls` edges ahead of reference/other edges before they
            // seed the FIFO queue. Under a tight `opts.limit`, this lets the
            // subgraph fill with structural call relationships before fanning
            // out to references. Stable so DB order is preserved within a kind.
            // (`contains` edges were denormalized in v9 and are expanded above
            // via `get_children_of`, so they need no ordering here.)
            edges.sort_by_key(|edge| edge_kind_priority(edge.kind));

            let neighbor_ids: Vec<String> = edges
                .iter()
                .map(|edge| Self::neighbor_id(edge, &current_id, &opts.direction))
                .filter(|id| !visited.contains(id))
                .collect();

            if neighbor_ids.is_empty() {
                continue;
            }

            let neighbor_nodes = self.db.get_nodes_by_ids(&neighbor_ids).await?;
            let neighbor_map: HashMap<String, Node> = neighbor_nodes
                .into_iter()
                .map(|n| (n.id.clone(), n))
                .collect();

            for edge in edges {
                let neighbor_id = Self::neighbor_id(&edge, &current_id, &opts.direction);

                if visited.contains(&neighbor_id) {
                    continue;
                }

                let Some(neighbor_node) =
                    neighbor_map.get(&neighbor_id).filter(|node| contains(node))
                else {
                    continue;
                };

                visited.insert(neighbor_id.clone());

                if Self::node_matches_filter(neighbor_node, opts) {
                    if opts.direction == TraversalDirection::Incoming
                        && is_container_kind(&neighbor_node.kind)
                    {
                        // Children are now queried via parent_id, not via
                        // outgoing Contains edges (denormalized in v9).
                        // Synthesize Contains-shaped Edge values so callers
                        // that inspect `result_edges` see the same shape.
                        let children = self.db.get_children_of(&neighbor_id).await?;
                        for child in children {
                            if contains(&child) && !visited.contains(&child.id) {
                                visited.insert(child.id.clone());
                                result_edges.push(Edge {
                                    source: neighbor_id.clone(),
                                    target: child.id.clone(),
                                    kind: EdgeKind::Contains,
                                    line: None,
                                    resolved_by: None,
                                });
                                queue.push_back((child.id, depth + 1));
                            }
                        }
                    }

                    result_nodes.push(neighbor_node.clone());
                    result_edges.push(edge);
                    queue.push_back((neighbor_id, depth + 1));

                    if result_nodes.len() >= opts.limit as usize {
                        break;
                    }
                } else {
                    result_edges.push(edge);
                    queue.push_back((neighbor_id, depth + 1));
                }
            }
        }

        Ok(Subgraph {
            nodes: result_nodes,
            edges: result_edges,
            roots,
        })
    }

    /// Performs a depth-first traversal starting from `start_id`.
    ///
    /// Respects the traversal options including max depth, edge kind filter,
    /// node kind filter, direction, and result limit. Returns a `Subgraph`
    /// containing the discovered nodes and edges.
    ///
    /// Uses an iterative approach with an explicit stack to avoid async
    /// recursion issues.
    pub async fn traverse_dfs(&self, start_id: &str, opts: &TraversalOptions) -> Result<Subgraph> {
        profile::measure(
            McpPhase::GraphTraversal,
            self.traverse_dfs_unprofiled(start_id, opts),
        )
        .await
    }

    /// Unprofiled body of [`Self::traverse_dfs`].
    async fn traverse_dfs_unprofiled(
        &self,
        start_id: &str,
        opts: &TraversalOptions,
    ) -> Result<Subgraph> {
        debug_assert!(
            !start_id.is_empty(),
            "traverse_dfs called with empty start_id"
        );
        debug_assert!(
            opts.max_depth > 0,
            "traverse_dfs max_depth must be positive"
        );
        let mut visited: HashSet<String> = HashSet::new();
        let mut result_nodes: Vec<Node> = Vec::new();
        let mut result_edges: Vec<Edge> = Vec::new();
        let mut roots: Vec<String> = Vec::new();

        if let Some(start_node) = self.db.get_node_by_id(start_id).await? {
            visited.insert(start_id.to_string());
            if opts.include_start && Self::node_matches_filter(&start_node, opts) {
                roots.push(start_id.to_string());
                result_nodes.push(start_node);
            }
        } else {
            return Ok(Subgraph {
                nodes: Vec::new(),
                edges: Vec::new(),
                roots: Vec::new(),
            });
        }

        let edge_filter = opts.edge_kinds.as_deref().unwrap_or(&[]);

        // Iterative DFS using an explicit stack of (node_id, depth).
        let mut stack: Vec<(String, u32)> = vec![(start_id.to_string(), 0)];

        while let Some((current_id, depth)) = stack.pop() {
            if depth >= opts.max_depth {
                continue;
            }

            if result_nodes.len() >= opts.limit as usize {
                break;
            }

            let edges = self
                .get_edges_for_direction(&current_id, edge_filter, &opts.direction)
                .await?;

            let neighbor_ids: Vec<String> = edges
                .iter()
                .map(|edge| Self::neighbor_id(edge, &current_id, &opts.direction))
                .filter(|id| !visited.contains(id))
                .collect();

            if neighbor_ids.is_empty() {
                continue;
            }

            let neighbor_nodes = self.db.get_nodes_by_ids(&neighbor_ids).await?;
            let neighbor_map: HashMap<String, Node> = neighbor_nodes
                .into_iter()
                .map(|n| (n.id.clone(), n))
                .collect();

            for edge in edges {
                let neighbor_id = Self::neighbor_id(&edge, &current_id, &opts.direction);

                if visited.contains(&neighbor_id) {
                    continue;
                }

                let Some(neighbor_node) = neighbor_map.get(&neighbor_id) else {
                    continue;
                };

                visited.insert(neighbor_id.clone());

                if Self::node_matches_filter(neighbor_node, opts) {
                    result_nodes.push(neighbor_node.clone());
                    result_edges.push(edge);
                    stack.push((neighbor_id, depth + 1));

                    if result_nodes.len() >= opts.limit as usize {
                        break;
                    }
                } else {
                    result_edges.push(edge);
                    stack.push((neighbor_id, depth + 1));
                }
            }
        }

        Ok(Subgraph {
            nodes: result_nodes,
            edges: result_edges,
            roots,
        })
    }

    /// Gets all nodes that call the given node, up to `max_depth` levels.
    ///
    /// Follows incoming `Calls` edges to find callers transitively.
    pub async fn get_callers(&self, node_id: &str, max_depth: usize) -> Result<Vec<(Node, Edge)>> {
        Ok(self
            .get_callers_with_depth(node_id, max_depth)
            .await?
            .into_iter()
            .map(|(node, edge, _depth)| (node, edge))
            .collect())
    }

    // The public caller tuples below are shared with TokenSave and MCP handlers;
    // keep their documented field order rather than breaking callers for style.
    // Private queued visits and predecessor records use named fields instead.

    /// Like [`get_callers`], but each result carries the BFS depth at which the
    /// caller was reached: `1` for a direct caller, `2` for a caller of a direct
    /// caller, and so on. Lets callers distinguish direct from transitive
    /// results instead of flattening every hop into one undifferentiated list.
    ///
    /// [`get_callers`]: Self::get_callers
    pub async fn get_callers_with_depth(
        &self,
        node_id: &str,
        max_depth: usize,
    ) -> Result<Vec<(Node, Edge, usize)>> {
        profile::measure(
            McpPhase::GraphTraversal,
            self.get_callers_with_depth_unprofiled(node_id, max_depth),
        )
        .await
    }

    /// Unprofiled body of [`Self::get_callers_with_depth`].
    async fn get_callers_with_depth_unprofiled(
        &self,
        node_id: &str,
        max_depth: usize,
    ) -> Result<Vec<(Node, Edge, usize)>> {
        debug_assert!(!node_id.is_empty(), "get_callers called with empty node_id");
        debug_assert!(max_depth > 0, "get_callers max_depth must be positive");
        let mut results: Vec<(Node, Edge, usize)> = Vec::new();
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(node_id.to_string());

        let mut queue: VecDeque<PendingVisit> = VecDeque::new();
        queue.push_back(PendingVisit {
            node_id: node_id.to_string(),
            depth: 0,
            hierarchy: self.is_hierarchy_node(node_id).await?,
        });

        while let Some(PendingVisit {
            node_id: current_id,
            depth,
            hierarchy,
        }) = queue.pop_front()
        {
            if depth >= max_depth {
                continue;
            }

            let edges = self
                .db
                .get_incoming_edges(&current_id, edge_kinds_for(hierarchy))
                .await?;

            let caller_ids: Vec<String> = edges
                .iter()
                .map(|e| e.source.clone())
                .filter(|id| !visited.contains(id))
                .collect();

            if caller_ids.is_empty() {
                continue;
            }

            let caller_nodes = self.db.get_nodes_by_ids(&caller_ids).await?;
            let caller_map: HashMap<String, Node> = caller_nodes
                .into_iter()
                .map(|n| (n.id.clone(), n))
                .collect();

            for edge in edges {
                let caller_id = &edge.source;
                if visited.contains(caller_id) {
                    continue;
                }

                if let Some(caller_node) = caller_map.get(caller_id) {
                    visited.insert(caller_id.clone());
                    queue.push_back(PendingVisit {
                        node_id: caller_id.clone(),
                        depth: depth + 1,
                        hierarchy: is_hierarchy_kind(&caller_node.kind),
                    });
                    // `depth` is the hop count of `current_id`; the caller we
                    // just found is one hop further out.
                    results.push((caller_node.clone(), edge, depth + 1));
                }
            }
        }

        Ok(results)
    }

    /// Traverses callers while resolving generic calls to a concrete trait impl
    /// in the first incoming-edge query. The optional string identifies the
    /// trait method through which the caller dispatches.
    pub async fn get_callers_with_dispatch_depth(
        &self,
        node_id: &str,
        max_depth: usize,
    ) -> Result<Vec<(Node, Edge, usize, Option<String>)>> {
        profile::measure(
            McpPhase::GraphTraversal,
            self.get_callers_with_dispatch_depth_unprofiled(node_id, max_depth),
        )
        .await
    }

    /// Unprofiled body of [`Self::get_callers_with_dispatch_depth`].
    async fn get_callers_with_dispatch_depth_unprofiled(
        &self,
        node_id: &str,
        max_depth: usize,
    ) -> Result<Vec<(Node, Edge, usize, Option<String>)>> {
        debug_assert!(!node_id.is_empty(), "get_callers called with empty node_id");
        debug_assert!(max_depth > 0, "get_callers max_depth must be positive");
        let mut results: Vec<(Node, Edge, usize, Option<String>)> = Vec::new();
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(node_id.to_string());

        let mut queue: VecDeque<PendingVisit> = VecDeque::new();
        queue.push_back(PendingVisit {
            node_id: node_id.to_string(),
            depth: 0,
            hierarchy: self.is_hierarchy_node(node_id).await?,
        });

        while let Some(PendingVisit {
            node_id: current_id,
            depth,
            hierarchy,
        }) = queue.pop_front()
        {
            if depth >= max_depth {
                continue;
            }
            let edges = self
                .db
                .get_incoming_edges(&current_id, edge_kinds_for(hierarchy))
                .await?;
            let caller_ids: HashSet<String> = edges
                .iter()
                .map(|edge| edge.source.clone())
                .filter(|id| !visited.contains(id))
                .collect();
            let caller_nodes = if caller_ids.is_empty() {
                Vec::new()
            } else {
                self.db
                    .get_nodes_by_ids(&caller_ids.into_iter().collect::<Vec<_>>())
                    .await?
            };
            let caller_map: HashMap<String, Node> = caller_nodes
                .into_iter()
                .map(|node| (node.id.clone(), node))
                .collect();

            for edge in edges {
                let caller_id = &edge.source;
                if visited.contains(caller_id) {
                    continue;
                }
                if let Some(caller_node) = caller_map.get(caller_id) {
                    visited.insert(caller_id.clone());
                    queue.push_back(PendingVisit {
                        node_id: caller_id.clone(),
                        depth: depth + 1,
                        hierarchy: is_hierarchy_kind(&caller_node.kind),
                    });
                    results.push((caller_node.clone(), edge, depth + 1, None));
                }
            }

            if depth == 0 {
                for (caller, edge, dispatch_from, has_upstream) in
                    self.db.cached_trait_dispatch_callers(&current_id)
                {
                    if visited.contains(&caller.id) {
                        if let Some(existing) = results
                            .iter_mut()
                            .find(|(node, _, _, _)| node.id == caller.id)
                        {
                            existing.3 = Some(dispatch_from);
                        }
                        continue;
                    }
                    visited.insert(caller.id.clone());
                    if has_upstream {
                        queue.push_back(PendingVisit {
                            node_id: caller.id.clone(),
                            depth: depth + 1,
                            hierarchy: is_hierarchy_kind(&caller.kind),
                        });
                    }
                    results.push((caller, edge, depth + 1, Some(dispatch_from)));
                }
            }
        }
        Ok(results)
    }

    /// Gets all nodes that the given node calls, up to `max_depth` levels.
    ///
    /// Follows outgoing `Calls` edges to find callees transitively.
    pub async fn get_callees(&self, node_id: &str, max_depth: usize) -> Result<Vec<(Node, Edge)>> {
        profile::measure(
            McpPhase::GraphTraversal,
            self.get_callees_unprofiled(node_id, max_depth),
        )
        .await
    }

    /// Unprofiled body of [`Self::get_callees`].
    async fn get_callees_unprofiled(
        &self,
        node_id: &str,
        max_depth: usize,
    ) -> Result<Vec<(Node, Edge)>> {
        debug_assert!(!node_id.is_empty(), "get_callees called with empty node_id");
        debug_assert!(max_depth > 0, "get_callees max_depth must be positive");
        let mut results: Vec<(Node, Edge)> = Vec::new();
        let mut visited: HashSet<String> = HashSet::new();
        visited.insert(node_id.to_string());

        let mut queue: VecDeque<PendingVisit> = VecDeque::new();
        queue.push_back(PendingVisit {
            node_id: node_id.to_string(),
            depth: 0,
            hierarchy: self.is_hierarchy_node(node_id).await?,
        });

        while let Some(PendingVisit {
            node_id: current_id,
            depth,
            hierarchy,
        }) = queue.pop_front()
        {
            if depth >= max_depth {
                continue;
            }

            let edges = self
                .db
                .get_outgoing_edges(&current_id, edge_kinds_for(hierarchy))
                .await?;

            let callee_ids: Vec<String> = edges
                .iter()
                .map(|e| e.target.clone())
                .filter(|id| !visited.contains(id))
                .collect();

            if callee_ids.is_empty() {
                continue;
            }

            let callee_nodes = self.db.get_nodes_by_ids(&callee_ids).await?;
            let callee_map: HashMap<String, Node> = callee_nodes
                .into_iter()
                .map(|n| (n.id.clone(), n))
                .collect();

            for edge in edges {
                let callee_id = &edge.target;
                if visited.contains(callee_id) {
                    continue;
                }

                if let Some(callee_node) = callee_map.get(callee_id) {
                    visited.insert(callee_id.clone());
                    queue.push_back(PendingVisit {
                        node_id: callee_id.clone(),
                        depth: depth + 1,
                        hierarchy: is_hierarchy_kind(&callee_node.kind),
                    });
                    results.push((callee_node.clone(), edge));
                }
            }
        }

        Ok(results)
    }

    /// Computes the impact radius of a node: all nodes that directly or
    /// indirectly reference or call this node.
    ///
    /// Performs a BFS over incoming edges of all kinds up to `max_depth`.
    pub async fn get_impact_radius(&self, node_id: &str, max_depth: usize) -> Result<Subgraph> {
        debug_assert!(
            !node_id.is_empty(),
            "get_impact_radius called with empty node_id"
        );
        debug_assert!(
            max_depth > 0,
            "get_impact_radius max_depth must be positive"
        );
        let opts = TraversalOptions {
            max_depth: max_depth as u32,
            edge_kinds: None,
            node_kinds: None,
            direction: TraversalDirection::Incoming,
            limit: u32::MAX,
            include_start: true,
        };
        self.traverse_bfs(node_id, &opts).await
    }

    /// Same as `get_impact_radius` but seeded from many nodes with a shared
    /// `visited` set. Avoids the quadratic re-traversal that happens when
    /// callers loop `get_impact_radius` per modified symbol — diamond
    /// dependencies (one downstream node reachable from many sources) get
    /// walked once instead of N times.
    ///
    /// Returns every reachable node, including the seeds themselves.
    pub async fn get_impact_radius_multi(
        &self,
        seed_ids: &[String],
        max_depth: usize,
    ) -> Result<Vec<Node>> {
        profile::measure(
            McpPhase::GraphTraversal,
            self.get_impact_radius_multi_unprofiled(seed_ids, max_depth),
        )
        .await
    }

    /// Unprofiled body of [`Self::get_impact_radius_multi`].
    async fn get_impact_radius_multi_unprofiled(
        &self,
        seed_ids: &[String],
        max_depth: usize,
    ) -> Result<Vec<Node>> {
        debug_assert!(
            max_depth > 0,
            "get_impact_radius_multi max_depth must be positive"
        );
        if seed_ids.is_empty() {
            return Ok(Vec::new());
        }

        let mut visited: HashSet<String> = seed_ids.iter().cloned().collect();
        let seed_nodes = self.db.get_nodes_by_ids(seed_ids).await?;
        let mut result_nodes: Vec<Node> = seed_nodes;
        let mut queue: VecDeque<(String, usize)> =
            seed_ids.iter().map(|id| (id.clone(), 0usize)).collect();

        while let Some((current_id, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            let edges = self.db.get_incoming_edges(&current_id, &[]).await?;
            let neighbor_ids: Vec<String> = edges
                .into_iter()
                .map(|e| e.source)
                .filter(|id| visited.insert(id.clone()))
                .collect();
            if neighbor_ids.is_empty() {
                continue;
            }
            let neighbor_nodes = self.db.get_nodes_by_ids(&neighbor_ids).await?;
            for node in neighbor_nodes {
                queue.push_back((node.id.clone(), depth + 1));
                result_nodes.push(node);
            }
        }

        Ok(result_nodes)
    }

    /// Builds a bidirectional call graph around a node.
    ///
    /// Combines BFS over outgoing `Calls` edges (callees) and BFS over
    /// incoming `Calls` edges (callers) up to the specified `depth`.
    pub async fn get_call_graph(&self, node_id: &str, depth: usize) -> Result<Subgraph> {
        debug_assert!(
            !node_id.is_empty(),
            "get_call_graph called with empty node_id"
        );
        debug_assert!(depth > 0, "get_call_graph depth must be positive");
        // Outgoing (callees)
        let outgoing_opts = TraversalOptions {
            max_depth: depth as u32,
            edge_kinds: Some(vec![EdgeKind::Calls]),
            node_kinds: None,
            direction: TraversalDirection::Outgoing,
            limit: u32::MAX,
            include_start: true,
        };
        let outgoing_sub = self.traverse_bfs(node_id, &outgoing_opts).await?;

        // Incoming (callers)
        let incoming_opts = TraversalOptions {
            max_depth: depth as u32,
            edge_kinds: Some(vec![EdgeKind::Calls]),
            node_kinds: None,
            direction: TraversalDirection::Incoming,
            limit: u32::MAX,
            include_start: false,
        };
        let incoming_sub = self.traverse_bfs(node_id, &incoming_opts).await?;

        // Merge the two subgraphs, deduplicating nodes by ID.
        let mut seen_nodes: HashSet<String> = HashSet::new();
        let mut nodes: Vec<Node> = Vec::new();
        let mut edges: Vec<Edge> = Vec::new();
        let roots = outgoing_sub.roots;

        for node in outgoing_sub.nodes {
            if seen_nodes.insert(node.id.clone()) {
                nodes.push(node);
            }
        }
        for node in incoming_sub.nodes {
            if seen_nodes.insert(node.id.clone()) {
                nodes.push(node);
            }
        }

        // Deduplicate edges by (source, target, kind).
        let mut seen_edges: HashSet<(String, String, String)> = HashSet::new();
        let combined_edges = outgoing_sub.edges.into_iter().chain(incoming_sub.edges);
        for edge in combined_edges {
            let key = (
                edge.source.clone(),
                edge.target.clone(),
                edge.kind.as_str().to_string(),
            );
            if seen_edges.insert(key) {
                edges.push(edge);
            }
        }

        Ok(Subgraph {
            nodes,
            edges,
            roots,
        })
    }

    /// Discovers the type hierarchy around a node by following `Implements` edges.
    ///
    /// Follows both outgoing (traits this node implements) and incoming
    /// (nodes that implement this trait) `Implements` edges.
    pub async fn get_type_hierarchy(&self, node_id: &str) -> Result<Subgraph> {
        debug_assert!(
            !node_id.is_empty(),
            "get_type_hierarchy called with empty node_id"
        );
        let opts = TraversalOptions {
            max_depth: 10,
            edge_kinds: Some(vec![EdgeKind::Implements]),
            node_kinds: None,
            direction: TraversalDirection::Both,
            limit: u32::MAX,
            include_start: true,
        };
        self.traverse_bfs(node_id, &opts).await
    }

    /// Finds the shortest path between two nodes using BFS.
    ///
    /// If `edge_kinds` is empty, all edge types are followed. Returns `None`
    /// if no path exists. The returned path includes the start and end nodes
    /// with the edges connecting them.
    pub async fn find_path(
        &self,
        from_id: &str,
        to_id: &str,
        edge_kinds: &[EdgeKind],
    ) -> Result<Option<GraphPath>> {
        profile::measure(
            McpPhase::GraphTraversal,
            self.find_path_unprofiled(from_id, to_id, edge_kinds),
        )
        .await
    }

    /// Unprofiled body of [`Self::find_path`]: a search without bounds.
    async fn find_path_unprofiled(
        &self,
        from_id: &str,
        to_id: &str,
        edge_kinds: &[EdgeKind],
    ) -> Result<Option<GraphPath>> {
        Ok(self
            .find_path_bounded_unprofiled(from_id, to_id, edge_kinds, usize::MAX, usize::MAX)
            .await?
            .path)
    }

    /// Finds the shortest path between two nodes, following edges in both
    /// directions, within two bounds.
    ///
    /// `max_depth` is the longest path, in edges. `max_expanded` is the
    /// number of nodes whose edges the search may read: a well-connected
    /// node has many neighbors in both directions, so depth alone does not
    /// bound the work. When the search stops at `max_expanded`, the result
    /// says so, because "not found" then does not mean "not connected".
    ///
    /// If `edge_kinds` is empty, all edge types are followed.
    pub async fn find_path_bounded(
        &self,
        from_id: &str,
        to_id: &str,
        edge_kinds: &[EdgeKind],
        max_depth: usize,
        max_expanded: usize,
    ) -> Result<PathSearch> {
        profile::measure(
            McpPhase::GraphTraversal,
            self.find_path_bounded_unprofiled(from_id, to_id, edge_kinds, max_depth, max_expanded),
        )
        .await
    }

    /// Unprofiled body of [`Self::find_path_bounded`].
    ///
    /// The search runs from both ends and expands one whole level at a time,
    /// always on the side with the smaller frontier. A search from one end
    /// reads every node within the path length of the start; two searches
    /// that meet in the middle each go half as far, and so read far fewer
    /// nodes for the same path.
    async fn find_path_bounded_unprofiled(
        &self,
        from_id: &str,
        to_id: &str,
        edge_kinds: &[EdgeKind],
        max_depth: usize,
        max_expanded: usize,
    ) -> Result<PathSearch> {
        debug_assert!(!from_id.is_empty(), "find_path called with empty from_id");
        debug_assert!(!to_id.is_empty(), "find_path called with empty to_id");
        if from_id == to_id {
            let path = self
                .db
                .get_node_by_id(from_id)
                .await?
                .map(|node| vec![(node, None)]);
            return Ok(PathSearch {
                path,
                budget_exhausted: false,
                expanded: 0,
            });
        }

        let mut from_side = SearchSide::new(from_id);
        let mut to_side = SearchSide::new(to_id);
        let mut expanded = 0usize;
        let not_found = |budget_exhausted: bool, expanded: usize| PathSearch {
            path: None,
            budget_exhausted,
            expanded,
        };

        // The node where the two sides met on the shortest path so far, with
        // that path's length in edges.
        let mut meeting: Option<(String, usize)> = None;
        while meeting.is_none() {
            // A side with nothing left to expand has read its whole
            // component, and the other end is not in it.
            if from_side.frontier.is_empty() || to_side.frontier.is_empty() {
                return Ok(not_found(false, expanded));
            }
            // Every path still to be found is longer than the two depths
            // together.
            if from_side.depth + to_side.depth >= max_depth {
                return Ok(not_found(false, expanded));
            }
            let (side, other) = if from_side.frontier.len() <= to_side.frontier.len() {
                (&mut from_side, &to_side)
            } else {
                (&mut to_side, &from_side)
            };

            // Expand the whole level before the search stops: the first
            // meeting is not always on the shortest path, but the shortest
            // of one level's meetings is.
            let level = mem::take(&mut side.frontier);
            for current_id in level {
                if expanded >= max_expanded {
                    return Ok(not_found(true, expanded));
                }
                expanded += 1;

                // The neighbor of an outgoing edge is its target, of an
                // incoming edge its source.
                let outgoing = self.db.get_outgoing_edges(&current_id, edge_kinds).await?;
                let incoming = self.db.get_incoming_edges(&current_id, edge_kinds).await?;
                let neighbors = outgoing
                    .into_iter()
                    .map(|edge| (edge.target.clone(), edge))
                    .chain(incoming.into_iter().map(|edge| (edge.source.clone(), edge)));
                for (neighbor, edge) in neighbors {
                    if side.distance.contains_key(&neighbor) {
                        continue;
                    }
                    let distance = side.depth + 1;
                    side.distance.insert(neighbor.clone(), distance);
                    side.parent.insert(
                        neighbor.clone(),
                        ParentLink {
                            node_id: current_id.clone(),
                            edge,
                        },
                    );
                    if let Some(other_distance) = other.distance.get(&neighbor) {
                        let length = distance + other_distance;
                        if meeting.as_ref().is_none_or(|(_, best)| length < *best) {
                            meeting = Some((neighbor.clone(), length));
                        }
                    }
                    side.frontier.push(neighbor);
                }
            }
            side.depth += 1;
        }
        let Some((meeting_id, length)) = meeting else {
            return Ok(not_found(false, expanded));
        };
        if length > max_depth {
            return Ok(not_found(false, expanded));
        }

        // From the meeting node back to the start, then reversed: each step
        // carries the edge that leads to it from the step before.
        let mut path_ids: Vec<(String, Option<Edge>)> = Vec::new();
        let mut current = meeting_id.clone();
        while let Some(ParentLink {
            node_id: parent,
            edge,
        }) = from_side.parent.remove(&current)
        {
            path_ids.push((current, Some(edge)));
            current = parent;
        }
        path_ids.push((current, None));
        path_ids.reverse();
        // From the meeting node on to the end.
        let mut current = meeting_id;
        while let Some(ParentLink {
            node_id: next,
            edge,
        }) = to_side.parent.remove(&current)
        {
            path_ids.push((next.clone(), Some(edge)));
            current = next;
        }

        // Resolve node IDs to actual Node objects.
        let mut path: Vec<(Node, Option<Edge>)> = Vec::new();
        for (id, edge) in path_ids {
            if let Some(node) = self.db.get_node_by_id(&id).await? {
                path.push((node, edge));
            }
        }

        Ok(PathSearch {
            path: Some(path),
            budget_exhausted: false,
            expanded,
        })
    }

    /// Finds the shortest *directed* path from `from_id` to `to_id`, following
    /// only outgoing edges of the given kinds. `max_depth` bounds the BFS so a
    /// runaway call graph can't OOM us. Returns `None` if no path exists.
    ///
    /// Use this for "call chain from A to B" semantics: BFS expands only along
    /// edges where A is the source, which models actual flow of execution. The
    /// older `find_path` does a bidirectional walk that's right for "are these
    /// connected at all" but wrong for directed-chain queries.
    pub async fn find_path_directed(
        &self,
        from_id: &str,
        to_id: &str,
        edge_kinds: &[EdgeKind],
        max_depth: usize,
    ) -> Result<Option<GraphPath>> {
        profile::measure(
            McpPhase::GraphTraversal,
            self.find_path_directed_unprofiled(from_id, to_id, edge_kinds, max_depth),
        )
        .await
    }

    /// Unprofiled body of [`Self::find_path_directed`].
    async fn find_path_directed_unprofiled(
        &self,
        from_id: &str,
        to_id: &str,
        edge_kinds: &[EdgeKind],
        max_depth: usize,
    ) -> Result<Option<GraphPath>> {
        debug_assert!(!from_id.is_empty(), "find_path_directed: empty from_id");
        debug_assert!(!to_id.is_empty(), "find_path_directed: empty to_id");
        if from_id == to_id {
            if let Some(node) = self.db.get_node_by_id(from_id).await? {
                return Ok(Some(vec![(node, None)]));
            }
            return Ok(None);
        }

        let mut parent_map: HashMap<String, ParentLink> = HashMap::new();
        let mut visited: HashSet<String> = HashSet::new();
        let mut queue: VecDeque<(String, usize)> = VecDeque::new();
        visited.insert(from_id.to_string());
        queue.push_back((from_id.to_string(), 0));

        let mut found = false;
        while let Some((current_id, depth)) = queue.pop_front() {
            if depth >= max_depth {
                continue;
            }
            let outgoing = self.db.get_outgoing_edges(&current_id, edge_kinds).await?;
            for edge in outgoing {
                let neighbor = edge.target.clone();
                if visited.contains(&neighbor) {
                    continue;
                }
                visited.insert(neighbor.clone());
                let is_target = neighbor == to_id;
                parent_map.insert(
                    neighbor.clone(),
                    ParentLink {
                        node_id: current_id.clone(),
                        edge,
                    },
                );
                if is_target {
                    found = true;
                    break;
                }
                queue.push_back((neighbor, depth + 1));
            }
            if found {
                break;
            }
        }

        if !found {
            return Ok(None);
        }

        let mut path_ids: Vec<(String, Option<Edge>)> = Vec::new();
        let mut current = to_id.to_string();
        while current != from_id {
            if let Some(ParentLink {
                node_id: parent,
                edge,
            }) = parent_map.remove(&current)
            {
                path_ids.push((current, Some(edge)));
                current = parent;
            } else {
                return Ok(None);
            }
        }
        path_ids.push((from_id.to_string(), None));
        path_ids.reverse();

        let mut path: Vec<(Node, Option<Edge>)> = Vec::new();
        for (id, edge) in path_ids {
            if let Some(node) = self.db.get_node_by_id(&id).await? {
                path.push((node, edge));
            }
        }
        Ok(Some(path))
    }

    // -----------------------------------------------------------------------
    // Private helpers
    // -----------------------------------------------------------------------

    /// Gets edges from the database according to the traversal direction.
    async fn get_edges_for_direction(
        &self,
        node_id: &str,
        edge_kinds: &[EdgeKind],
        direction: &TraversalDirection,
    ) -> Result<Vec<Edge>> {
        match direction {
            TraversalDirection::Outgoing => self.db.get_outgoing_edges(node_id, edge_kinds).await,
            TraversalDirection::Incoming => self.db.get_incoming_edges(node_id, edge_kinds).await,
            TraversalDirection::Both => {
                let mut edges = self.db.get_outgoing_edges(node_id, edge_kinds).await?;
                edges.extend(self.db.get_incoming_edges(node_id, edge_kinds).await?);
                Ok(edges)
            }
        }
    }

    /// Returns the neighbor node ID from an edge, depending on direction.
    ///
    /// For outgoing: the neighbor is `edge.target`.
    /// For incoming: the neighbor is `edge.source`.
    /// For both: whichever end is not `current_id`.
    fn neighbor_id(edge: &Edge, current_id: &str, direction: &TraversalDirection) -> String {
        match direction {
            TraversalDirection::Outgoing => edge.target.clone(),
            TraversalDirection::Incoming => edge.source.clone(),
            TraversalDirection::Both => {
                if edge.source == current_id {
                    edge.target.clone()
                } else {
                    edge.source.clone()
                }
            }
        }
    }

    /// Checks whether a node passes the optional `node_kinds` filter.
    fn node_matches_filter(node: &Node, opts: &TraversalOptions) -> bool {
        if let Some(ref kinds) = opts.node_kinds {
            if !kinds.is_empty() {
                return kinds.contains(&node.kind);
            }
        }
        true
    }
}

/// BFS/DFS visitation priority for an edge kind: lower is visited first.
///
/// `Calls` edges (structural call relationships) are prioritized over
/// reference and other edges so a budget-limited traversal fills with call
/// structure before fanning out to weaker references. `Contains` edges were
/// denormalized in v9 (children come via `parent_id`) and do not flow through
/// this path, so they are grouped with the default tier.
fn edge_kind_priority(kind: EdgeKind) -> u8 {
    match kind {
        EdgeKind::Calls => 0,
        _ => 1,
    }
}

/// Returns true if a node kind is a container that can hold child symbols.
fn is_container_kind(kind: &NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Class
            | NodeKind::Struct
            | NodeKind::Trait
            | NodeKind::Interface
            | NodeKind::Module
            | NodeKind::Impl
            | NodeKind::Enum
    )
}

#[cfg(test)]
mod hierarchy_edge_kinds {
    use super::*;

    /// A function or method keeps the single-kind query, so a graph with no
    /// `instantiates` edges pays nothing for the hierarchy rule.
    #[test]
    fn only_hierarchy_kinds_follow_instantiates() {
        assert!(is_hierarchy_kind(&NodeKind::Module));
        assert!(is_hierarchy_kind(&NodeKind::Interface));
        assert!(is_hierarchy_kind(&NodeKind::InterfaceType));
        for kind in [
            NodeKind::Function,
            NodeKind::Method,
            NodeKind::Class,
            NodeKind::Struct,
            NodeKind::Package,
        ] {
            assert!(!is_hierarchy_kind(&kind), "{kind:?}");
        }
        assert_eq!(edge_kinds_for(false), &[EdgeKind::Calls]);
        assert_eq!(
            edge_kinds_for(true),
            &[EdgeKind::Calls, EdgeKind::Instantiates]
        );
    }
}
