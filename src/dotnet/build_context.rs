//! Read-only source membership, impact, and scoped walks for one build configuration.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

pub use super::constants::MAX_BUILD_IMPACT_DEPTH;
use super::constants::{MAX_ENTRIES, MAX_FILES, MAX_PATH_BYTES, MAX_TOTAL_BYTES};
use super::{config_error, read};
use crate::errors::Result;
use crate::graph::GraphTraverser;
use crate::tokensave::TokenSave;
use crate::types::{TraversalDirection, TraversalOptions};

mod constants;

use constants::MAX_GRAPH_NODES;

trait Adapter {
    fn snapshot(&self, root: &Path, input: &str) -> Result<Snapshot>;
}

struct Snapshot {
    files: BTreeSet<String>,
    complete: bool,
    skipped: usize,
    coverage: &'static str,
}

struct Cmake;
struct MsBuild<'a>(&'a str);

impl Adapter for Cmake {
    fn snapshot(&self, root: &Path, input: &str) -> Result<Snapshot> {
        let (files, skipped) = compilation_database(&root.canonicalize()?, input)?;
        Ok(Snapshot {
            files,
            complete: skipped == 0,
            skipped,
            coverage: "Explicit translation units in the selected compilation database",
        })
    }
}

impl Adapter for MsBuild<'_> {
    fn snapshot(&self, root: &Path, input: &str) -> Result<Snapshot> {
        let members = super::msbuild::known_members(root, input, self.0)?;
        Ok(Snapshot {
            complete: members.is_some(),
            files: members.into_iter().flatten().collect(),
            skipped: 0,
            coverage: "Compile items in the selected MSBuild scope",
        })
    }
}

/// Direction and maximum hop count for an explicitly scoped traversal.
#[derive(Clone, Copy)]
pub struct Walk {
    pub depth: u8,
    pub dependencies: bool,
}

#[derive(Deserialize)]
struct TranslationUnit {
    directory: PathBuf,
    file: PathBuf,
}

/// List bounded project-relative members of one explicitly selected configuration.
pub async fn query(
    project: &TokenSave,
    database: &str,
    scope: Option<&str>,
    node_id: Option<&str>,
    offset: usize,
) -> Result<Value> {
    query_with_walk(project, database, scope, node_id, offset, None).await
}

/// Read current metadata and apply a scope predicate at every graph hop.
pub async fn query_with_walk(
    project: &TokenSave,
    database: &str,
    scope: Option<&str>,
    node_id: Option<&str>,
    offset: usize,
    walk: Option<Walk>,
) -> Result<Value> {
    let root = project.project_root();
    let Snapshot {
        files: mut members,
        complete,
        skipped,
        coverage,
    } = match scope {
        Some(scope) => MsBuild(scope).snapshot(root, database)?,
        None => Cmake.snapshot(root, database)?,
    };
    if scope.is_some() && !complete {
        return Err(config_error(
            "MSBuild compile membership is incomplete for this scope",
        ));
    }
    let mut traversal_truncated = false;
    if let Some(node_id) = node_id {
        if node_id.trim().is_empty() {
            return Err(config_error("Build-context node ID must be nonempty"));
        }
        let (depth, direction) = match walk {
            Some(walk) => {
                if !(1..=MAX_BUILD_IMPACT_DEPTH).contains(&walk.depth) {
                    return Err(config_error(format!(
                        "Build-context depth must be between 1 and {MAX_BUILD_IMPACT_DEPTH}"
                    )));
                }
                (
                    u32::from(walk.depth),
                    if walk.dependencies {
                        TraversalDirection::Outgoing
                    } else {
                        TraversalDirection::Incoming
                    },
                )
            }
            None => (1, TraversalDirection::Incoming),
        };
        let opts = TraversalOptions {
            max_depth: depth,
            direction,
            edge_kinds: None,
            node_kinds: None,
            limit: MAX_GRAPH_NODES,
            include_start: true,
        };
        // The seed may live outside the selected set, for example in a
        // referenced project. Only nodes beyond the seed are filtered, so an
        // out-of-scope file cannot bridge two in-scope files.
        let graph = GraphTraverser::new(project.db())
            .traverse_bfs_filtered(node_id, &opts, |node| members.contains(&node.file_path))
            .await?;
        traversal_truncated = walk.is_some() && graph.nodes.len() >= MAX_GRAPH_NODES as usize;
        let mut files = BTreeSet::new();
        for node in graph.nodes {
            if node.id != node_id && members.contains(&node.file_path) {
                files.insert(node.file_path);
            }
        }
        members = files;
    }
    let next = offset.saturating_add(MAX_FILES);
    Ok(json!({
        "files": members.iter().skip(offset).take(MAX_FILES).collect::<Vec<_>>(),
        "next_offset": (members.len() > next).then_some(next),
        "skipped_entries": skipped,
        "coverage": coverage,
        "traversal_truncated": walk.map(|_| traversal_truncated)
    }))
}

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Membership {
    Active,
    Inactive,
    Unknown,
}

