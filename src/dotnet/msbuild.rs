use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::constants::{MAX_BYTES, MAX_ENTRIES, MAX_FILES, MAX_PATH_BYTES, MAX_TOTAL_BYTES};
use super::{compact, config_error, read};
use crate::errors::Result;

pub(super) fn query(
    root: &Path,
    path: &str,
    scope: Option<&str>,
    offset: usize,
    limit: usize,
) -> Result<Value> {
    let scan = load(root, path, scope)?;
    let mut page_bytes = 0;
    let items: Vec<_> = scan
        .entries
        .iter()
        .skip(offset)
        .take(limit)
        .take_while(|entry| {
            page_bytes += entry.to_string().len() + 1;
            page_bytes <= super::constants::MAX_PAGE_BYTES
        })
        .collect();
    if items.is_empty() && scan.entries.len() > offset {
        return Err(config_error(
            "MSBuild declaration exceeds the output page budget",
        ));
    }
    let next = offset.saturating_add(items.len());
    Ok(json!({
        "items": items,
        "next_offset": (scan.entries.len() > next).then_some(next),
        "scanned_files": scan.files,
        "scan_truncated": scan.truncated,
        "scope": scope,
        "coverage": "Static declarations and explicit local imports. SDK defaults, nonliteral items and complex conditions require MSBuild evaluation."
    }))
}

pub(super) fn membership(root: &Path, path: &str, scope: &str) -> Result<HashSet<String>> {
    let scan = load(root, path, Some(scope))?;
    if scan.truncated || scan.incomplete_membership {
        return Err(config_error(
            "MSBuild explicit compile membership is incomplete for this scope",
        ));
    }
    Ok(scan.members)
}

fn load<'a>(root: &Path, path: &str, scope: Option<&'a str>) -> Result<Scan<'a>> {
    let scope = scope
        .map(|value| {
            value
                .split_once('/')
                .filter(|(config, framework)| !config.is_empty() && !framework.is_empty())
                .ok_or_else(|| config_error("MSBuild scope must be Configuration/TargetFramework"))
        })
        .transpose()?;
    if !Path::new(path)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("csproj"))
    {
        return Err(config_error("MSBuild discovery requires a .csproj path"));
    }
    let root = root.canonicalize()?;
    let mut scan = Scan {
        root,
        project_dir: Path::new(path)
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_path_buf(),
        members: HashSet::new(),
        incomplete_membership: false,
        active: HashSet::new(),
        entries: Vec::new(),
        scope,
        bytes: 0,
        files: 0,
        truncated: false,
    };
    scan.project(
        Path::new(path),
        super::constants::MAX_IMPORT_DEPTH,
        Some(true),
    );
    Ok(scan)
}

struct Scan<'a> {
    root: PathBuf,
    project_dir: PathBuf,
    members: HashSet<String>,
    incomplete_membership: bool,
    active: HashSet<PathBuf>,
    entries: Vec<Value>,
    scope: Option<(&'a str, &'a str)>,
    bytes: usize,
    files: usize,
    truncated: bool,
}

