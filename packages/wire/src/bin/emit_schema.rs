//! `emit-schema`: write one self-contained JSON Schema file per wire root
//! into `packages/wire/schema/`, or `--check` the tree against the types.
//! One file per root (not a map) so off-the-shelf compilers consume them.
//! TS types generate from these files (`pnpm gen:wire` in `packages/ui`).

use sambl_wire::{
    AppApi, ArchiveSuggestions, BranchListing, CheckHostPower, Command, Event, ProdLog, ProdShow,
    RemoteCheckResult, RemotePairing, RemoteStatusInfo, RoleInfo, RoleStateHistory,
    RpcNotification, RpcRequest, RpcResponse, ScratchListing, Snapshot, TailscaleReport,
    UsageReport,
};
#[cfg(sambl_check_host)]
use sambl_wire::{CheckHostKey, CheckHostProbe};

fn roots() -> Vec<(&'static str, serde_json::Value)> {
    vec![
        (
            "app",
            serde_json::to_value(schemars::schema_for!(AppApi)).unwrap(),
        ),
        (
            "command",
            serde_json::to_value(schemars::schema_for!(Command)).unwrap(),
        ),
        (
            "event",
            serde_json::to_value(schemars::schema_for!(Event)).unwrap(),
        ),
        (
            "snapshot",
            serde_json::to_value(schemars::schema_for!(Snapshot)).unwrap(),
        ),
        (
            "rpc_request",
            serde_json::to_value(schemars::schema_for!(RpcRequest)).unwrap(),
        ),
        (
            "rpc_response",
            serde_json::to_value(schemars::schema_for!(RpcResponse)).unwrap(),
        ),
        (
            "rpc_notification",
            serde_json::to_value(schemars::schema_for!(RpcNotification)).unwrap(),
        ),
        (
            "branch_listing",
            serde_json::to_value(schemars::schema_for!(BranchListing)).unwrap(),
        ),
        (
            "remote_status",
            serde_json::to_value(schemars::schema_for!(RemoteStatusInfo)).unwrap(),
        ),
        (
            "remote_pairing",
            serde_json::to_value(schemars::schema_for!(RemotePairing)).unwrap(),
        ),
        (
            "scratch_listing",
            serde_json::to_value(schemars::schema_for!(ScratchListing)).unwrap(),
        ),
        (
            "tailscale_report",
            serde_json::to_value(schemars::schema_for!(TailscaleReport)).unwrap(),
        ),
        (
            "remote_check_result",
            serde_json::to_value(schemars::schema_for!(RemoteCheckResult)).unwrap(),
        ),
        // Private build only (build.rs): the check host's key parts.
        #[cfg(sambl_check_host)]
        (
            "check_host_probe",
            serde_json::to_value(schemars::schema_for!(CheckHostProbe)).unwrap(),
        ),
        // Private build only (build.rs): the check host's key parts.
        #[cfg(sambl_check_host)]
        (
            "check_host_key",
            serde_json::to_value(schemars::schema_for!(CheckHostKey)).unwrap(),
        ),
        (
            "check_host_power",
            serde_json::to_value(schemars::schema_for!(CheckHostPower)).unwrap(),
        ),
        (
            "role_info",
            serde_json::to_value(schemars::schema_for!(RoleInfo)).unwrap(),
        ),
        (
            "role_state_history",
            serde_json::to_value(schemars::schema_for!(RoleStateHistory)).unwrap(),
        ),
        (
            "prod_show",
            serde_json::to_value(schemars::schema_for!(ProdShow)).unwrap(),
        ),
        (
            "prod_log",
            serde_json::to_value(schemars::schema_for!(ProdLog)).unwrap(),
        ),
        (
            "archive_suggestions",
            serde_json::to_value(schemars::schema_for!(ArchiveSuggestions)).unwrap(),
        ),
        (
            "usage_report",
            serde_json::to_value(schemars::schema_for!(UsageReport)).unwrap(),
        ),
    ]
}

fn dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("schema")
}

/// A checked-in schema matches when only its line endings differ: Git with
/// core.autocrlf (the Git for Windows default) checks it out with CRLF.
fn same_schema(have: &str, want: &str) -> bool {
    have.replace("\r\n", "\n") == want
}

fn main() {
    let check = std::env::args().any(|a| a == "--check");
    let dir = dir();
    if check {
        for (name, schema) in roots() {
            let want = format!("{}\n", serde_json::to_string_pretty(&schema).unwrap());
            // A CRLF checkout (core.autocrlf) holds the same schema.
            match std::fs::read_to_string(dir.join(format!("{name}.schema.json"))) {
                Ok(have) if same_schema(&have, &want) => {}
                _ => {
                    eprintln!("wire schema drift in {name}: run emit-schema, then `pnpm gen:wire`");
                    std::process::exit(1);
                }
            }
        }
        return;
    }
    std::fs::create_dir_all(&dir).expect("schema dir");
    for (name, schema) in roots() {
        let text = format!("{}\n", serde_json::to_string_pretty(&schema).unwrap());
        std::fs::write(dir.join(format!("{name}.schema.json")), text).expect("write schema");
        println!("wrote {name}.schema.json");
    }
}

#[cfg(test)]
mod tests {
    use super::same_schema;

    #[test]
    fn same_schema_ignores_crlf_checkouts_but_not_content() {
        let want = "{\n  \"a\": 1\n}\n";
        assert!(same_schema(want, want));
        assert!(same_schema("{\r\n  \"a\": 1\r\n}\r\n", want));
        assert!(!same_schema("{\r\n  \"a\": 2\r\n}\r\n", want));
        assert!(!same_schema("{\n  \"a\": 1\n}", want));
    }
}