/// Report whether a particular local source belongs to the selected configuration.
pub fn source_membership(
    root: &Path,
    database: &str,
    scope: Option<&str>,
    file: &str,
) -> Result<Value> {
    let root = root.canonicalize()?;
    let relative = Path::new(file);
    if file.len() > MAX_PATH_BYTES || relative.is_absolute() || file.trim().is_empty() {
        return Err(config_error(
            "Source must be a nonempty project-relative path",
        ));
    }
    let path = root.join(relative).canonicalize().ok();
    if path.as_ref().is_some_and(|path| !path.starts_with(&root)) {
        return Err(config_error("Source path is outside the project"));
    }
    let source = path
        .as_deref()
        .filter(|path| path.is_file())
        .and_then(|path| path.strip_prefix(&root).ok())
        .and_then(Path::to_str)
        .map(|path| path.replace(char::from(92), "/"));
    let snapshot = match scope {
        Some(scope) => MsBuild(scope).snapshot(&root, database).ok(),
        None => Cmake.snapshot(&root, database).ok(),
    };
    let status = match (snapshot.as_ref(), source.as_ref()) {
        (Some(snapshot), Some(source)) if snapshot.files.contains(source) => Membership::Active,
        (Some(snapshot), Some(_)) if snapshot.complete => Membership::Inactive,
        _ => Membership::Unknown,
    };
    Ok(json!({
        "source": source.as_deref().unwrap_or(file),
        "status": status,
        "metadata": database,
        "scope": scope,
        "coverage": snapshot.map(|snapshot| snapshot.coverage)
    }))
}

fn compilation_database(root: &Path, database: &str) -> Result<(BTreeSet<String>, usize)> {
    if database.len() > MAX_PATH_BYTES {
        return Err(config_error(
            "Compilation database path exceeds the size limit",
        ));
    }
    let (source, _) = read(root, database, MAX_TOTAL_BYTES)?;
    let source =
        source.ok_or_else(|| config_error("Compilation database is unreadable or oversized"))?;
    let entries: Vec<TranslationUnit> = serde_json::from_str(&source)
        .map_err(|_| config_error("Invalid compilation database JSON"))?;
    if entries.len() > MAX_ENTRIES {
        return Err(config_error("Compilation database exceeds the entry limit"));
    }
    let parent = root.join(database);
    let parent = parent.parent().unwrap_or(root);
    let mut members = BTreeSet::new();
    let mut skipped = 0;
    for entry in entries {
        let path = parent.join(entry.directory).join(entry.file);
        let canonical = path.canonicalize().ok();
        let member = canonical
            .as_deref()
            .and_then(|path| path.strip_prefix(root).ok())
            .and_then(Path::to_str)
            .filter(|path| path.len() <= MAX_PATH_BYTES);
        if let Some(member) = member {
            members.insert(member.replace(char::from(92), "/"));
        } else {
            skipped += 1;
        }
    }
    Ok((members, skipped))
}

