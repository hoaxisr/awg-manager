use std::process::Command;

#[test]
fn version_flag_prints_version() {
    let out = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(out.status.success());
    let expected = option_env!("AWGM_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
    assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), expected);
}
