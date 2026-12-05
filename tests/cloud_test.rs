#[test]
fn worker_response_deserializes() {
    #[derive(serde::Deserialize)]
    struct WorkerResponse {
        total: u64,
    }
    let json = r#"{"total": 2847561}"#;
    let parsed: WorkerResponse = serde_json::from_str(json).unwrap();
    assert_eq!(parsed.total, 2847561);
}

#[test]
fn increment_request_body_format() {
    let amount: u64 = 4823;
    let body = serde_json::json!({ "amount": amount });
    assert_eq!(body["amount"], 4823);
}

#[test]
fn is_newer_version_stable_comparisons() {
    assert!(tokensave::cloud::is_newer_version("2.3.0", "2.4.0"));
    assert!(tokensave::cloud::is_newer_version("2.4.0", "3.0.0"));
    assert!(!tokensave::cloud::is_newer_version("2.4.0", "2.4.0"));
    assert!(!tokensave::cloud::is_newer_version("2.4.0", "2.3.0"));
}

#[test]
fn is_newer_version_beta_comparisons() {
    // Cross-channel comparisons always return false (separate update channels)
    assert!(!tokensave::cloud::is_newer_version("2.5.0-beta.1", "2.5.0"));
    assert!(!tokensave::cloud::is_newer_version("2.5.0", "2.5.0-beta.1"));
    assert!(!tokensave::cloud::is_newer_version("2.5.0-beta.1", "2.6.0"));
    assert!(!tokensave::cloud::is_newer_version("2.6.0", "2.5.0-beta.1"));
    // Same-channel beta comparisons still work
    assert!(tokensave::cloud::is_newer_version(
        "2.5.0-beta.1",
        "2.5.0-beta.2"
    ));
    assert!(!tokensave::cloud::is_newer_version(
        "2.5.0-beta.2",
        "2.5.0-beta.1"
    ));
    assert!(tokensave::cloud::is_newer_version(
        "2.5.0-beta.1",
        "2.6.0-beta.1"
    ));
}

#[test]
fn is_newer_minor_version_ignores_patch_bumps() {
    // Patch-only bump → not a minor update
    assert!(!tokensave::cloud::is_newer_minor_version("3.2.0", "3.2.1"));
    assert!(!tokensave::cloud::is_newer_minor_version("3.2.1", "3.2.2"));
    // Minor bump → yes
    assert!(tokensave::cloud::is_newer_minor_version("3.2.1", "3.3.0"));
    assert!(tokensave::cloud::is_newer_minor_version("3.2.0", "3.3.0"));
    // Major bump → yes
    assert!(tokensave::cloud::is_newer_minor_version("3.2.1", "4.0.0"));
    // Same version → no
    assert!(!tokensave::cloud::is_newer_minor_version("3.2.0", "3.2.0"));
    // Older version → no
    assert!(!tokensave::cloud::is_newer_minor_version("3.3.0", "3.2.1"));
}

#[test]
fn is_newer_minor_version_beta() {
    // Cross-channel: always false regardless of version distance
    assert!(!tokensave::cloud::is_newer_minor_version(
        "3.2.0-beta.1",
        "3.2.0"
    ));
    assert!(!tokensave::cloud::is_newer_minor_version(
        "3.2.0-beta.1",
        "3.3.0"
    ));
    assert!(!tokensave::cloud::is_newer_minor_version(
        "3.2.0",
        "3.3.0-beta.1"
    ));
    // Same-channel beta: minor bump detected
    assert!(tokensave::cloud::is_newer_minor_version(
        "3.2.0-beta.1",
        "3.3.0-beta.1"
    ));
    assert!(!tokensave::cloud::is_newer_minor_version(
        "3.2.0-beta.1",
        "3.2.0-beta.2"
    ));
}

#[test]
fn is_newer_version_same_version() {
    assert!(!tokensave::cloud::is_newer_version("3.2.1", "3.2.1"));
}

#[test]
fn is_newer_version_all_components() {
    // Latest is newer in each component
    assert!(tokensave::cloud::is_newer_version("3.2.1", "3.3.0"));
    assert!(tokensave::cloud::is_newer_version("3.2.1", "4.0.0"));
    assert!(tokensave::cloud::is_newer_version("3.2.1", "3.2.2"));
    // Latest is older
    assert!(!tokensave::cloud::is_newer_version("3.3.0", "3.2.1"));
}

#[test]
fn is_newer_version_cross_channel_blocked() {
    // Beta vs stable (cross-channel = false)
    assert!(!tokensave::cloud::is_newer_version("3.2.1", "3.3.0-beta.1"));
    assert!(!tokensave::cloud::is_newer_version("3.2.1-beta.1", "3.3.0"));
}