#[cfg(test)]
mod tests {
    use super::{config_error, query, query_with_walk, source_membership, Walk};
    use crate::tokensave::TokenSave;
    use crate::types::{Edge, EdgeKind};
    use serde_json::json;

    #[test]
    fn source_membership_reports_active_inactive_and_unknown() -> crate::errors::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("project");
        std::fs::create_dir(&root)?;
        std::fs::write(
            temp.path().join("outside.c"),
            "int outside(void) { return 0; }",
        )?;
        for name in ["a.c", "b.c"] {
            std::fs::write(root.join(name), "int main(void) { return 0; }")?;
        }
        let database = "compile_commands.json";
        std::fs::write(root.join(database), r#"[{"directory":".","file":"a.c"}]"#)?;
        assert_eq!(
            source_membership(&root, database, None, "a.c")?["status"],
            "active"
        );
        assert_eq!(
            source_membership(&root, database, None, "b.c")?["status"],
            "inactive"
        );
        assert_eq!(
            source_membership(&root, "missing.json", None, "a.c")?["status"],
            "unknown"
        );
        assert!(source_membership(&root, database, None, "../outside.c").is_err());
        Ok(())
    }

    #[tokio::test]
    async fn compilation_databases_are_isolated_and_refresh_on_read() -> crate::errors::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let project = TokenSave::init(root).await?;
        for name in ["a.c", "b.c"] {
            std::fs::write(root.join(name), "int main(void) { return 0; }")?;
        }
        for (database, members) in [
            ("debug.json", r#"[{"directory":".","file":"a.c"}]"#),
            ("release.json", r#"[{"directory":".","file":"b.c"}]"#),
        ] {
            std::fs::write(root.join(database), members)?;
        }
        assert_eq!(
            query(&project, "debug.json", None, None, 0).await?["files"][0],
            "a.c"
        );
        assert_eq!(
            query(&project, "release.json", None, None, 0).await?["files"][0],
            "b.c"
        );
        std::fs::write(root.join("release.json"), "invalid")?;
        assert!(query(&project, "release.json", None, None, 0)
            .await
            .is_err());
        std::fs::remove_file(root.join("release.json"))?;
        assert!(query(&project, "release.json", None, None, 0)
            .await
            .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn scoped_impact_stops_at_excluded_linked_file() -> crate::errors::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        std::fs::create_dir(root.join("App"))?;
        for name in ["Seed", "Bridge", "Consumer"] {
            std::fs::write(
                root.join(format!("{name}.cs")),
                format!("public class {name} {{}}"),
            )?;
        }
        std::fs::write(
            root.join("App").join("App.csproj"),
            r#"<Project>
              <Import Project="Members.props" />
              <ItemGroup Condition="'$(Configuration)' == 'Debug'">
                <ProjectReference Include="../Seed.csproj" />
              </ItemGroup>
            </Project>"#,
        )?;
        std::fs::write(
            root.join("Seed.csproj"),
            r#"<Project><ItemGroup><Compile Include="Seed.cs" /></ItemGroup></Project>"#,
        )?;
        let props = root.join("App").join("Members.props");
        let members = r#"<Project><ItemGroup>
            <Compile Include="../Consumer.cs" />
            <Compile Include="../Bridge.cs" Condition="'$(Configuration)' == 'Debug'">
                <Link>Bridge.cs</Link>
            </Compile>
        </ItemGroup></Project>"#;
        std::fs::write(&props, members)?;
        let project = TokenSave::init(root).await?;
        project.index_all().await?;

        let mut ids = Vec::new();
        for name in ["Seed", "Bridge", "Consumer"] {
            let nodes = project.db().get_nodes_by_name(name).await?;
            let [node] = nodes.as_slice() else {
                return Err(config_error(format!(
                    "Expected one indexed class named {name}"
                )));
            };
            ids.push(node.id.clone());
        }
        let edges: Vec<_> = ids
            .windows(2)
            .map(|pair| Edge {
                source: pair[1].clone(),
                target: pair[0].clone(),
                kind: EdgeKind::Uses,
                line: None,
                resolved_by: None,
            })
            .collect();
        project.db().insert_edges(&edges).await?;

        let app = "App/App.csproj";
        for (scope, status) in [("Debug/net8.0", "active"), ("Release/net8.0", "inactive")] {
            let declarations = super::super::msbuild::query(root, app, Some(scope), 0, 20)?;
            let items = declarations["items"]
                .as_array()
                .ok_or_else(|| config_error("Expected an MSBuild declarations array"))?;
            assert!(items.iter().any(|item| {
                item["kind"] == "ProjectReference"
                    && item["value"] == "../Seed.csproj"
                    && item["status"] == status
            }));
        }
        for (scope, depth, expected) in [
            ("Debug/net8.0", 1, json!(["Bridge.cs"])),
            ("Debug/net8.0", 2, json!(["Bridge.cs", "Consumer.cs"])),
            ("Release/net8.0", 2, json!([])),
        ] {
            let result = query_with_walk(
                &project,
                app,
                Some(scope),
                Some(&ids[0]),
                0,
                Some(Walk {
                    depth,
                    dependencies: false,
                }),
            )
            .await?;
            assert_eq!(result["files"], expected);
        }
        std::fs::write(&props, members.replace("'Debug'", "'Release'"))?;
        let result = query_with_walk(
            &project,
            app,
            Some("Release/net8.0"),
            Some(&ids[0]),
            0,
            Some(Walk {
                depth: 2,
                dependencies: false,
            }),
        )
        .await?;
        assert_eq!(result["files"], json!(["Bridge.cs", "Consumer.cs"]));
        std::fs::write(&props, "<Project>")?;
        assert!(query(&project, app, Some("Release/net8.0"), None, 0)
            .await
            .is_err());
        std::fs::remove_file(&props)?;
        assert!(query(&project, app, Some("Release/net8.0"), None, 0)
            .await
            .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn scoped_traversal_stops_at_nonmembers() -> crate::errors::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for (file, source) in [
            ("base.c", "int base(void) { return 0; }"),
            ("bridge.c", "int bridge(void) { return base(); }"),
            ("top.c", "int top(void) { return bridge(); }"),
        ] {
            std::fs::write(root.join(file), source)?;
        }
        let metadata = root.join("compile_commands.json");
        std::fs::write(
            &metadata,
            r#"[
          {"directory":".","file":"base.c"},
          {"directory":".","file":"top.c"}
        ]"#,
        )?;
        let project = TokenSave::init(root).await?;
        project.index_all().await?;
        let base = project.get_nodes_by_name("base").await?;
        assert_eq!(base.len(), 1);
        let walk = Walk {
            depth: 2,
            dependencies: false,
        };
        let result = query_with_walk(
            &project,
            "compile_commands.json",
            None,
            Some(&base[0].id),
            0,
            Some(walk),
        )
        .await?;
        assert_eq!(result["files"], json!([]));
        assert_eq!(result["traversal_truncated"], json!(false));
        std::fs::write(
            &metadata,
            r#"[
          {"directory":".","file":"base.c"},
          {"directory":".","file":"bridge.c"},
          {"directory":".","file":"top.c"}
        ]"#,
        )?;
        let result = query_with_walk(
            &project,
            "compile_commands.json",
            None,
            Some(&base[0].id),
            0,
            Some(walk),
        )
        .await?;
        assert_eq!(result["files"], json!(["bridge.c", "top.c"]));
        let top = project.get_nodes_by_name("top").await?;
        assert_eq!(top.len(), 1);
        let result = query_with_walk(
            &project,
            "compile_commands.json",
            None,
            Some(&top[0].id),
            0,
            Some(Walk {
                dependencies: true,
                ..walk
            }),
        )
        .await?;
        assert_eq!(result["files"], json!(["base.c", "bridge.c"]));
        let plain = query(
            &project,
            "compile_commands.json",
            None,
            Some(&base[0].id),
            0,
        )
        .await?;
        assert_eq!(plain["traversal_truncated"], json!(null));
        Ok(())
    }
}
