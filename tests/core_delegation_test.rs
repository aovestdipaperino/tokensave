//! The CLI delegates every engine operation to `tokensave-core`.
//!
//! The engine modules are re-exported under their original `tokensave::…`
//! paths, so these tests check that the paths name the core's items rather
//! than a second implementation, that the binary stamps its own version into
//! index state through the core, and that the CLI binary and the core library
//! return the same search results for the same project.

use std::any::TypeId;
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

/// Name searched for in the fixture project, defined once below.
const SEARCHED_SYMBOL: &str = "compute_total";
/// Search result limit used by both sides of the parity check.
const SEARCH_LIMIT: usize = 20;

fn write_fixture(root: &Path) {
    std::fs::create_dir_all(root.join("src")).expect("create src");
    std::fs::write(
        root.join("src").join("lib.rs"),
        "pub fn compute_total(items: &[u32]) -> u32 { items.iter().sum() }\n\
         pub fn compute_total_twice(items: &[u32]) -> u32 { 2 * compute_total(items) }\n\
         pub struct Invoice { pub lines: Vec<u32> }\n\
         impl Invoice { pub fn total(&self) -> u32 { compute_total(&self.lines) } }\n",
    )
    .expect("write fixture");
}

fn same_type<A: 'static, B: 'static>() -> bool {
    TypeId::of::<A>() == TypeId::of::<B>()
}

#[test]
fn engine_paths_name_the_core_types() {
    assert!(same_type::<
        tokensave::tokensave::TokenSave,
        tokensave_core::tokensave::TokenSave,
    >());
    assert!(same_type::<
        tokensave::db::Database,
        tokensave_core::db::Database,
    >());
    assert!(same_type::<
        tokensave::types::Node,
        tokensave_core::types::Node,
    >());
    assert!(same_type::<
        tokensave::types::SearchResult,
        tokensave_core::types::SearchResult,
    >());
    assert!(same_type::<
        tokensave::config::TokenSaveConfig,
        tokensave_core::config::TokenSaveConfig,
    >());
    assert!(same_type::<
        tokensave::user_config::UserConfig,
        tokensave_core::user_config::UserConfig,
    >());
    assert!(same_type::<
        tokensave::errors::TokenSaveError,
        tokensave_core::errors::TokenSaveError,
    >());
    assert!(same_type::<
        tokensave::context::ContextBuilder<'static>,
        tokensave_core::context::ContextBuilder<'static>,
    >());
    assert!(same_type::<
        tokensave::graph::GraphTraverser<'static>,
        tokensave_core::graph::GraphTraverser<'static>,
    >());
    assert!(same_type::<
        tokensave::cpu::CpuUsage,
        tokensave_core::cpu::CpuUsage,
    >());
    // Helpers moved into the core keep their CLI paths.
    assert!(same_type::<
        tokensave::cloud::BumpKind,
        tokensave_core::host::BumpKind,
    >());
}

#[test]
fn core_uses_a_compatible_cli_version_for_unregistered_hosts() {
    use std::cmp::Ordering;
    use tokensave_core::host::{parse_version, CORE_VERSION, DEFAULT_HOST_VERSION};

    // An unregistered host stamps a stable CLI release that is not newer
    // than this one, never the core's own version.
    assert!(matches!(
        parse_version(DEFAULT_HOST_VERSION),
        Some((_, _, _, None))
    ));
    assert_ne!(
        tokensave::cloud::compare_versions(DEFAULT_HOST_VERSION, env!("CARGO_PKG_VERSION")),
        Some(Ordering::Greater)
    );
    assert_ne!(DEFAULT_HOST_VERSION, CORE_VERSION);
    // Test processes register this package's version, as `main` does
    // (tests/common/mod.rs), so they share the binary's state layout.
    assert_eq!(tokensave::host::version(), env!("CARGO_PKG_VERSION"));
}

#[tokio::test]
async fn cli_and_core_return_the_same_search_results() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = tempfile::tempdir().expect("home tempdir");
    let root = dir.path();
    write_fixture(root);

    // Index and search through the binary, with an isolated home.
    let binary = env!("CARGO_BIN_EXE_tokensave");
    let isolated = |command: &mut Command| {
        command
            .current_dir(root)
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("TOKENSAVE_USER_CONFIG_DIR", home.path())
            .env("TOKENSAVE_AUTO_INIT", "0");
    };
    let mut init = Command::new(binary);
    init.args(["init", "--no-git-hook"]).arg(root);
    isolated(&mut init);
    let output = init.output().expect("run tokensave init");
    assert!(
        output.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    // The binary registered its own version with the engine.
    let config = tokensave_core::config::load_config(root).expect("load project config");
    assert_eq!(config.last_indexed_version, env!("CARGO_PKG_VERSION"));

    let mut search = Command::new(binary);
    let limit = SEARCH_LIMIT.to_string();
    search
        .args([
            "tool",
            "search",
            SEARCHED_SYMBOL,
            "--limit",
            &limit,
            "--project",
        ])
        .arg(root);
    isolated(&mut search);
    let output = search.output().expect("run tokensave tool search");
    assert!(
        output.status.success(),
        "search failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli_text = String::from_utf8_lossy(&output.stdout).into_owned();

    // Same project, opened directly through the core library.
    let project = tokensave_core::tokensave::TokenSave::open(root)
        .await
        .expect("open project with tokensave-core");
    let results = project
        .search(SEARCHED_SYMBOL, SEARCH_LIMIT)
        .await
        .expect("core search");
    let core_names: BTreeSet<String> = results.iter().map(|r| r.node.name.clone()).collect();
    assert!(
        core_names.contains(SEARCHED_SYMBOL),
        "core results: {core_names:?}"
    );
    for name in &core_names {
        assert!(
            cli_text.contains(name.as_str()),
            "CLI search output is missing core result {name}:\n{cli_text}"
        );
    }
}
