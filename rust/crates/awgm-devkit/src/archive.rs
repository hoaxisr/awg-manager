//! Архивы модулей системными `tar` и `zstd`: в тестах они обязательны.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Кадр zstd.
pub fn zstd(data: &[u8]) -> Vec<u8> {
    let mut z = Command::new("zstd").args(["-q", "-c"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("нужен системный zstd (в PATH)");
    let mut input = z.stdin.take().unwrap();
    // Пишет отдельный поток: zstd отдаёт результат, не дочитав вход, и оба канала заполнились бы.
    let out = std::thread::scope(|s| {
        s.spawn(move || input.write_all(data).unwrap());
        z.wait_with_output().unwrap()
    });
    assert!(out.status.success(), "zstd: {:?}", out.status);
    out.stdout
}

/// `.tar.zst` из содержимого каталога `dir`, формат tar — ustar.
pub fn tar_zst(dir: &Path) -> Vec<u8> {
    let out = Command::new("tar").args(["--format=ustar", "-C"]).arg(dir).args(["-cf", "-", "."]).output().expect("нужен системный tar (в PATH)");
    assert!(out.status.success(), "tar: {}", String::from_utf8_lossy(&out.stderr));
    zstd(&out.stdout)
}
