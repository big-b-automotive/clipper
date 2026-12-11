include!("../../build_version.rs");

fn main() {
    println!("cargo:rerun-if-changed=icons");
    println!("cargo:rerun-if-changed=../../build_version.rs");
    let version = clipper_version();
    println!("cargo:rustc-env=CLIPPER_VERSION={version}");
    // The window's file version comes from here; a commit hash cannot be one.
    if numeric_version(&version).is_some() {
        // SAFETY: build scripts are single-threaded at this point.
        unsafe { std::env::set_var("TAURI_CONFIG", format!(r#"{{"version":"{version}"}}"#)) };
    }
    tauri_build::build();
}
