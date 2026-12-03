//! Guards the libsql connection-lifetime fixes (#367, #704).
//!
//! libsql before 0.10.0 closes every local connection twice, which is an
//! intermittent `STATUS_ACCESS_VIOLATION` on Windows (#367). `cargo package`
//! strips `[patch.crates-io]` and leaves `vendor/libsql` out of the published
//! archive, so a vendored fix never reaches `cargo install tokensave` or the
//! packaged-crate smoke test. Only the version requirement does: these tests
//! fail if it drops below the first release with the upstream fix.
//!
//! `vendor/libsql` is a copy of that release carrying one further fix that
//! upstream lacks: closing the native handle when opening a connection fails
//! (#704). The patch lives in a dependency, so nothing in the normal test suite
//! fails if it is lost — bumping the `libsql` requirement without re-vendoring,
//! or re-copying the crate over the patched file, would silently drop it. These
//! tests fail loudly in both cases.
//!
//! The patch entry and a patched vendored copy must be present together, or
//! neither. Inside a published `.crate` neither exists and the vendored checks
//! pass trivially — which is also the state to expect once an upstream release
//! carries the #704 fix and the `[patch]` entry and `vendor/libsql` are deleted
//! together.

use std::path::PathBuf;

/// First libsql release whose `Connection::disconnect` is idempotent (#367,
/// upstream libsql#2251 / libsql#2261). Published builds use the registry
/// crate, so `Cargo.toml` must require at least this version.
const FIRST_DOUBLE_CLOSE_FIXED_LIBSQL: (u64, u64, u64) = (0, 10, 0);

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// Reads a file with CRLF normalised away.
///
/// A Windows checkout with `core.autocrlf` on — which is what GitHub Actions
/// gives you — delivers these files with `\r\n`, and the structural parsing
/// below splits on embedded newlines. Without this, every check here passes on
/// Linux and macOS and fails on Windows, which is precisely the platform the
/// patch it guards exists for.
fn read_lf(path: &std::path::Path) -> Option<String> {
    Some(std::fs::read_to_string(path).ok()?.replace("\r\n", "\n"))
}

fn our_manifest() -> String {
    read_lf(&repo_root().join("Cargo.toml")).expect("read Cargo.toml")
}

/// `true` when our manifest routes libsql through the vendored copy.
fn patch_is_active(manifest: &str) -> bool {
    manifest
        .split("[patch.crates-io]")
        .nth(1)
        .is_some_and(|patch| {
            patch
                .lines()
                .take_while(|line| !line.starts_with('['))
                .any(|line| line.starts_with("libsql") && line.contains("vendor/libsql"))
        })
}

/// The `version = "..."` of the first `[package]` table in a Cargo manifest.
///
/// Scanned line by line rather than by splitting on an embedded `"\n[package]\n"`.
/// That earlier form depended on both the line ending and on the table not being
/// the first thing in the file, and it failed on Windows CI for the first
/// reason. `str::lines` handles `\r\n` and `\n` alike.
fn package_version(manifest: &str) -> Option<String> {
    manifest
        .lines()
        .skip_while(|line| line.trim() != "[package]")
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .find_map(|line| {
            let value = line
                .trim()
                .strip_prefix("version")?
                .trim_start()
                .strip_prefix('=')?;
            Some(value.trim().trim_matches('"').to_string())
        })
}

/// The libsql version requirement in our `[dependencies]` table.
///
/// Accepts both the plain `libsql = "<version>"` form and the inline-table
/// form `libsql = { version = "<version>", ... }`, which the manifest uses to
/// turn off libsql's default network features (#960). The first `libsql = `
/// line is the dependency; the later `[patch.crates-io]` entry has no version.
fn requested_libsql_version(manifest: &str) -> Option<String> {
    let value = manifest
        .lines()
        .find_map(|line| line.strip_prefix("libsql = "))?
        .trim();
    let version = match value.strip_prefix('{') {
        Some(table) => table
            .split(',')
            .find_map(|field| {
                field
                    .trim()
                    .strip_prefix("version")?
                    .trim_start()
                    .strip_prefix('=')
            })?
            .trim()
            .strip_prefix('"')?,
        None => value.strip_prefix('"')?,
    };
    Some(version.split('"').next()?.to_string())
}

