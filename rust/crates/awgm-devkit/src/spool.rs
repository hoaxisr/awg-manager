//! Spool хуков NDMS для тестов.

use super::*;

/// Spool хуков в своём `TmpDir`; строки — в формате скрипта хука (`ndms/hook-script.sh`).
/// Каталог spool — `<TmpDir>/hooks`, а не сам `TmpDir`: читатель берёт `flock` на каталоге
/// над spool, и общий `/tmp` у параллельных тестов дал бы «занят другим процессом».
pub struct Spool {
    _dir: TmpDir,
    hooks: PathBuf,
}

impl Spool {
    pub fn new() -> Self {
        let dir = TmpDir::new("spool");
        let hooks = dir.join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        Spool { _dir: dir, hooks }
    }

    pub fn dir(&self) -> &Path {
        &self.hooks
    }

    pub fn file(&self) -> PathBuf {
        self.hooks.join(SPOOL_FILE)
    }

    /// Строка хука в формате скрипта; `kind` — `ifcreated`, `ifdestroyed`, `iflayerchanged`, `ifipchanged`, `time`.
    pub fn push_line(&self, kind: &str, id: &str, system_name: &str, layer: &str, level: &str, address: &str) {
        push_hook_line(&self.file(), kind, id, system_name, layer, level, address).unwrap();
    }
}

/// Строка хука в файл spool `file` — как `Spool::push_line`, но в чужой spool (`awgm-devkit
/// hook`, создание в `up`). Как у скрипта хука: каталог не создаётся — ядро не читает, строку
/// не копим (отказ).
pub fn push_hook_line(file: &Path, kind: &str, id: &str, system_name: &str, layer: &str, level: &str, address: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(file)?;
    // Одним write: строка не рвётся между писателями.
    let line = format!("type={kind}&id={id}&system_name={system_name}&layer={layer}&level={level}&address={address}&t=0.00\n");
    f.write_all(line.as_bytes())
}

impl Default for Spool {
    fn default() -> Self {
        Self::new()
    }
}