#[test]
fn is_newer_version_beta_ordering() {
    assert!(tokensave::cloud::is_newer_version(
        "3.2.1-beta.1",
        "3.2.1-beta.2"
    ));
    assert!(!tokensave::cloud::is_newer_version(
        "3.2.1-beta.2",
        "3.2.1-beta.1"
    ));
}

#[test]
fn is_newer_version_invalid_versions() {
    assert!(!tokensave::cloud::is_newer_version("invalid", "3.2.1"));
    assert!(!tokensave::cloud::is_newer_version("3.2.1", "invalid"));
}

#[test]
fn is_newer_minor_version_patch_only() {
    // Patch-only bump returns false
    assert!(!tokensave::cloud::is_newer_minor_version("3.2.1", "3.2.2"));
}

#[test]
fn is_newer_minor_version_minor_bump() {
    assert!(tokensave::cloud::is_newer_minor_version("3.2.1", "3.3.0"));
}

#[test]
fn is_newer_minor_version_major_bump() {
    assert!(tokensave::cloud::is_newer_minor_version("3.2.1", "4.0.0"));
}

#[test]
fn is_newer_minor_version_same() {
    assert!(!tokensave::cloud::is_newer_minor_version("3.2.1", "3.2.1"));
}

#[test]
fn bump_kind_major_on_different_major() {
    use tokensave::cloud::BumpKind;
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4", "7.0.0"),
        BumpKind::Major
    );
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4", "8.1.2"),
        BumpKind::Major
    );
}

#[test]
fn bump_kind_minor_on_same_major_diff_minor() {
    use tokensave::cloud::BumpKind;
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4", "6.5.0"),
        BumpKind::Minor
    );
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4", "6.9.9"),
        BumpKind::Minor
    );
}

#[test]
fn bump_kind_patch_on_same_major_minor_diff_patch() {
    use tokensave::cloud::BumpKind;
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4", "6.4.5"),
        BumpKind::Patch
    );
}

#[test]
fn bump_kind_none_on_equal_or_downgrade() {
    use tokensave::cloud::BumpKind;
    // Equal
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4", "6.4.4"),
        BumpKind::None
    );
    // Downgrades (new not strictly newer)
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4", "6.4.3"),
        BumpKind::None
    );
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4", "6.3.0"),
        BumpKind::None
    );
    assert_eq!(
        tokensave::cloud::bump_kind("7.0.0", "6.4.4"),
        BumpKind::None
    );
}

#[test]
fn bump_kind_empty_old_is_major() {
    use tokensave::cloud::BumpKind;
    // Empty/unparseable old version is treated as needing a full refresh.
    assert_eq!(tokensave::cloud::bump_kind("", "7.0.0"), BumpKind::Major);
    assert_eq!(tokensave::cloud::bump_kind("", "6.4.4"), BumpKind::Major);
}

#[test]
fn bump_kind_respects_channels() {
    use tokensave::cloud::BumpKind;
    // Cross-channel transitions never cross — treated as None.
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4", "7.0.0-beta.1"),
        BumpKind::None
    );
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4-beta.1", "7.0.0"),
        BumpKind::None
    );
    // Within the beta channel a strictly newer base bump still classifies.
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4-beta.1", "7.0.0-beta.1"),
        BumpKind::Major
    );
    assert_eq!(
        tokensave::cloud::bump_kind("6.4.4-beta.1", "6.4.4-beta.2"),
        BumpKind::Patch
    );
}

#[test]
fn is_beta_returns_bool() {
    // Just verify it returns a bool and doesn't panic
    let _ = tokensave::cloud::is_beta();
}

#[test]
fn index_rebuild_is_schema_driven_not_version_driven() {
    use tokensave::cloud::index_needs_rebuild;
    // A major bump with a compatible schema keeps the index (#1319).
    assert!(!index_needs_rebuild("7.19.0", false));
    assert!(!index_needs_rebuild("6.4.4", false));
    assert!(!index_needs_rebuild("8.0.0-rc.1", false));
    // An outdated schema always rebuilds.
    assert!(index_needs_rebuild("7.19.0", true));
    // No recorded version: backfill.
    assert!(index_needs_rebuild("", false));
    assert!(index_needs_rebuild("garbage", false));
}

#[test]
fn agent_resync_transitions_cross_channels() {
    use tokensave::cloud::crosses_minor_or_channel;
    assert!(crosses_minor_or_channel("7.19.0", "8.0.0"));
    assert!(crosses_minor_or_channel("7.19.0", "8.0.0-rc.1"));
    assert!(crosses_minor_or_channel("8.0.0-rc.10", "8.0.0"));
    assert!(crosses_minor_or_channel("8.0.0", "7.19.0"));
    assert!(!crosses_minor_or_channel("8.0.0-rc.2", "8.0.0-rc.10"));
    assert!(!crosses_minor_or_channel("7.19.0", "7.19.1"));
    assert!(!crosses_minor_or_channel("", "8.0.0"));
}
