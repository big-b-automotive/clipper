// Shared by the build scripts through `include!`. Not part of any crate.

/// The version this build reports. Releases set `CLIPPER_VERSION` from the git tag; any other
/// build is named after the commit it was built from, so it is never mistaken for a release.
fn clipper_version() -> String {
    println!("cargo:rerun-if-env-changed=CLIPPER_VERSION");
    if let Ok(v) = std::env::var("CLIPPER_VERSION")
        && !v.trim().is_empty()
    {
        return v.trim().to_string();
    }
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    // A new commit or a branch switch changes the name.
    if let Some(dir) = git(&["rev-parse", "--absolute-git-dir"]) {
        println!("cargo:rerun-if-changed={dir}/HEAD");
        println!("cargo:rerun-if-changed={dir}/logs/HEAD");
    }
    git(&["rev-parse", "--short=7", "HEAD"]).unwrap_or_else(|| "dev".into())
}

/// `x.y.z` as the packed number Windows keeps in a file's version resource.
fn numeric_version(v: &str) -> Option<u64> {
    let core = v.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u16>().ok());
    let (a, b, c) = (parts.next()??, parts.next()??, parts.next()??);
    parts
        .next()
        .is_none()
        .then_some((u64::from(a) << 48) | (u64::from(b) << 32) | (u64::from(c) << 16))
}
