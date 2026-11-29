//! Read-only source membership and impact for a selected build configuration.
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Value};

pub use super::constants::MAX_BUILD_IMPACT_DEPTH;
use super::constants::{MAX_ENTRIES, MAX_FILES, MAX_PATH_BYTES, MAX_TOTAL_BYTES};
use super::{config_error, read};
use crate::errors::Result;
use crate::tokensave::TokenSave;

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
    query_with_depth(project, database, scope, node_id, offset, 1).await
}

/// Query membership or follow incoming graph edges through selected members.
pub async fn query_with_depth(
    project: &TokenSave,
    database: &str,
    scope: Option<&str>,
    node_id: Option<&str>,
    offset: usize,
    depth: u8,
) -> Result<Value> {
    let (mut members, skipped) = if let Some(scope) = scope {
        let members = super::msbuild::membership(project.project_root(), database, scope)?;
        (members.into_iter().collect(), 0)
    } else {
        let root = project.project_root().canonicalize()?;
        compilation_database(&root, database)?
    };
    if let Some(node_id) = node_id {
        if !(1..=MAX_BUILD_IMPACT_DEPTH).contains(&depth) || node_id.is_empty() {
            return Err(config_error(
                "Invalid build context impact depth or node ID",
            ));
        }
        let mut visited = HashSet::from([node_id.to_owned()]);
        let mut frontier = vec![node_id.to_owned()];
        let mut files = BTreeSet::new();
        for hop in 1..=depth {
            let nodes = project.get_impact_radius_multi(&frontier, 1).await?;
            frontier.clear();
            for node in nodes {
                if members.contains(&node.file_path) && visited.insert(node.id.clone()) {
                    files.insert(node.file_path);
                    frontier.push(node.id);
                }
            }
            if frontier.is_empty() {
                break;
            }
            if hop < depth && visited.len() > MAX_ENTRIES {
                return Err(config_error("Build context impact exceeds the node limit"));
            }
        }
        members = files;
    }
    let next = offset.saturating_add(MAX_FILES);
    Ok(json!({
        "files": members.iter().skip(offset).take(MAX_FILES).collect::<Vec<_>>(),
        "next_offset": (members.len() > next).then_some(next),
        "skipped_entries": skipped,
        "coverage": if scope.is_some() {
            "Compile items in the selected MSBuild scope"
        } else {
            "Explicit translation units in the selected compilation database"
        }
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
    use super::{config_error, query, query_with_depth};
    use crate::tokensave::TokenSave;
    use crate::types::{Edge, EdgeKind};
    use serde_json::json;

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
            let result =
                query_with_depth(&project, app, Some(scope), Some(&ids[0]), 0, depth).await?;
            assert_eq!(result["files"], expected);
        }
        std::fs::write(&props, members.replace("'Debug'", "'Release'"))?;
        let result =
            query_with_depth(&project, app, Some("Release/net8.0"), Some(&ids[0]), 0, 2).await?;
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
}
