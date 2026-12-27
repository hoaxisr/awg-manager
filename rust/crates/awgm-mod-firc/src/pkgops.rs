//! Независимая часть пакетных операций FIRC (B31, B33, Q6).
//!
//! Библиотечный слой не управляет меткой `disabled`, остановкой/запуском
//! `fircd`, владением и takeover: эти предусловия остаются вызывающему
//! (B31/B32). Операция — два шага под одним замком [`OpLock`]:
//!
//! 1. «подготовить»: проверка состояния → один `opkg update` → `opkg info` и
//!    выбор записи → минимальная версия и новизна → фид, в списке которого есть
//!    запись → загрузка `awgm-fetch file` → `Version` внутри ipk;
//! 2. «установить»: `opkg install` готового ipk (зависимости разрешает opkg) →
//!    повторное определение состояния пакета.
//!
//! Между шагами вызывающий останавливает `fircd`: маршрутизация не лежит, пока
//! идёт загрузка. Любая ошибка прекращает операцию с текстом и без
//! автоматического повтора.

mod feed;
#[cfg(test)]
mod tests;

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, DirBuilder};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::fetch::{FileRequest, exit, is_sha256};

use crate::command::{self, Limits, Output, with_detail};
use crate::ipk::{MAX_IPK, version_from_ipk};
use crate::opkg::{PackageRecord, newest_record};
use crate::oplock::{Action, OpGuard, OpLock};
use crate::package::{
    MINIMUM_VERSION, PackageInfo, UnsupportedReason, compare_versions, detect, is_supported,
};

const PACKAGE_NAME: &str = "firc";

/// Имя скачанного ipk: одно на все версии, поэтому `awgm-fetch` сам удаляет
/// недокачанное от прежней версии, а в каталоге не больше одного ipk.
const IPK: &str = "firc.ipk";

/// Срок одной команды `opkg` (в Go 10 минут давалось на всю операцию): `install`
/// ещё качает зависимости.
///
/// По сроку — SIGINT, а SIGKILL через минуту: базу состояния `opkg install` пишет
/// один раз, в конце, а по SIGINT дописывает её и выходит (opkg-lede,
/// `libopkg/opkg_cmd.c`: `sigint_handler`, `opkg_install_cmd`). Снятый сразу
/// SIGKILL оставил бы файлы поставленных зависимостей без записи в базе, и
/// следующая установка упёрлась бы в «чужие» файлы.
const OPKG_LIMITS: Limits = Limits {
    bound: Duration::from_secs(10 * 60),
    grace: Some(Duration::from_secs(60)),
};

/// Срок загрузки: своего у `awgm-fetch file` нет (MODULES.md §8). Молчащий узел
/// он бросает сам через 30 с, здесь — предел для медленного: 2,2 МиБ на 4 КБ/с.
/// Не успевшее следующая попытка докачает, поэтому SIGKILL — сразу.
const FETCH_LIMITS: Limits = Limits {
    bound: Duration::from_secs(10 * 60),
    grace: None,
};

/// Отказ пакетной операции.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageOpError {
    Busy,
    Refused(String),
    Update(String),
    Info(String),
    Fetch(String),
    Verify(String),
    Install(String),
    State(String),
}

impl PackageOpError {
    /// Приписать к отказу вывод `opkg update`, если тот был неудачным: причина
    /// часто в нём.
    fn after_update(mut self, update: Option<&str>) -> Self {
        if let Some(update) = update {
            match &mut self {
                Self::Busy => {}
                Self::Refused(m) | Self::Update(m) | Self::Info(m) | Self::Fetch(m) | Self::Verify(m)
                | Self::Install(m) | Self::State(m) => {
                    m.push_str("; до этого не удался opkg update: ");
                    m.push_str(update);
                }
            }
        }
        self
    }
}

impl fmt::Display for PackageOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("операция с пакетом уже выполняется"),
            Self::Refused(m) => write!(f, "операция отклонена: {m}"),
            Self::Update(m) => write!(f, "opkg update: {m}"),
            Self::Info(m) => write!(f, "opkg info: {m}"),
            Self::Fetch(m) => write!(f, "awgm-fetch: {m}"),
            Self::Verify(m) => write!(f, "проверка артефакта: {m}"),
            Self::Install(m) => write!(f, "opkg install: {m}"),
            Self::State(m) => write!(f, "состояние пакета: {m}"),
        }
    }
}

