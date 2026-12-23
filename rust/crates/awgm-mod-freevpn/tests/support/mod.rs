//! Вспомогательный тестовый harness хранилища и временных каталогов.
//!
//! Вынесен исключительно в `tests/support` (не входит в библиотечный крейт):
//! боевая запись `AWGM_DATA_FILE` выполняется только через `awgm-store` (`MODULES.md` §5).
//! Использует `AtomicU32` с защитой от коллизий для полной совместимости с 32-битными
//! архитектурами `mips`/`mipsel` (без 64-битных атомиков).

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use awgm_mod_freevpn::error::FreeVpnError;
use awgm_mod_freevpn::store::{
    ModuleData, ModuleStore, StoreLoadError, decode_module_data, encode_module_data,
};
use awgm_mod_freevpn::warp::{AwgParams, ProfileStats, SwapEvent, TunnelAccount};

/// Тестовая обёртка с временным каталогом на `AtomicU32` с защитой от коллизий.
pub struct TempDirGuard {
    pub dir: PathBuf,
}

impl TempDirGuard {
    pub fn new(prefix: &str) -> Self {
        static SEQ: AtomicU32 = AtomicU32::new(1);
        let base = std::env::temp_dir();
        let pid = std::process::id();
        for _ in 0..1024 {
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("{prefix}-{pid}-{n}"));
            match fs::create_dir(&dir) {
                Ok(()) => return Self { dir },
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => panic!("не удалось создать временный каталог {}: {e}", dir.display()),
            }
        }
        panic!("исчерпаны попытки создания уникального временного каталога для {prefix}");
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Тестовый бэкенд чтения/записи байтов (только для `tests/`).
pub trait TestDataBackend {
    fn load_bytes(&self) -> io::Result<Option<Vec<u8>>>;
    fn save_bytes(&mut self, bytes: &[u8]) -> io::Result<()>;
}

/// Ошибка открытия тестового хранилища.
#[derive(Debug)]
pub enum TestStoreOpenError {
    Domain(StoreLoadError),
    Io(io::Error),
}

impl TestStoreOpenError {
    pub fn as_domain(&self) -> Option<&StoreLoadError> {
        match self {
            Self::Domain(e) => Some(e),
            Self::Io(_) => None,
        }
    }
}

/// Тестовый файловый бэкенд с атомарной записью и уникальным tmp-именем на `AtomicU32`.
#[derive(Debug, Clone)]
pub struct FileDataBackend {
    path: PathBuf,
}

impl FileDataBackend {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl TestDataBackend for FileDataBackend {
    fn load_bytes(&self) -> io::Result<Option<Vec<u8>>> {
        match fs::read(&self.path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    fn save_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        static NEXT_TMP: AtomicU32 = AtomicU32::new(1);
        let parent = self
            .path
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "путь без каталога"))?;
        fs::create_dir_all(parent)?;

        let name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("freevpn.json");
        let pid = std::process::id();

        let (tmp, mut file) = loop {
            let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
            let candidate = parent.join(format!(".{name}.tmp.{pid}.{seq}"));
            match open_new_secret_file(&candidate) {
                Ok(f) => break (candidate, f),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };

        let write_result = (|| -> io::Result<()> {
            file.write_all(bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        drop(file);

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        if let Err(err) = fs::rename(&tmp, &self.path) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }
        Ok(())
    }
}

fn open_new_secret_file(path: &Path) -> io::Result<fs::File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?;
        f.set_permissions(fs::Permissions::from_mode(0o600))?;
        Ok(f)
    }
    #[cfg(not(unix))]
    {
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
    }
}

/// Тестовый бэкенд в памяти с инъекцией сбоя записи для проверки откатов.
#[derive(Debug, Default, Clone)]
pub struct MemoryDataBackend {
    pub bytes: Option<Vec<u8>>,
    pub writes: usize,
    pub fail_next_save: Option<String>,
}

impl MemoryDataBackend {
    pub fn with_bytes(bytes: Vec<u8>) -> Self {
        Self {
            bytes: Some(bytes),
            writes: 0,
            fail_next_save: None,
        }
    }
}

impl TestDataBackend for MemoryDataBackend {
    fn load_bytes(&self) -> io::Result<Option<Vec<u8>>> {
        Ok(self.bytes.clone())
    }

