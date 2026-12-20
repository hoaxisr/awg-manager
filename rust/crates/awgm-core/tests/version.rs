use std::process::Command;

#[test]
fn version_flag_prints_version_file() {
    let out = Command::new(env!("CARGO_BIN_EXE_awgm-core")).arg("--version").output().unwrap();
    assert!(out.status.success());
    let file = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../../VERSION")).unwrap();
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), file.trim());
}