impl Error for PackageOpError {}

/// Независимый исполнитель пакетных операций FIRC.
///
/// Операции синхронны; вызывающий модуль запускает их фоновой задачей, чтобы
/// обрыв HTTP-клиента не отменял уже начатую операцию (B33). Идёт ли операция и
/// чем кончилась прежняя, говорит [`OpLock::status`].
#[derive(Debug)]
pub struct PackageOps {
    root: PathBuf,
    dir: PathBuf,
    opkg: PathBuf,
    fetch: Option<PathBuf>,
    lock: Arc<OpLock>,
    opkg_limits: Limits,
    fetch_limits: Limits,
}

impl PackageOps {
    /// `dir` — каталог для ipk. Не `AWGM_RUN_DIR`: тот ядро стирает после выхода
    /// модуля, а `opkg install`, переживший модуль, свой ipk ещё читает. И не
    /// прямо в общем `/tmp`: из каталога ставится пакет, рядом с ним должны
    /// писать только мы. Нет его — создаётся с правами 0700.
    /// `fetch` — `Env::fetch`. `lock` — общий с остальными изменяющими операциями.
    pub fn new(
        root: impl Into<PathBuf>,
        dir: impl Into<PathBuf>,
        opkg: impl Into<PathBuf>,
        fetch: Option<PathBuf>,
        lock: Arc<OpLock>,
    ) -> Self {
        Self {
            root: root.into(),
            dir: dir.into(),
            opkg: opkg.into(),
            fetch,
            lock,
            opkg_limits: OPKG_LIMITS,
            fetch_limits: FETCH_LIMITS,
        }
    }

