//! Phone/host compatibility: each side names the oldest version of the other it still works
//! with (docs/reference/compatibility.md). The host sends `MIN_APP` in `hello`; clients keep
//! their own oldest-host floor.

/// The oldest client (iPhone, desktop app) this host still serves correctly.
/// Raise it only when this host stops sending or accepting something older clients depend on;
/// the release gate (tools/release-gate.py) then offers the release once the App Store has that
/// iPhone app.
pub const MIN_APP: &str = "2.66.0";

#[cfg(test)]
mod tests {
    #[test]
    fn the_floor_never_exceeds_this_release() {
        // A floor above the version that ships it would lock out even matching builds.
        let [own, floor] = [env!("CARGO_PKG_VERSION"), super::MIN_APP].map(|v| semver::Version::parse(v).expect(v));
        assert!(floor <= own, "MIN_APP {floor} is above {own}");
    }
}