#[test]
fn requested_libsql_version_reads_both_manifest_forms() {
    assert_eq!(
        requested_libsql_version("[dependencies]\nlibsql = \"0.9.30\"\n").as_deref(),
        Some("0.9.30")
    );
    assert_eq!(
        requested_libsql_version(
            "[dependencies]\nlibsql = { version = \"0.9.30\", default-features = false, \
             features = [\"core\"] }\n\n[patch.crates-io]\nlibsql = { path = \"vendor/libsql\" }\n"
        )
        .as_deref(),
        Some("0.9.30")
    );
    assert_eq!(
        requested_libsql_version("[patch.crates-io]\nlibsql = { path = \"vendor/libsql\" }\n"),
        None
    );
}

#[test]
fn patch_entry_and_vendored_copy_agree_on_existing() {
    let vendored = repo_root().join("vendor").join("libsql");
    assert_eq!(
        patch_is_active(&our_manifest()),
        vendored.is_dir(),
        "the `[patch.crates-io]` entry for libsql and {} must be added and removed \
         together — one without the other either silently drops the failed-open \
         fix (#704) or leaves dead vendored source behind.",
        vendored.display()
    );
}

/// Deleting the patch entry *and* `vendor/libsql` would satisfy every other
/// assertion here while quietly dropping the failed-open fix (#704).
/// A source checkout must therefore carry the patch outright; only a build from
/// a published archive — which has no `.git`, because `cargo package` omits both
/// the patch entry and the vendored copy — is allowed to run without it.
#[test]
fn a_source_checkout_must_carry_the_patch() {
    if !repo_root().join(".git").exists() {
        return;
    }
    assert!(
        patch_is_active(&our_manifest()),
        "this is a source checkout, so Cargo.toml must route libsql through \
         vendor/libsql. Without it a failed connection open leaks its native \
         SQLite handle (#704). Remove this test, the `[patch.crates-io]` entry, \
         and vendor/libsql together — and only once an upstream libsql release \
         carries the fix."
    );
}

/// Parses a plain `major.minor.patch` version, ignoring any pre-release or
/// build suffix on the patch component.
fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.trim_start_matches(['^', '=', '~']).split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.split(['-', '+']).next()?.parse().ok()?;
    Some((major, minor, patch))
}

#[test]
fn parse_version_reads_requirements() {
    assert_eq!(parse_version("0.10.0"), Some((0, 10, 0)));
    assert_eq!(parse_version("^0.9.30"), Some((0, 9, 30)));
    assert_eq!(parse_version("0.10.0-pre.4"), Some((0, 10, 0)));
    assert_eq!(parse_version("0.10"), None);
}

/// The `[patch]` table never reaches a published build, so the requirement
/// itself must select a libsql release with the upstream double-close fix.
/// A packaged build on Windows otherwise crashes with
/// `STATUS_ACCESS_VIOLATION` when a connection closes (#367).
#[test]
fn requested_libsql_carries_the_upstream_double_close_fix() {
    if !repo_root().join(".git").exists() {
        // A published archive carries a normalized manifest that the line
        // parser below does not read; the source checkout is checked instead.
        return;
    }
    let requested = requested_libsql_version(&our_manifest())
        .expect("Cargo.toml declares a libsql version requirement");
    let parsed = parse_version(&requested).expect("libsql requirement is `major.minor.patch`");
    assert!(
        parsed >= FIRST_DOUBLE_CLOSE_FIXED_LIBSQL,
        "Cargo.toml requires libsql {requested}, which closes every local \
         connection twice (#367). `cargo package` drops `[patch.crates-io]`, so \
         published builds would crash on Windows; require libsql 0.10.0 or later."
    );
}

