fn main() {
    println!("cargo:rerun-if-env-changed=ATM_BUILD_VERSION");
    let pkg_version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.0.0".to_string());
    let build_version = std::env::var("ATM_BUILD_VERSION")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or(pkg_version);
    println!("cargo:rustc-env=ATM_VERSION={build_version}");
}
