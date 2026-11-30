//! Selective maintenance of stale entries in the global project registry.

use std::io::{self, IsTerminal, Write};
use std::path::Path;

use crate::errors::{Result, TokenSaveError};
use crate::global_db::{global_db_path, normalize_project_key, GlobalDb};

fn missing(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
}

pub(crate) fn stale_registration(root: &Path) -> bool {
    root.is_absolute() && missing(&crate::config::get_tokensave_dir(root))
}

pub(crate) async fn remove_registrations(db: &GlobalDb, paths: &[String]) -> usize {
    let eligible = paths
        .iter()
        .filter(|path| stale_registration(Path::new(path)))
        .cloned()
        .collect::<Vec<_>>();
    db.delete_projects(&eligible).await
}

fn fail(message: impl Into<String>) -> TokenSaveError {
    TokenSaveError::Config {
        message: message.into(),
    }
}

fn selection(paths: &[String], input: &mut impl io::BufRead) -> io::Result<Vec<String>> {
    let mut selected = vec![true; paths.len()];
    loop {
        for (index, (path, marked)) in paths.iter().zip(&selected).enumerate() {
            eprintln!(
                "[{}] {}. Stale project registration (state missing) — {path}",
                if *marked { 'x' } else { ' ' },
                index + 1
            );
        }
        eprint!("Toggle by number, [a]ll, [n]one, [q]uit, or Enter to review: ");
        io::stderr().flush()?;
        let mut answer = String::new();
        if input.read_line(&mut answer)? == 0 {
            return Ok(Vec::new());
        }
        match answer.trim() {
            "a" => selected.fill(true),
            "n" => selected.fill(false),
            "q" => return Ok(Vec::new()),
            "" => break,
            value => {
                if let Some(marked) = value.parse::<usize>().ok().and_then(|index| {
                    index
                        .checked_sub(1)
                        .and_then(|index| selected.get_mut(index))
                }) {
                    *marked = !*marked;
                } else {
                    eprintln!("Enter a displayed item number or one of the available actions.");
                }
            }
        }
    }
    let chosen: Vec<_> = paths
        .iter()
        .zip(selected)
        .filter(|(_, marked)| *marked)
        .map(|(path, _)| path.clone())
        .collect();
    if chosen.is_empty() {
        return Ok(chosen);
    }
    eprint!("Remove {} selected registration(s)? [y/N] ", chosen.len());
    io::stderr().flush()?;
    let mut answer = String::new();
    input.read_line(&mut answer)?;
    Ok(if answer.trim().eq_ignore_ascii_case("y") {
        chosen
    } else {
        Vec::new()
    })
}

fn scope(global: bool, project: Option<&Path>) -> Result<Option<String>> {
    if let Some(project) = project {
        return Ok(Some(normalize_project_key(project)));
    }
    if global {
        return Ok(None);
    }
    let cwd = std::env::current_dir()?;
    use crate::config::{discover_project, ProjectDiscovery};
    let root = match discover_project(&cwd) {
        ProjectDiscovery::Initialized(root) | ProjectDiscovery::Incomplete(root) => root,
        ProjectDiscovery::Uninitialized {
            git_root: Some(root),
            ..
        } => root,
        ProjectDiscovery::Uninitialized { .. } => {
            return Err(fail("Run clean from a repository, or pass --global."));
        }
    };
    Ok(Some(normalize_project_key(root)))
}

/// Preview or remove stale project registrations in the selected scope.
pub async fn run(global: bool, project: Option<&Path>, dry_run: bool, yes: bool) -> Result<()> {
    let scope = scope(global, project)?;
    let db_path = global_db_path().ok_or_else(|| fail("Could not resolve the global database."))?;
    if missing(&db_path) {
        println!("No stale project registrations.");
        return Ok(());
    }
    let registered = GlobalDb::read_project_paths(&db_path)
        .await
        .ok_or_else(|| fail("Could not read the global project registry."))?;
    let mut paths: Vec<_> = registered
        .into_iter()
        .filter(|path| scope.as_ref().is_none_or(|root| root == path))
        .filter(|path| stale_registration(Path::new(path)))
        .collect();
    paths.sort();
    if paths.is_empty() {
        println!("No stale project registrations.");
        return Ok(());
    }
    if dry_run {
        for path in paths {
            println!("Stale project registration (state missing) — {path}");
        }
        return Ok(());
    }
    let total = paths.len();
    let selected = if yes || (project.is_some() && !io::stdin().is_terminal()) {
        paths
    } else if io::stdin().is_terminal() && io::stderr().is_terminal() {
        selection(&paths, &mut io::stdin().lock())?
    } else {
        return Err(fail(
            "Use --dry-run to preview or --yes to confirm unattended cleanup.",
        ));
    };
    let removed = if selected.is_empty() {
        0
    } else {
        let db = GlobalDb::open_at(&db_path)
            .await
            .ok_or_else(|| fail("Could not open the global project registry for cleanup."))?;
        remove_registrations(&db, &selected).await
    };
    println!(
        "Removed {removed}, preserved {}, skipped {}.",
        total - selected.len(),
        selected.len().saturating_sub(removed)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{missing, selection};

    #[test]
    fn an_existing_state_path_is_preserved() -> std::io::Result<()> {
        let directory = tempfile::tempdir()?;
        assert!(!missing(directory.path()));
        assert!(missing(&directory.path().join("absent")));
        Ok(())
    }

    #[test]
    fn selection_preserves_unselected_items_and_requires_confirmation() -> std::io::Result<()> {
        let paths = vec![String::from("first"), String::from("second")];
        assert_eq!(selection(&paths, &mut &b"2\n\ny\n"[..])?, paths[..1]);
        assert!(selection(&paths, &mut &b"\n\n"[..])?.is_empty());
        assert!(selection(&paths, &mut &b"q\n"[..])?.is_empty());
        Ok(())
    }
}