impl Scan<'_> {
    fn push(&mut self, item: Value) {
        if item.get("kind").is_none() {
            self.incomplete_membership = true;
        }

        if self.entries.len() < MAX_ENTRIES {
            self.entries.push(item);
        } else {
            self.truncated = true;
        }
    }

    fn project(&mut self, path: &Path, depth: usize, inherited: Option<bool>) {
        if depth == 0 || self.files == MAX_FILES || self.bytes >= MAX_TOTAL_BYTES {
            self.truncated = true;
            return;
        }
        let label = path.to_string_lossy();
        let Some(target) = (label.len() <= MAX_PATH_BYTES)
            .then(|| self.root.join(path).canonicalize().ok())
            .flatten()
            .filter(|target| target.starts_with(&self.root))
        else {
            self.push(json!({"path": compact(&label), "status": "unresolved-file"}));
            return;
        };
        if !self.active.insert(target.clone()) {
            self.push(json!({"path": compact(&label), "status": "import-cycle"}));
            return;
        }
        self.files += 1;
        let budget = MAX_BYTES.min(MAX_TOTAL_BYTES - self.bytes);
        let source = read(&self.root, &label, budget)
            .ok()
            .and_then(|(source, bytes)| {
                self.bytes += bytes;
                source
            });
        if let Some(source) = source {
            let options = roxmltree::ParsingOptions {
                allow_dtd: false,
                nodes_limit: MAX_ENTRIES as u32,
                ..Default::default()
            };
            match roxmltree::Document::parse_with_options(&source, options) {
                Ok(doc) if doc.root_element().has_tag_name("Project") => {
                    self.declarations(&doc, path, depth, inherited);
                }
                _ => self.push(json!({"path": compact(&label), "status": "invalid-project-xml"})),
            }
        } else {
            self.push(json!({"path": compact(&label), "status": "unreadable-or-oversized"}));
        }
        self.active.remove(&target);
    }

    fn track_compile(&mut self, operation: &str, value: Option<&str>, active: Option<bool>) {
        let target = value.filter(|value| literal_path(value)).and_then(|value| {
            let relative = self.project_dir.join(value.replace('\\', "/"));
            self.root.join(relative).canonicalize().ok()
        });
        let path = target
            .as_deref()
            .and_then(|path| path.strip_prefix(&self.root).ok());
        match (active, operation, path) {
            (Some(true), "Include", Some(path)) => {
                if self.members.len() < MAX_ENTRIES {
                    self.members
                        .insert(path.to_string_lossy().replace('\\', "/"));
                } else {
                    self.truncated = true;
                }
            }
            (Some(true), "Remove", Some(path)) => {
                self.members
                    .remove(&path.to_string_lossy().replace('\\', "/"));
            }
            _ => self.incomplete_membership = true,
        }
    }

    fn declarations(
        &mut self,
        doc: &roxmltree::Document<'_>,
        path: &Path,
        depth: usize,
        inherited: Option<bool>,
    ) {
        for node in doc
            .root_element()
            .descendants()
            .filter(roxmltree::Node::is_element)
        {
            let kind = node.tag_name().name();
            let parent = node.parent_element().map(|parent| parent.tag_name().name());
            let (operation, value) = match (parent, kind) {
                (
                    Some("PropertyGroup"),
                    "TargetFramework"
                    | "TargetFrameworks"
                    | "TargetFrameworkVersion"
                    | "Configuration"
                    | "Configurations"
                    | "DefineConstants"
                    | "EnableDefaultCompileItems",
                ) => ("set", node.text()),
                (Some("ItemGroup"), "Compile" | "ProjectReference" | "PackageReference") => {
                    ["Include", "Remove", "Update"]
                        .into_iter()
                        .find_map(|operation| {
                            node.attribute(operation)
                                .map(|value| (operation, Some(value)))
                        })
                        .unwrap_or(("unknown", None))
                }
                (Some("Project" | "ImportGroup"), "Import") => {
                    ("import", node.attribute("Project"))
                }
                _ => continue,
            };
            // Target items are runtime mutations and cannot be interpreted as declarations.
            if node
                .ancestors()
                .any(|ancestor| ancestor.has_tag_name("Target"))
            {
                continue;
            }
            let conditions: Vec<_> = node
                .ancestors()
                .filter_map(|ancestor| ancestor.attribute("Condition"))
                .collect();
            let applicability = conditions.iter().fold(inherited, |current, condition| {
                combine(current, evaluate(condition, self.scope))
            });
            let applicability = if node.ancestors().any(|ancestor| {
                ancestor.has_tag_name("Choose") || ancestor.has_tag_name("Otherwise")
            }) {
                combine(applicability, None)
            } else {
                applicability
            };
            if kind == "Compile" && applicability != Some(false) && operation != "Update" {
                self.track_compile(operation, value, applicability);
            }
            let status = match applicability {
                Some(true) => "active",
                Some(false) => "inactive",
                None => "unknown",
            };
            self.push(json!({
                "path": compact(&path.to_string_lossy()),
                "line": doc.text_pos_at(node.range().start).row,
                "kind": kind,
                "operation": operation,
                "value": value.map(compact),
                "link": node.children().find(|child| child.has_tag_name("Link"))
                    .and_then(|child| child.text()).map(compact),
                "version": node.attribute("Version").or_else(|| node.children()
                    .find(|child| child.has_tag_name("Version")).and_then(|child| child.text())).map(compact),
                "conditions": conditions.into_iter().map(compact).collect::<Vec<_>>(),
                "status": status,
            }));
            if kind != "Import" || applicability == Some(false) {
                continue;
            }
            let import = value.filter(|value| literal_path(value));
            if let Some(import) = import {
                let relative = import.replace('\\', "/");
                let path = path
                    .parent()
                    .unwrap_or_else(|| Path::new(""))
                    .join(relative);
                self.project(&path, depth - 1, applicability);
            } else {
                self.push(json!({"path": compact(&path.to_string_lossy()), "status": "unresolved-import"}));
            }
        }
    }
}

