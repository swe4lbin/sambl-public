//! Contract gate: the checked-in `schema.json` must match the wire types.
//! Change a type → regenerate → commit both. `cargo test` fails on drift.
#[test]
fn checked_in_schema_matches_wire_types() {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_emit_schema"))
        .arg("--check")
        .output()
        .expect("run emit-schema --check");
    assert!(
        out.status.success(),
        "wire schema drift: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