#[test]
fn vendored_libsql_matches_the_requested_version() {
    let ours = our_manifest();
    if !patch_is_active(&ours) {
        return;
    }

    let requested = requested_libsql_version(&ours)
        .expect("Cargo.toml declares `libsql = \"<version>\"` or `libsql = { version = \"<version>\", ... }`");

    let vendored = read_lf(&repo_root().join("vendor").join("libsql").join("Cargo.toml"))
        .expect("read vendor/libsql/Cargo.toml");
    let vendored = package_version(&vendored).expect("vendor/libsql declares a package version");

    assert_eq!(
        vendored, requested,
        "vendor/libsql is {vendored} but Cargo.toml asks for libsql {requested}. \
         Re-vendor the new version and re-apply the failed-open fix (#704), or \
         drop the patch entirely if the release already carries it."
    );
}

#[test]
fn vendored_libsql_still_carries_the_double_close_fix() {
    if !patch_is_active(&our_manifest()) {
        return;
    }

    let connection = repo_root()
        .join("vendor")
        .join("libsql")
        .join("src")
        .join("local")
        .join("connection.rs");
    let source = read_lf(&connection).expect("read vendored connection.rs");

    let disconnect = source
        .split("pub fn disconnect(&mut self)")
        .nth(1)
        .expect("vendored libsql defines `Connection::disconnect`");
    let body = disconnect
        .split("\n    }")
        .next()
        .expect("`disconnect` has a body");

    let close = body.find("sqlite3_close_v2(self.raw)");
    let null = body.find("self.raw = std::ptr::null_mut()");

    // Upstream 0.10.0 nulls `raw` after closing; the second pass then calls
    // `sqlite3_close_v2(NULL)`, which SQLite documents as a harmless no-op.
    assert!(
        null.is_some(),
        "the double-close fix is missing from {}: `disconnect` must null `raw` \
         after `sqlite3_close_v2`, or the handle is closed twice (#367).",
        connection.display()
    );
    // Order matters as much as presence: nulling `raw` before the close would
    // satisfy the assertion above while closing nothing, leaking every
    // connection and its file handles instead of double-freeing them.
    assert!(
        close.is_some() && close < null,
        "the double-close fix is inverted in {}: `disconnect` must close the \
         handle and only then null `raw`, otherwise no connection is ever closed \
         (#367).",
        connection.display()
    );
}

#[test]
fn vendored_libsql_still_closes_handles_of_failed_opens() {
    if !patch_is_active(&our_manifest()) {
        return;
    }

    let connection = repo_root()
        .join("vendor")
        .join("libsql")
        .join("src")
        .join("local")
        .join("connection.rs");
    let source = read_lf(&connection).expect("read vendored connection.rs");

    let connect = source
        .split("pub(crate) fn connect(db: &Database) -> Result<Connection>")
        .nth(1)
        .expect("vendored libsql defines `Connection::connect`");
    let failure = connect
        .split("Unable to open connection to local database")
        .next()
        .expect("`connect` reports open failures");

    assert!(
        failure.contains("if !raw.is_null()") && failure.contains("sqlite3_close_v2(raw)"),
        "the failed-open fix is missing from {}: `connect` must close a non-null \
         handle that `sqlite3_open_v2` returns with an error, or every failed \
         open leaks it (#704).",
        connection.display()
    );
}

/// The parsing above must survive a CRLF checkout.
///
/// This is not hypothetical: the first version of these guards split on
/// `"\n[package]\n"`, passed everywhere except Windows CI, and failed there
/// because `core.autocrlf` had already turned every newline into `\r\n`.
#[test]
fn manifest_parsing_survives_crlf() {
    let lf = "# generated\n[package]\nname = \"libsql\"\nversion = \"0.9.30\"\n";
    let crlf = lf.replace('\n', "\r\n");
    assert!(crlf.contains("\r\n"), "the fixture must actually be CRLF");

    assert_eq!(package_version(lf).as_deref(), Some("0.9.30"));
    assert_eq!(package_version(&crlf).as_deref(), Some("0.9.30"));

    // And with the table as the very first line, no preceding newline at all.
    let bare = "[package]\nversion = \"1.2.3\"\n";
    assert_eq!(package_version(bare).as_deref(), Some("1.2.3"));

    let patch = "[patch.crates-io]\nlibsql = { path = \"vendor/libsql\" }\n";
    assert!(patch_is_active(patch));
    assert!(patch_is_active(&patch.replace('\n', "\r\n")));
}