fn literal_path(value: &str) -> bool {
    !value.is_empty()
        && !value.contains(['$', '@', '%', '*', '?', ':', ';'])
        && !value.starts_with(['/', '\\'])
}

fn combine(left: Option<bool>, right: Option<bool>) -> Option<bool> {
    match (left, right) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

fn evaluate(condition: &str, scope: Option<(&str, &str)>) -> Option<bool> {
    let (configuration, framework) = scope?;
    let (left, right, expected) = if let Some((left, right)) = condition.split_once("==") {
        (left, right, true)
    } else {
        let (left, right) = condition.split_once("!=")?;
        (left, right, false)
    };
    let left = quoted(left)?;
    let right = quoted(right)?;
    let value = match left {
        "$(Configuration)" => configuration,
        "$(TargetFramework)" => framework,
        _ => return None,
    };
    (!right.contains(['$', '\'', '"'])).then(|| value.eq_ignore_ascii_case(right) == expected)
}

fn quoted(input: &str) -> Option<&str> {
    let input = input.trim();
    input
        .strip_prefix('\'')
        .and_then(|value| value.strip_suffix('\''))
        .or_else(|| {
            input
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
        })
}

#[cfg(test)]
mod tests {
    use super::membership;

    #[test]
    fn explicit_membership_is_configuration_scoped_and_reread() -> crate::errors::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for file in ["Debug.cs", "Release.cs"] {
            std::fs::write(root.join(file), "class Entry {}")?;
        }
        let project = root.join("App.csproj");
        std::fs::write(
            &project,
            r#"<Project Sdk="Microsoft.NET.Sdk">
          <PropertyGroup><EnableDefaultCompileItems>false</EnableDefaultCompileItems></PropertyGroup>
          <ItemGroup Condition="'$(Configuration)' == 'Debug'"><Compile Include="Debug.cs" /></ItemGroup>
          <ItemGroup Condition="'$(Configuration)' == 'Release'"><Compile Include="Release.cs" /></ItemGroup>
        </Project>"#,
        )?;
        assert!(membership(root, "App.csproj", "Debug/net8.0")?.contains("Debug.cs"));
        assert!(!membership(root, "App.csproj", "Debug/net8.0")?.contains("Release.cs"));
        assert!(membership(root, "App.csproj", "Release/net8.0")?.contains("Release.cs"));
        std::fs::write(&project, "<Project")?;
        assert!(membership(root, "App.csproj", "Debug/net8.0").is_err());
        Ok(())
    }

    #[test]
    fn legacy_local_import_tracks_linked_items_and_edits() -> crate::errors::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        std::fs::create_dir(root.join("src"))?;
        std::fs::write(root.join("Shared.cs"), "class Shared {}")?;
        std::fs::write(
            root.join("src").join("Legacy.csproj"),
            r#"<Project xmlns="http://schemas.microsoft.com/developer/msbuild/2003">
              <PropertyGroup><TargetFrameworkVersion>v4.8</TargetFrameworkVersion></PropertyGroup>
              <Import Project="Common.props" />
            </Project>"#,
        )?;
        let props = root.join("src").join("Common.props");
        std::fs::write(
            &props,
            r#"<Project>
          <ItemGroup Condition="'$(Configuration)' == 'Debug'">
            <Compile Include="../Shared.cs"><Link>Shared.cs</Link></Compile>
          </ItemGroup>
        </Project>"#,
        )?;
        let start = std::time::Instant::now();
        let passes = 100;
        for _ in 0..passes {
            assert!(membership(root, "src/Legacy.csproj", "Debug/v4.8")?.contains("Shared.cs"));
        }
        eprintln!(
            "{passes} in-memory-result MSBuild queries with local reads: {:?}",
            start.elapsed()
        );
        assert!(membership(root, "src/Legacy.csproj", "Release/v4.8")?.is_empty());
        std::fs::write(
            &props,
            r#"<Project><Import Project="Missing.props" /></Project>"#,
        )?;
        assert!(membership(root, "src/Legacy.csproj", "Debug/v4.8").is_err());
        Ok(())
    }
}
