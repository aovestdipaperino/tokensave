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
        "declared_symbols_known": scope.is_some() && !scan.incomplete_membership && !scan.truncated && scan.symbols.is_some(),
        "coverage": "Static declarations and explicit local imports. Scoped membership supports standard SDK defaults and literal compile items."
    }))
}

#[cfg(test)]
pub(super) fn membership(root: &Path, path: &str, scope: &str) -> Result<HashSet<String>> {
    Ok(compile_scope(root, path, scope)?.members)
}

pub(super) struct CompileScope {
    pub members: HashSet<String>,
    pub symbols: Option<HashSet<String>>,
    pub symbols_complete: bool,
}

pub(super) fn compile_scope(root: &Path, path: &str, scope: &str) -> Result<CompileScope> {
    known_scope(root, path, scope)?
        .ok_or_else(|| config_error("MSBuild compile membership is incomplete for this scope"))
}

/// Return compile membership when the selected scope is statically complete.
pub(super) fn known_members(
    root: &Path,
    path: &str,
    scope: &str,
) -> Result<Option<HashSet<String>>> {
    Ok(known_scope(root, path, scope)?.map(|scope| scope.members))
}

fn known_scope(root: &Path, path: &str, scope: &str) -> Result<Option<CompileScope>> {
    let mut scan = load(root, path, Some(scope))?;
    scan.resolve_members();
    Ok(
        (!scan.truncated && !scan.incomplete_membership).then_some(CompileScope {
            members: scan.members,
            symbols: scan.symbols,
            symbols_complete: !scan.sdk_defaults,
        }),
    )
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
        symbols: Some(HashSet::new()),
        compile_items: Vec::new(),
        sdk_defaults: false,
        default_items: Some(true),
        default_compile_items: Some(true),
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
    symbols: Option<HashSet<String>>,
    compile_items: Vec<(bool, String)>,
    sdk_defaults: bool,
    default_items: Option<bool>,
    default_compile_items: Option<bool>,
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
                    if depth == super::constants::MAX_IMPORT_DEPTH {
                        let project = doc.root_element();
                        match project.attribute("Sdk") {
                            Some(super::constants::STANDARD_DOTNET_SDK) => self.sdk_defaults = true,
                            Some(_) => self.incomplete_membership = true,
                            None if project.children().any(|child| child.has_tag_name("Sdk")) => {
                                self.incomplete_membership = true;
                            }
                            None => {}
                        }
                    }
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
        if !matches!((active, operation), (Some(true), "Include" | "Remove")) {
            self.incomplete_membership = true;
            return;
        }
        let target = value.filter(|value| literal_path(value)).and_then(|value| {
            let relative = self.project_dir.join(value.replace('\\', "/"));
            self.root.join(relative).canonicalize().ok()
        });
        let path = target
            .as_deref()
            .and_then(|path| path.strip_prefix(&self.root).ok());
        if let Some(path) = path
            .and_then(Path::to_str)
            .filter(|path| path.len() <= MAX_PATH_BYTES)
        {
            if self.compile_items.len() >= MAX_ENTRIES {
                self.truncated = true;
            } else {
                self.compile_items
                    .push((operation == "Include", path.replace('\\', "/")));
            }
        } else {
            self.incomplete_membership = true;
        }
    }

    fn resolve_members(&mut self) {
        if self.truncated || self.incomplete_membership {
            return;
        }
        if self.sdk_defaults {
            match combine(self.default_items, self.default_compile_items) {
                Some(true) => self.collect_sdk_sources(),
                Some(false) => {}
                None => self.incomplete_membership = true,
            }
        }
        for (include, path) in self.compile_items.drain(..) {
            if include {
                self.members.insert(path);
            } else {
                self.members.remove(&path);
            }
        }
        self.truncated |= self.members.len() > MAX_ENTRIES;
    }

    fn collect_sdk_sources(&mut self) {
        let Ok(project_dir) = self.root.join(&self.project_dir).canonicalize() else {
            self.incomplete_membership = true;
            return;
        };
        for directory in project_dir
            .ancestors()
            .take_while(|dir| dir.starts_with(&self.root))
        {
            for metadata in super::constants::DIRECTORY_BUILD_FILES {
                if !matches!(directory.join(metadata).try_exists(), Ok(false)) {
                    self.incomplete_membership = true;
                    return;
                }
            }
        }
        let mut entries = walkdir::WalkDir::new(project_dir).into_iter();
        let mut index = 0;
        while let Some(entry) = entries.next() {
            if index >= MAX_ENTRIES {
                self.truncated = true;
                break;
            }
            index += 1;
            let Ok(entry) = entry else {
                self.incomplete_membership = true;
                break;
            };
            if entry.file_type().is_dir() && entry.depth() != 0 {
                let name = entry.file_name().to_string_lossy();
                if name.starts_with('.')
                    || (entry.depth() == 1
                        && super::constants::SDK_OUTPUT_DIRS
                            .iter()
                            .any(|directory| name.eq_ignore_ascii_case(directory)))
                {
                    entries.skip_current_dir();
                    continue;
                }
            }
            let path = entry.path();
            if !path
                .extension()
                .is_some_and(|ext| ext == super::constants::SOURCE_EXT)
            {
                continue;
            }
            if entry.file_type().is_symlink() {
                self.incomplete_membership = true;
                continue;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            if let Some(path) = path
                .strip_prefix(&self.root)
                .ok()
                .and_then(Path::to_str)
                .filter(|path| path.len() <= MAX_PATH_BYTES)
            {
                self.members.insert(path.replace('\\', "/"));
            } else {
                self.incomplete_membership = true;
            }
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
                    | "EnableDefaultItems"
                    | "EnableDefaultCompileItems"
                    | "DefaultItemExcludes"
                    | "DefaultExcludesInProjectFolder"
                    | "BaseOutputPath"
                    | "BaseIntermediateOutputPath",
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
                if node.has_attribute("Exclude") {
                    self.incomplete_membership = true;
                } else {
                    self.track_compile(operation, value, applicability);
                }
            }
            if applicability != Some(false) {
                let enabled = applicability.and_then(|_| match value.map(str::trim) {
                    Some("true") => Some(true),
                    Some("false") => Some(false),
                    _ => None,
                });
                match kind {
                    "DefineConstants" => {
                        self.symbols = applicability.and_then(|_| {
                            let mut symbols = HashSet::new();
                            for token in value.unwrap_or_default().split([';', ',']).map(str::trim)
                            {
                                if token == super::constants::DEFINE_CONSTANTS_PROPERTY {
                                    symbols.extend(self.symbols.as_ref()?.iter().cloned());
                                } else if !token.is_empty() {
                                    if !super::preprocessor::is_symbol(token) {
                                        return None;
                                    }
                                    symbols.insert(token.to_owned());
                                }
                            }
                            Some(symbols)
                        });
                    }
                    "EnableDefaultItems" => self.default_items = enabled,
                    "EnableDefaultCompileItems" => self.default_compile_items = enabled,
                    "DefaultItemExcludes"
                    | "DefaultExcludesInProjectFolder"
                    | "BaseOutputPath"
                    | "BaseIntermediateOutputPath"
                        if self.sdk_defaults =>
                    {
                        self.incomplete_membership = true;
                    }
                    _ => {}
                }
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
    fn sdk_defaults_are_scoped_and_explicit_removes_take_precedence() -> crate::errors::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        std::fs::create_dir(root.join("obj"))?;
        for file in [
            root.join("Main.cs"),
            root.join("Debug.cs"),
            root.join("obj").join("Generated.cs"),
        ] {
            std::fs::write(file, "class Entry {}")?;
        }
        std::fs::write(
            root.join("App.csproj"),
            r#"<Project Sdk="Microsoft.NET.Sdk">
          <ItemGroup Condition="'$(Configuration)' != 'Debug'">
            <Compile Remove="Debug.cs" />
          </ItemGroup>
        </Project>"#,
        )?;
        let debug = membership(root, "App.csproj", "Debug/net8.0")?;
        assert_eq!(debug, ["Main.cs".to_owned(), "Debug.cs".to_owned()].into());
        let release = membership(root, "App.csproj", "Release/net8.0")?;
        assert_eq!(release, ["Main.cs".to_owned()].into());
        std::fs::write(root.join("Directory.Build.props"), "<Project />")?;
        assert!(membership(root, "App.csproj", "Debug/net8.0").is_err());
        Ok(())
    }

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