    fn save_bytes(&mut self, bytes: &[u8]) -> io::Result<()> {
        if let Some(msg) = self.fail_next_save.take() {
            return Err(io::Error::other(msg));
        }
        self.writes += 1;
        self.bytes = Some(bytes.to_vec());
        Ok(())
    }
}

/// Тестовый владелец `ModuleData`, эмулирующий контракт `awgm-store` только внутри `tests/`.
#[derive(Debug)]
pub struct TestStore<B: TestDataBackend> {
    backend: B,
    data: ModuleData,
    last_written: Option<Vec<u8>>,
}

impl<B: TestDataBackend> TestStore<B> {
    pub fn open(backend: B) -> Result<Self, TestStoreOpenError> {
        let raw = backend.load_bytes().map_err(TestStoreOpenError::Io)?;
        let Some(bytes) = raw else {
            return Ok(Self {
                backend,
                data: ModuleData::default(),
                last_written: None,
            });
        };
        let parsed = decode_module_data(&bytes).map_err(TestStoreOpenError::Domain)?;
        Ok(Self {
            backend,
            data: parsed,
            last_written: Some(bytes),
        })
    }

    pub fn data(&self) -> &ModuleData {
        &self.data
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    /// Транзакционная чистая мутация: на ошибке домена или сбое записи память откатывается.
    pub fn try_update<R, F>(&mut self, mutator: F) -> Result<R, FreeVpnError>
    where
        F: FnOnce(&mut ModuleData) -> Result<R, FreeVpnError>,
    {
        let mut next = self.data.clone();
        let result = mutator(&mut next)?;
        let (normalized, bytes) = encode_module_data(&next)?;

        if self.last_written.as_deref() == Some(bytes.as_slice()) {
            self.data = normalized;
            return Ok(result);
        }

        self.backend
            .save_bytes(&bytes)
            .map_err(|e| FreeVpnError::Storage(format!("запись файла данных: {e}")))?;
        self.data = normalized;
        self.last_written = Some(bytes);
        Ok(result)
    }

    pub fn update<R, F>(&mut self, mutator: F) -> Result<R, FreeVpnError>
    where
        F: FnOnce(&mut ModuleData) -> R,
    {
        self.try_update(|d| Ok(mutator(d)))
    }

    pub fn set_awg(&mut self, awg: AwgParams) -> Result<AwgParams, FreeVpnError> {
        self.update(|d| d.set_awg(awg))
    }

    pub fn append_history(&mut self, event: SwapEvent) -> Result<(), FreeVpnError> {
        self.update(|d| d.append_history(event))
    }

    pub fn clear_history(&mut self) -> Result<(), FreeVpnError> {
        if self.data.history.is_empty() {
            return Ok(());
        }
        self.update(|d| {
            d.clear_history();
        })
    }

    pub fn save_stats(&mut self, stats: &BTreeMap<String, ProfileStats>) -> Result<(), FreeVpnError> {
        self.update(|d| d.save_stats(stats))
    }

    pub fn reset_stats(&mut self, profile_id: Option<&str>, now_unix: i64) -> Result<(), FreeVpnError> {
        self.update(|d| d.reset_stats(profile_id, now_unix))
    }

    pub fn reconcile_owned(
        &mut self,
        alive_tunnel_ids: &BTreeSet<String>,
    ) -> Result<Vec<TunnelAccount>, FreeVpnError> {
        self.update(|d| d.reconcile_owned(alive_tunnel_ids))
    }

    pub fn is_owned(&self, tunnel_id: &str) -> bool {
        self.data.is_owned(tunnel_id)
    }
}

impl<B: TestDataBackend> ModuleStore for TestStore<B> {
    fn data(&self) -> &ModuleData {
        Self::data(self)
    }

    fn try_update<R, F>(&mut self, mutator: F) -> Result<R, FreeVpnError>
    where
        F: FnOnce(&mut ModuleData) -> Result<R, FreeVpnError>,
    {
        Self::try_update(self, mutator)
    }
}
