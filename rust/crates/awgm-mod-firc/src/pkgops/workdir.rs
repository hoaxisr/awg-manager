//! Каталог ipk и след идущего `opkg install` в нём (B31).

use std::fs::{self, DirBuilder};
use std::io::ErrorKind;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::PathBuf;

use awgm_proto::flock;
use tokio::sync::oneshot;

use super::{IPK, PackageOps};

/// Замок, который `opkg install` берёт перед `exec` и держит до своей смерти, чем бы ни кончился
/// модуль. Замок POSIX, а не `flock(2)`: потомкам он не достаётся, и служба, запущенная сценарием
/// зависимости, не держит его после конца `opkg`.
const LOCK: &str = "opkg.lock";

impl PackageOps {
    pub(super) fn lock_file(&self) -> PathBuf {
        self.dir.join(LOCK)
    }

    /// Свой каталог: новый — 0700, существующий — только если он наш и закрыт от остальных. `/tmp`
    /// общий, а из каталога ставится пакет с правами root.
    pub(super) fn own_dir(&self) -> Result<(), String> {
        let at = |e: std::io::Error| format!("{}: {e}", self.dir.display());
        match DirBuilder::new().mode(0o700).create(&self.dir) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            r => return r.map_err(at),
        }
        // Без перехода по ссылке: ссылка каталогом не считается.
        let meta = fs::symlink_metadata(&self.dir).map_err(at)?;
        // SAFETY: geteuid(2) без указателей, отказать не может.
        let own = meta.uid() == unsafe { libc::geteuid() };
        if meta.is_dir() && own && meta.mode() & 0o077 == 0 {
            return Ok(());
        }
        Err(format!(
            "{} — не каталог панели (владелец {}, права {:o}): удалите его и повторите",
            self.dir.display(),
            meta.uid(),
            meta.mode() & 0o7777
        ))
    }

    /// Идёт ли `opkg install`, начатый этим или прежним процессом модуля: пока идёт, `fircd` не
    /// запускать.
    pub fn installing(&self) -> Result<bool, String> {
        let path = self.lock_file();
        let holder = flock::holder(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(holder.is_some())
    }

    /// Готов, когда `opkg install`, переживший прежний процесс модуля, закончился; `None` — такого
    /// нет, и оставленный им ipk удалён. Ждёт ОС, без опроса; отказать в ожидании она может, поэтому
    /// после — ещё раз этот же вызов.
    pub fn install_end(&self) -> Result<Option<oneshot::Receiver<()>>, String> {
        if !self.installing()? {
            let _ = fs::remove_file(self.dir.join(IPK));
            return Ok(None);
        }
        let path = self.lock_file();
        flock::released(&path).map(Some).map_err(|e| format!("{}: {e}", path.display()))
    }
}
