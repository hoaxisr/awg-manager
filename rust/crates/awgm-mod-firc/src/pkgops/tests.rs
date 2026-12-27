use super::*;
use crate::oplock::OpStatus;
use crate::test_ipk::ipk;
use awgm_devkit::TmpDir;
use flate2::Compression;
use flate2::write::GzEncoder;
use std::fs::File;
use std::io::{Read, Write};

mod commands;
mod feeds;
mod install;
mod lock;

const VERSION: &str = "0.10.0-1";

const FILENAME: &str = "firc_0.10.0-1_entware_mipsel-3.4_kn.ipk";

const SHA: &str = "504c14e2053fbc2d52e27511ea4b7cf0a12d184cd94039612f5383cd3a06224e";

const URL: &str = "https://repo.hoaxisr.ru/mipsel-k3.4/firc_0.10.0-1_entware_mipsel-3.4_kn.ipk";

/// Так конфигурация opkg выглядит на роутере: установщик Entware и `scripts/install.sh`.
const ENTWARE_CONF: &str = "src/gz entware http://bin.entware.net/mipselsf-k3.4\ndest root /\nlists_dir ext /opt/var/opkg-lists\narch all 100\narch mipsel-3.4 160\n";

const OUR_CONF: &str = "src/gz hoaxisr http://repo.hoaxisr.ru/mipsel-k3.4\n";

const OTHER: &str = "Package: zlib\nVersion: 1.3.1-1\nFilename: zlib_1.3.1-1_mipsel-3.4.ipk\nSize: 10\nSHA256sum: 00\nDescription: Zlib \u{2014} library\n\n";

/// Команды opkg до загрузки и установка целиком.
const LOOKUP: [&str; 2] = ["opkg update", "opkg info firc"];

fn entry(version: &str, filename: &str, sha: &str, size: u64) -> String {
    format!("Package: firc\nVersion: {version}\nDepends: libc, socat\nArchitecture: mipsel-3.4\nFilename: {filename}\nSize: {size}\nSHA256sum: {sha}\nDescription:  DNS-based routing.\n\n")
}

fn gz(bytes: &[u8]) -> Vec<u8> {
    let mut e = GzEncoder::new(Vec::new(), Compression::fast());
    e.write_all(bytes).unwrap();
    e.finish().unwrap()
}

fn ipk_bytes(version: &str) -> Vec<u8> {
    ipk("./control", format!("Package: firc\nVersion: {version}\n").as_bytes())
}

/// Роутер в каталоге: корень `root`, поддельные `opkg` и `awgm-fetch` и что они делают —
/// `<шаг>.sh`. Запись фида, `opkg info` и ipk согласованы, всё проходит.
struct Fx {
    d: TmpDir,
    lock: Arc<OpLock>,
}

impl Fx {
    fn new(name: &str) -> Self {
        let fx = Self { d: TmpDir::new(name), lock: Arc::default() };
        let opkg = r#"case "$1" in update|info|install) . "$D/$1.sh" ;; *) exit 90 ;; esac"#;
        let fetch = "req=$(cat)\nprintf '%s\\n' \"$req\" >> \"$D/requests\"\nout=${req##*\\\"out\\\":\\\"}\nout=${out%%\\\"*}\n. \"$D/fetch.sh\"";
        for (name, body) in [("opkg", opkg), ("awgm-fetch", fetch)] {
            fx.d.script(name, &format!("D='{}'\nprintf '%s\\n' \"{name} $*\" >> \"$D/calls\"\n{body}", fx.d.display()));
        }
        fx.hook("update", "echo Updated list of available packages");
        fx.hook("info", "cat \"$D/info\"");
        fx.hook("install", &fx.installs(VERSION));
        fx.hook("fetch", "cp \"$D/source.ipk\" \"$out\"");
        fx.d.file("source.ipk", ipk_bytes(VERSION));
        fx.d.file("root/opt/etc/opkg.conf", ENTWARE_CONF);
        fx.d.file("root/opt/etc/opkg/awg_manager.conf", OUR_CONF);
        fx.list("entware", OTHER);
        fx.publish(&entry(VERSION, FILENAME, SHA, 2244868));
        fx
    }

    fn hook(&self, step: &str, body: &str) {
        self.d.file(&format!("{step}.sh"), body);
    }

    /// Сжатый список фида, как его оставляет `opkg update`.
    fn list(&self, feed: &str, text: &str) {
        self.d.file(&format!("root/opt/var/opkg-lists/{feed}"), gz(text.as_bytes()));
    }

    /// Запись — и в нашем фиде, и в `opkg info`.
    fn publish(&self, entry: &str) {
        self.list("hoaxisr", &format!("{OTHER}{entry}"));
        self.d.file("info", entry);
    }

    fn install_control(&self, version: &str) {
        self.d.file("root/opt/lib/opkg/info/firc.control", format!("Package: firc\nVersion: {version}\n"));
    }

    /// Скрипт удачного `opkg install`.
    fn installs(&self, version: &str) -> String {
        format!("[ -s \"$2\" ] || exit 91\nI=\"$D/root/opt/lib/opkg/info\"; mkdir -p \"$I\"; printf 'Package: firc\\nVersion: {version}\\n' > \"$I/firc.control\"")
    }

    fn ops(&self) -> PackageOps {
        ops_at(&self.d, self.lock.clone())
    }

    fn install(&self) -> Result<(), PackageOpError> {
        install(&self.ops())
    }

    fn ipk(&self) -> PathBuf {
        self.d.join("ipk/firc.ipk")
    }

    fn calls(&self) -> Vec<String> {
        fs::read_to_string(self.d.join("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    fn requests(&self) -> Vec<FileRequest> {
        let text = fs::read_to_string(self.d.join("requests")).unwrap_or_default();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    /// Что осталось в каталоге ipk.
    fn left(&self) -> Vec<String> {
        match fs::read_dir(self.d.join("ipk")) {
            Ok(dir) => dir.map(|e| e.unwrap().file_name().into_string().unwrap()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Все команды удачной операции.
    fn whole(&self) -> Vec<String> {
        let install = format!("opkg install {}", self.ipk().display());
        LOOKUP.into_iter().chain(["awgm-fetch file", &install]).map(str::to_owned).collect()
    }
}

/// Операция целиком: замок отпущен сразу после установки.
fn install(ops: &PackageOps) -> Result<(), PackageOpError> {
    let (result, guard) = ops.prepare_install()?.install();
    drop(guard);
    result
}

fn ops_at(d: &Path, lock: Arc<OpLock>) -> PackageOps {
    PackageOps::new(d.join("root"), d.join("ipk"), d.join("opkg"), Some(d.join("awgm-fetch")), lock)
}

/// FIFO, открытый с обеих сторон: чтение кончается, когда закрыты все пишущие, — вечно ждать
/// того, кто не придёт, нельзя. Скрипт открывает свой конец до того, как подать знак: без
/// второй стороны открытие FIFO ждёт само.
fn fifo(path: &Path) -> (File, File) {
    awgm_devkit::fifo(path);
    let both = File::options().read(true).write(true).open(path).unwrap();
    let read = File::open(path).unwrap();
    let write = File::options().write(true).open(path).unwrap();
    drop(both);
    (read, write)
}

fn rest(mut read: File) -> String {
    let mut text = String::new();
    read.read_to_string(&mut text).unwrap();
    text
}
