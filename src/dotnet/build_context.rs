//! Read-only build context for a single CMake compilation database.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::{json, Value};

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
    let (mut members, skipped) = if let Some(scope) = scope {
        let members = super::msbuild::membership(project.project_root(), database, scope)?;
        (members.into_iter().collect(), 0)
    } else {
        let root = project.project_root().canonicalize()?;
        compilation_database(&root, database)?
    };
    if let Some(node_id) = node_id {
        let graph = project.get_impact_radius(node_id, 1).await?;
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
        "coverage": if scope.is_some() {
            "Explicit compile items in the selected MSBuild scope"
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
    use super::query;
    use crate::tokensave::TokenSave;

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
        Ok(())
    }
}