    /// Подготовить установку; допустима только при отсутствии пакета FIRC.
    pub fn prepare_install(&self) -> Result<Prepared<'_>, PackageOpError> {
        self.prepare(Action::Install, || self.check_install_state().map(|()| None))
    }

    /// Подготовить обновление; допустимо только при установленном пакете и
    /// версии в фиде новее установленной.
    pub fn prepare_upgrade(&self) -> Result<Prepared<'_>, PackageOpError> {
        self.prepare(Action::Upgrade, || self.check_upgrade_state().map(Some))
    }

    fn prepare(
        &self,
        action: Action,
        installed: impl FnOnce() -> Result<Option<String>, PackageOpError>,
    ) -> Result<Prepared<'_>, PackageOpError> {
        let mut guard = self.lock.begin(action).ok_or(PackageOpError::Busy)?;
        let mut update = None;
        match installed().and_then(|installed| self.obtain(installed.as_deref(), &mut update)) {
            Ok((ipk, version)) => Ok(Prepared {
                ops: self,
                version,
                update,
                ipk,
                guard,
            }),
            Err(e) => {
                let e = e.after_update(update.as_deref());
                guard.fail(e.to_string());
                Err(e)
            }
        }
    }

    fn check_install_state(&self) -> Result<(), PackageOpError> {
        match self.detect()? {
            PackageInfo::Absent => Ok(()),
            PackageInfo::Ready { version } => Err(PackageOpError::Refused(format!(
                "пакет firc уже установлен (версия {version})"
            ))),
            PackageInfo::Unsupported(reason) => Err(PackageOpError::Refused(format!(
                "пакет firc уже присутствует: {reason}"
            ))),
        }
    }

    fn check_upgrade_state(&self) -> Result<String, PackageOpError> {
        match self.detect()? {
            PackageInfo::Absent => {
                Err(PackageOpError::Refused("пакет firc не установлен".to_owned()))
            }
            PackageInfo::Ready { version } => Ok(version),
            PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { .. }) => {
                Err(PackageOpError::Refused(
                    "fircd установлен без пакета firc — обновлять нечего".to_owned(),
                ))
            }
            PackageInfo::Unsupported(UnsupportedReason::VersionBelowMinimum { version, .. }) => {
                if version.is_empty() {
                    Err(PackageOpError::Refused(
                        "версия установленного пакета firc не определена".to_owned(),
                    ))
                } else {
                    Ok(version)
                }
            }
        }
    }

    fn detect(&self) -> Result<PackageInfo, PackageOpError> {
        detect(&self.root, MINIMUM_VERSION).map_err(|e| PackageOpError::State(e.to_string()))
    }

    /// Проверенный ipk и его версия. `update` — вывод неудачного `opkg update`.
    fn obtain(
        &self,
        installed: Option<&str>,
        update: &mut Option<String>,
    ) -> Result<(Ipk, String), PackageOpError> {
        let fetch = self.fetch.as_deref().ok_or_else(|| {
            PackageOpError::Refused("загрузчик awgm-fetch неизвестен: нет AWGM_FETCH".to_owned())
        })?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(|e| PackageOpError::State(format!("{}: {e}", self.dir.display())))?;

        // Ровно один update на действие пользователя. Его код — число фидов, списки
        // которых не скачались: сторонний мёртвый фид операцию не срывает.
        let out = self.opkg(["update".as_ref()]).map_err(PackageOpError::Update)?;
        if !out.status.success() {
            *update = Some(out.reason());
        }

        let info = self
            .opkg(["info".as_ref(), PACKAGE_NAME.as_ref()])
            .map_err(PackageOpError::Info)?;
        if !info.status.success() {
            return Err(PackageOpError::Info(info.reason()));
        }
        let record = newest_record(&info.stdout, PACKAGE_NAME)
            .map_err(|e| PackageOpError::Info(e.to_string()))?
            .ok_or_else(|| {
                PackageOpError::Refused(format!("в фидах opkg нет пакета {PACKAGE_NAME}"))
            })?;
        let sha256 = check_record(&record, installed).map_err(PackageOpError::Refused)?;
        let url = self.package_url(&record, &sha256)?;

        let ipk = Ipk(self.dir.join(IPK));
        let request = FileRequest {
            url,
            out: ipk.0.clone(),
            max: MAX_IPK,
            sha256: Some(sha256),
            size: record.size,
            headers: BTreeMap::new(),
            interface: None,
            dns: None,
        };
        self.download(fetch, &request).map_err(PackageOpError::Fetch)?;
        // Сумму и размер сверил загрузчик, иначе файла не было бы.
        let version = version_from_ipk(&ipk.0)
            .map_err(|e| PackageOpError::Verify(format!("пакет не разобран: {e}")))?;
        if version != record.version {
            return Err(PackageOpError::Verify(format!(
                "версия в ipk {version}, ожидалась {}",
                record.version
            )));
        }
        Ok((ipk, version))
    }

    fn opkg<const N: usize>(&self, args: [&OsStr; N]) -> Result<Output, String> {
        let mut command = Command::new(&self.opkg);
        command.args(args);
        let out = command::run(command, None, self.opkg_limits, &self.dir)?;
        match &out.cut {
            Some(cut) => Err(with_detail(cut, &out.tail())),
            None => Ok(out),
        }
    }

    fn download(&self, fetch: &Path, request: &FileRequest) -> Result<(), String> {
        let body = serde_json::to_vec(request).map_err(|e| e.to_string())?;
        let mut command = Command::new(fetch);
        command.arg("file");
        let out = command::run(command, Some(&body), self.fetch_limits, &self.dir)?;
        // Только stderr: в stdout — ход загрузки.
        let why = command::tail(&out.stderr);
        if let Some(cut) = &out.cut {
            return Err(with_detail(cut, &why));
        }
        if out.status.success() {
            return Ok(());
        }
        let what = match out.status.code().and_then(|c| u8::try_from(c).ok()) {
            Some(exit::USAGE) => "запрос отклонён",
            Some(exit::DOWNLOAD) => "загрузка не удалась",
            Some(exit::HASH) => "файл не тот, что записан в фиде",
            Some(exit::NO_SPACE) => "нет места",
            Some(exit::TLS) => "сертификат узла не принят",
            _ => "сбой загрузчика",
        };
        Err(with_detail(&format!("{what} ({})", out.exit()), &why))
    }

    fn install(&self, ipk: &Path, expected: &str) -> Result<(), PackageOpError> {
        let out = self
            .opkg(["install".as_ref(), ipk.as_os_str()])
            .map_err(PackageOpError::Install)?;
        if !out.status.success() {
            return Err(PackageOpError::Install(out.reason()));
        }
        let mut wrong = match detect(&self.root, MINIMUM_VERSION) {
            Ok(PackageInfo::Ready { version }) if version == expected => return Ok(()),
            Ok(PackageInfo::Ready { version }) => {
                format!("после установки версия {version}, ожидалась {expected}")
            }
            Ok(PackageInfo::Unsupported(reason)) => {
                format!("после установки пакет не поддерживается: {reason}")
            }
            Ok(PackageInfo::Absent) => "после opkg install пакет firc не установлен".to_owned(),
            Err(e) => e.to_string(),
        };
        // `opkg` выходит с 0 и ничего не поставив (нет зависимости): причина — только в выводе.
        let tail = out.tail();
        if !tail.is_empty() {
            wrong.push_str("; вывод opkg: ");
            wrong.push_str(&tail);
        }
        Err(PackageOpError::State(wrong))
    }
}

