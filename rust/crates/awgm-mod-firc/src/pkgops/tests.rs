use super::*;
use crate::command::OUTPUT_MAX;
use crate::oplock::{Action, OpLock};
use crate::test_opkg::*;
use awgm_devkit::TmpDir;
use awgm_proto::fetch::exit;
use std::fs::File;
use std::io::Read;
use std::ops::Deref;
use std::sync::Arc;

mod commands;
mod feeds;
mod install;
mod workdir;

const URL: &str = "https://repo.hoaxisr.ru/mipsel-k3.4/firc_0.11.0-1_entware_mipsel-3.4_kn.ipk";

/// Команды opkg до загрузки.
const LOOKUP: [&str; 2] = ["opkg update", "opkg info firc"];

/// Роутер в каталоге ([`fake_opkg`]) и слой операций над ним.
struct Fx {
    d: TmpDir,
}

impl Deref for Fx {
    type Target = TmpDir;
    fn deref(&self) -> &TmpDir {
        &self.d
    }
}

impl Fx {
    fn new(name: &str) -> Self {
        let d = TmpDir::new(name);
        fake_opkg(&d);
        Self { d }
    }

    fn install_control(&self, version: &str) {
        crate::testutil::write_control(&self.d.join("root"), version);
    }

    fn ops(&self) -> PackageOps {
        ops_at(&self.d)
    }

    fn install(&self) -> Result<(), PackageOpError> {
        install(&self.ops())
    }

    fn ipk(&self) -> PathBuf {
        self.d.join(IPK_DIR).join(IPK)
    }

    fn requests(&self) -> Vec<FileRequest> {
        let text = fs::read_to_string(self.d.join("requests")).unwrap_or_default();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    /// Что осталось в каталоге ipk, кроме замка `opkg`.
    fn left(&self) -> Vec<String> {
        match fs::read_dir(self.d.join(IPK_DIR)) {
            Ok(dir) => dir.map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|name| name != "opkg.lock").collect(),
            Err(_) => Vec::new(),
        }
    }

    /// Все команды удачной операции.
    fn whole(&self) -> Vec<String> {
        let install = format!("opkg install {}", self.ipk().display());
        LOOKUP.into_iter().chain(["awgm-fetch file", &install]).map(str::to_owned).collect()
    }

    /// `opkg install`, который подал знак и ждёт: чтение первого и запись второго — концы FIFO.
    fn paused_install(&self) -> ((File, File), File) {
        let seen = fifo(&self.d.join("seen"));
        let (_, release) = fifo(&self.d.join("release"));
        hook(self, "install", &format!("exec 3> \"$D/seen\" 4< \"$D/release\"; printf x >&3; cat <&4; echo out; echo err >&2; {}; printf done >&3", installs(VERSION)));
        (seen, release)
    }
}

/// Занятый замок операции.
fn op() -> OwnedOpGuard {
    Arc::new(OpLock::default()).begin_owned(Action::Install).unwrap()
}

/// Установка целиком.
fn install(ops: &PackageOps) -> Result<(), PackageOpError> {
    ops.prepare_install(&op())?.install()
}

fn ops_at(d: &Path) -> PackageOps {
    ops_with(d, Some(d.join("awgm-fetch")), ReadyCancel::new().unwrap())
}

fn ops_with(d: &Path, fetch: Option<PathBuf>, cancel: ReadyCancel) -> PackageOps {
    PackageOps::new(d.join("root"), d.join(IPK_DIR), d.join("root/opt/bin/opkg"), fetch, cancel)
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
