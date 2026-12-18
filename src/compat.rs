//! Which Tandoor versions this server is tested against, and what it is connected to.
//!
//! The tools adapt to optional Tandoor features by probing for them (see
//! `TandoorClient::inventory_supported`), so a version outside the tested range usually
//! still works. Knowing the version lets the server warn about an untested Tandoor at
//! startup and tell MCP clients which version they are talking to.

use std::sync::OnceLock;

/// Oldest and newest Tandoor release lines (major, minor) that CI runs the full
/// integration and end-to-end suites against. Keep in step with the `tandoor` matrix in
/// `.github/workflows/ci.yml` (a unit test checks this).
pub const TESTED_MIN: (u32, u32) = (2, 4);
pub const TESTED_MAX: (u32, u32) = (2, 7);

static DETECTED: OnceLock<String> = OnceLock::new();

/// How a Tandoor version relates to the tested range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Compatibility {
    Tested,
    /// Older than anything CI tests; some tools may fail.
    Older,
    /// Newer than anything CI tests; most likely fine, but unverified.
    Newer,
    /// The version string couldn't be read.
    Unknown,
}

/// `(major, minor)` from a version such as "2.7.9", "2.8.0-beta1" or "v2.6".
pub fn parse_major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim().trim_start_matches(['v', 'V']).split('.');
    let major = parts.next()?.parse().ok()?;
    let minor_part = parts.next().unwrap_or("0");
    let digits: String = minor_part
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    Some((major, digits.parse().ok()?))
}

pub fn compatibility(version: &str) -> Compatibility {
    match parse_major_minor(version) {
        None => Compatibility::Unknown,
        Some(v) if v < TESTED_MIN => Compatibility::Older,
        Some(v) if v > TESTED_MAX => Compatibility::Newer,
        Some(_) => Compatibility::Tested,
    }
}

pub fn tested_range() -> String {
    format!(
        "{}.{}–{}.{}",
        TESTED_MIN.0, TESTED_MIN.1, TESTED_MAX.0, TESTED_MAX.1
    )
}

/// Record the Tandoor version found at startup (first call wins).
pub fn set_detected(version: String) {
    let _ = DETECTED.set(version);
}

pub fn detected() -> Option<&'static str> {
    DETECTED.get().map(String::as_str)
}

/// One sentence for logs and MCP instructions, e.g.
/// "Connected to Tandoor 2.7.9 (tested with 2.4–2.7)."
pub fn describe(version: &str) -> String {
    let range = tested_range();
    match compatibility(version) {
        Compatibility::Tested => format!("Connected to Tandoor {version} (tested with {range})."),
        Compatibility::Newer => format!(
            "Connected to Tandoor {version}, newer than the tested {range}; tools should work, but report anything that fails."
        ),
        Compatibility::Older => format!(
            "Connected to Tandoor {version}, older than the tested {range}; some tools may fail. Upgrading Tandoor is recommended."
        ),
        Compatibility::Unknown => format!(
            "Connected to Tandoor (version '{version}' not recognised; tested with {range})."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_versions() {
        assert_eq!(parse_major_minor("2.7.9"), Some((2, 7)));
        assert_eq!(parse_major_minor("2.8.0-beta1"), Some((2, 8)));
        assert_eq!(parse_major_minor("v2.6"), Some((2, 6)));
        assert_eq!(parse_major_minor("2.10rc1"), Some((2, 10)));
        assert_eq!(parse_major_minor("3"), Some((3, 0)));
        assert_eq!(parse_major_minor("dev"), None);
        assert_eq!(parse_major_minor(""), None);
    }

    #[test]
    fn classifies_against_tested_range() {
        assert_eq!(compatibility("2.4.0"), Compatibility::Tested);
        assert_eq!(compatibility("2.7.9"), Compatibility::Tested);
        assert_eq!(compatibility("2.3.6"), Compatibility::Older);
        assert_eq!(compatibility("1.5.19"), Compatibility::Older);
        assert_eq!(compatibility("2.8.0"), Compatibility::Newer);
        assert_eq!(compatibility("3.0.0"), Compatibility::Newer);
        assert_eq!(compatibility("nightly"), Compatibility::Unknown);
        assert!(describe("2.8.1").contains("newer than the tested"));
    }

    /// The tested range must match the release lines CI actually runs.
    #[test]
    fn tested_range_matches_ci_matrix() {
        let ci = include_str!("../.github/workflows/ci.yml");
        let line = ci
            .lines()
            .find(|l| l.contains("tandoor: ${{ fromJSON("))
            .expect("tandoor matrix line in ci.yml");
        let versions: Vec<(u32, u32)> = line.split('"').filter_map(parse_major_minor).collect();
        assert!(!versions.is_empty(), "no versions in: {line}");
        assert_eq!(
            versions.iter().min().copied(),
            Some(TESTED_MIN),
            "TESTED_MIN doesn't match the CI matrix"
        );
        assert_eq!(
            versions.iter().max().copied(),
            Some(TESTED_MAX),
            "TESTED_MAX doesn't match the CI matrix"
        );
    }
}