/// Готовая к установке операция: проверенный ipk и занятый замок.
///
/// Получить её можно только подготовкой, установить — только один раз. Брошенная
/// — удаляет ipk и освобождает замок.
#[must_use = "без install() подготовленное удаляется"]
#[derive(Debug)]
pub struct Prepared<'a> {
    ops: &'a PackageOps,
    version: String,
    update: Option<String>,
    // Поля уничтожаются по порядку: файл — раньше, чем замок достанется следующей операции.
    ipk: Ipk,
    guard: OpGuard<'a>,
}

impl<'a> Prepared<'a> {
    /// Поставить подготовленный пакет и сверить состояние после `opkg`.
    ///
    /// Замок возвращается в обоих исходах: операция не кончилась, пока вызывающий
    /// не запустил или не восстановил `fircd` (B31). Отказ установки в нём уже
    /// записан.
    #[must_use = "вместе с замком кончается операция: сначала запустить или восстановить fircd"]
    pub fn install(self) -> (Result<(), PackageOpError>, OpGuard<'a>) {
        let Self {
            ops,
            version,
            update,
            ipk,
            mut guard,
        } = self;
        let result = ops
            .install(&ipk.0, &version)
            .map_err(|e| e.after_update(update.as_deref()));
        drop(ipk);
        if let Err(e) = &result {
            guard.fail(e.to_string());
        }
        (result, guard)
    }
}

/// Скачанный ipk: удаляется в любом исходе. Недокачанное рядом — `awgm-fetch`:
/// следующая попытка его продолжит.
#[derive(Debug)]
struct Ipk(PathBuf);

impl Drop for Ipk {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Годна ли запись для загрузки; возврат — её SHA-256.
fn check_record(record: &PackageRecord, installed: Option<&str>) -> Result<String, String> {
    if !valid_filename(&record.filename) {
        return Err(format!("недопустимое имя файла пакета {:?}", record.filename));
    }
    let version = &record.version;
    if version.is_empty() || version.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return Err("версия пакета пуста или содержит недопустимые символы".to_owned());
    }
    if !is_supported(version, MINIMUM_VERSION) {
        return Err(format!("версия пакета {version} ниже минимальной {MINIMUM_VERSION}"));
    }
    if let Some(installed) = installed
        && compare_versions(version, installed) != Ordering::Greater
    {
        return Err(format!("версия {version} не новее установленной {installed}"));
    }
    if let Some(size) = record.size.filter(|size| *size > MAX_IPK) {
        return Err(format!("размер пакета {size} Б больше предела {MAX_IPK} Б"));
    }
    match &record.sha256 {
        None => Err("в записи opkg info нет SHA256sum".to_owned()),
        Some(sha256) if !is_sha256(sha256) => {
            Err("SHA256sum пакета — не 64 шестнадцатеричных знака".to_owned())
        }
        Some(sha256) => Ok(sha256.clone()),
    }
}

fn valid_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && name.starts_with("firc_")
        && name.ends_with(".ipk")
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'/' && b != b'\\')
}
