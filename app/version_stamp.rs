/// Version stamped into the binary (`SWARM_VERSION`).
///
/// A tag build sets `SWARM_RELEASE_VERSION` (for example `v4.0.5`). A
/// leading `v` is removed. The rest is kept when its first dot-separated
/// piece is a number, so `v4.0.5` is `4.0.5` and `v4.0.5-rc1` stays
/// `4.0.5-rc1`. Anything else, including an unset variable, is `cargo`
/// (the package version). The updater compares this string. Do not change
/// the rule: a release that is already installed decides "newer" from it.
pub fn stamped_version(release: Option<&str>, cargo: &str) -> String {
    let stamped = release.map(|v| v.trim().trim_start_matches('v').to_string()).filter(|v| {
        v.split('.').next().is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()))
    });
    stamped.unwrap_or_else(|| cargo.to_string())
}

/// Build number stamped beside the version (`SWARM_BUILD_NUMBER`).
///
/// CI sets this from the GitHub Actions run number. A string of digits
/// is kept, with leading zeros removed, so it only goes up and is a
/// legal `CFBundleVersion`. Anything else, including unset, is `0`.
/// The updater does not compare this. `tools/release-version.sh` uses
/// the same rule for the Mac and iPhone bundles.
pub fn stamped_build_number(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return "0".into();
    };
    let raw = raw.trim();
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return "0".into();
    }
    match raw.trim_start_matches('0') {
        "" => "0".into(),
        trimmed => trimmed.to_string(),
    }
}
