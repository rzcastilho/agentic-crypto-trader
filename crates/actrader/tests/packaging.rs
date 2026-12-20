//! Packaging guarantees (SC-008, Constitution V): the binary is self-contained, with TLS
//! provided by pure-Rust crates only and no dynamic OpenSSL dependency.

use std::collections::BTreeSet;
use std::process::Command;

const FORBIDDEN_PACKAGES: [&str; 3] = ["openssl", "openssl-sys", "native-tls"];

#[test]
fn dependency_graph_has_no_openssl_or_native_tls() {
    let output = Command::new(env!("CARGO"))
        .args(["metadata", "--locked", "--format-version", "1"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo metadata must run");
    assert!(
        output.status.success(),
        "cargo metadata --locked failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let metadata: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("cargo metadata emits JSON");
    let names: BTreeSet<&str> = metadata["packages"]
        .as_array()
        .expect("metadata lists packages")
        .iter()
        .filter_map(|package| package["name"].as_str())
        .collect();

    assert!(names.contains("actrader"), "package `actrader` is missing");
    for forbidden in FORBIDDEN_PACKAGES {
        assert!(
            !names.contains(forbidden),
            "forbidden package `{forbidden}` is in the dependency graph"
        );
    }
}

#[test]
fn binary_has_no_dynamic_libssl_or_libcrypto() {
    let (tool, args): (&str, &[&str]) = if cfg!(target_os = "macos") {
        ("otool", &["-L"])
    } else {
        ("ldd", &[])
    };

    let output = Command::new(tool)
        .args(args)
        .arg(env!("CARGO_BIN_EXE_actrader"))
        .output()
        .unwrap_or_else(|error| panic!("`{tool}` must run: {error}"));
    // `ldd` exits non-zero for fully static binaries ("not a dynamic executable"); that is a
    // pass, so only the listed libraries are inspected.
    let listing = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    for library in ["libssl", "libcrypto"] {
        assert!(
            !listing.contains(library),
            "binary links `{library}` dynamically:\n{listing}"
        );
    }
}
