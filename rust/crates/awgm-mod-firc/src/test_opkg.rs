//! Поддельные `opkg` и `awgm-fetch` под корнем теста и фид, который с ними согласован: и слою
//! пакетных операций, и модулю целиком.

use std::fs::{self, DirBuilder};
use std::io::Write;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use awgm_devkit::TmpDir;
use flate2::Compression;
use flate2::write::GzEncoder;

use crate::test_ipk::ipk;

/// Версия в фиде поддельного роутера.
pub const VERSION: &str = "0.11.0-1";
pub const FILENAME: &str = "firc_0.11.0-1_entware_mipsel-3.4_kn.ipk";
pub const SHA: &str = "504c14e2053fbc2d52e27511ea4b7cf0a12d184cd94039612f5383cd3a06224e";

/// Так конфигурация opkg выглядит на роутере: установщик Entware и `scripts/install.sh`.
const ENTWARE_CONF: &str = "src/gz entware http://bin.entware.net/mipselsf-k3.4\ndest root /\nlists_dir ext /opt/var/opkg-lists\narch all 100\narch mipsel-3.4 160\n";
pub const OUR_CONF: &str = "src/gz awgm http://repo.hoaxisr.ru/mipsel-k3.4\n";
pub const OTHER: &str = "Package: zlib\nVersion: 1.3.1-1\nFilename: zlib_1.3.1-1_mipsel-3.4.ipk\nSize: 10\nSHA256sum: 00\nDescription: Zlib \u{2014} library\n\n";

/// Каталог ipk на роутере.
pub const IPK_DIR: &str = "root/tmp/awgm-firc";

/// Роутер в каталоге: что делают команды — `<шаг>.sh` ([`hook`]), вызовы — в `calls`. Запись фида,
/// `opkg info` и ipk согласованы, всё проходит.
pub fn fake_opkg(d: &TmpDir) {
    fs::create_dir_all(d.join("root/tmp")).unwrap();
    let opkg = r#"case "$1" in update|info|install) . "$D/$1.sh" ;; *) exit 90 ;; esac"#;
    let fetch = "req=$(cat)\nprintf '%s\\n' \"$req\" >> \"$D/requests\"\nout=${req##*\\\"out\\\":\\\"}\nout=${out%%\\\"*}\n. \"$D/fetch.sh\"";
    for (path, name, body) in [("root/opt/bin/opkg", "opkg", opkg), ("awgm-fetch", "awgm-fetch", fetch)] {
        d.script(path, &format!("D='{}'\nprintf '%s\\n' \"{name} $*\" >> \"$D/calls\"\n{body}", d.display()));
    }
    hook(d, "update", "echo Updated list of available packages");
    hook(d, "info", "cat \"$D/info\"");
    hook(d, "fetch", "cp \"$D/source.ipk\" \"$out\"");
    d.file("root/opt/etc/opkg.conf", ENTWARE_CONF);
    d.file("root/opt/etc/opkg/awgm.conf", OUR_CONF);
    list(d, "entware", OTHER);
    offer(d, VERSION);
}

pub fn hook(d: &TmpDir, step: &str, body: &str) -> PathBuf {
    d.file(&format!("{step}.sh"), body)
}

/// В фиде — эта версия, и ставится она удачно.
pub fn offer(d: &TmpDir, version: &str) {
    d.file("source.ipk", ipk_bytes(version));
    publish(d, &entry(version, FILENAME, SHA, 2244868));
    hook(d, "install", &installs(version));
}

/// Скрипт удачного `opkg install`.
pub fn installs(version: &str) -> String {
    format!("[ -s \"$2\" ] || exit 91\nI=\"$D/root/opt/lib/opkg/info\"; mkdir -p \"$I\"; printf 'Package: firc\\nVersion: {version}\\n' > \"$I/firc.control\"")
}

/// Запись — и в нашем фиде, и в `opkg info`.
pub fn publish(d: &TmpDir, entry: &str) {
    list(d, "awgm", &format!("{OTHER}{entry}"));
    d.file("info", info(entry));
}

/// Записи фида, как их печатает `opkg info`: без суммы.
pub fn info(entries: &str) -> String {
    entries.split_inclusive('\n').filter(|line| !line.starts_with("SHA256sum:")).collect()
}

/// Сжатый список фида, как его оставляет `opkg update`.
pub fn list(d: &TmpDir, feed: &str, text: &str) {
    d.file(&format!("root/opt/var/opkg-lists/{feed}"), gz(text.as_bytes()));
}

pub fn entry(version: &str, filename: &str, sha: &str, size: u64) -> String {
    format!("Package: firc\nVersion: {version}\nDepends: libc, socat\nArchitecture: mipsel-3.4\nFilename: {filename}\nSize: {size}\nSHA256sum: {sha}\nDescription:  DNS-based routing.\n\n")
}

pub fn gz(bytes: &[u8]) -> Vec<u8> {
    let mut e = GzEncoder::new(Vec::new(), Compression::fast());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

pub fn ipk_bytes(version: &str) -> Vec<u8> {
    ipk("./control", format!("Package: firc\nVersion: {version}\n").as_bytes())
}

pub fn calls(d: &TmpDir) -> Vec<String> {
    fs::read_to_string(d.join("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
}

/// `opkg install`, переживший прежний процесс модуля: идёт, пока его не снимут ([`end`]).
pub fn left_running(d: &TmpDir) -> Child {
    let dir = d.join(IPK_DIR);
    DirBuilder::new().recursive(true).mode(0o700).create(&dir).unwrap();
    d.file(&format!("{IPK_DIR}/firc.ipk"), "ставится");
    let mut opkg = Command::new("cat");
    opkg.stdin(Stdio::piped());
    // SAFETY: замыкание пригодно между `fork` и `exec` (см. `flock::hold`).
    unsafe { opkg.pre_exec(awgm_proto::flock::hold(&dir.join("opkg.lock")).unwrap()) };
    opkg.spawn().unwrap()
}

pub fn end(mut opkg: Child) {
    opkg.kill().unwrap();
    opkg.wait().unwrap();
}
