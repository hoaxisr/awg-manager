use std::process::Command;

#[test]
fn version_flag_prints_build_version() {
    let out = Command::new(env!("CARGO_BIN_EXE_awgm-core")).arg("--version").output().unwrap();
    assert!(out.status.success());
    // Версия сборки — `AWGM_VERSION` сборщика, иначе файл VERSION (package.md B1); без приставок.
    let file = include_str!("../../../../VERSION");
    let want = option_env!("AWGM_VERSION").unwrap_or(file.trim());
    assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("{want}\n"));
}
