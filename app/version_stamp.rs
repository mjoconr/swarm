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
