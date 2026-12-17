use nndesk_server::http::update_check::{
    DEFAULT_RELEASES_URL, ONE_LINE_UPGRADE_COMMAND, build_update_response, is_newer_semver,
    parse_semver_triplet,
};

#[test]
fn parses_semver_tags_with_optional_v_prefix_and_prerelease() {
    assert_eq!(parse_semver_triplet("v1.2.3"), Some((1, 2, 3, false)));
    assert_eq!(parse_semver_triplet("1.2.3"), Some((1, 2, 3, false)));
    assert_eq!(
        parse_semver_triplet("v2.0.0-beta.1+build42"),
        Some((2, 0, 0, true))
    );
    assert_eq!(parse_semver_triplet("invalid"), None);
    assert_eq!(parse_semver_triplet("1.2"), None);
}

#[test]
fn compares_semver_versions_accurately() {
    assert!(is_newer_semver("1.0.0", "v1.0.1"));
    assert!(is_newer_semver("1.0.0", "v1.1.0"));
    assert!(is_newer_semver("1.0.0-beta.1", "v1.0.0"));
    assert!(!is_newer_semver("1.0.0", "v1.0.0"));
    assert!(!is_newer_semver("1.0.0", "v1.0.0-beta.1"));
    assert!(!is_newer_semver("1.2.0", "v1.1.9"));
}

#[test]
fn builds_clean_update_responses_for_all_states() {
    let available = build_update_response(
        "1.0.0",
        Some("v1.0.2".to_owned()),
        "https://github.com/panpasixiongying/FullDesk/releases/tag/v1.0.2".to_owned(),
        Some("2026-12-18T00:00:00Z".to_owned()),
        false,
        None,
    );
    assert!(available.update_available);
    assert_eq!(available.status, "update_available");
    assert_eq!(available.latest_version.as_deref(), Some("1.0.2"));
    assert_eq!(available.upgrade_command, ONE_LINE_UPGRADE_COMMAND);

    let current = build_update_response(
        "1.0.0",
        Some("v1.0.0".to_owned()),
        DEFAULT_RELEASES_URL.to_owned(),
        None,
        true,
        None,
    );
    assert!(!current.update_available);
    assert_eq!(current.status, "up_to_date");
    assert!(current.cached);

    let offline = build_update_response(
        "1.0.0",
        None,
        DEFAULT_RELEASES_URL.to_owned(),
        None,
        false,
        Some("offline".to_owned()),
    );
    assert!(!offline.update_available);
    assert_eq!(offline.status, "unavailable");
    assert_eq!(offline.error.as_deref(), Some("offline"));
}
