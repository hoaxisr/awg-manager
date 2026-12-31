//! Независимая часть пакетных операций FIRC (B31, B33, Q6).
//!
//! Библиотечный слой не управляет меткой `disabled`, остановкой/запуском
//! `fircd`, владением и takeover: это делает `Manager` (`manager/install.rs`,
//! B31/B32). Операция — два шага под одним замком
//! [`OpLock`](crate::OpLock), который держит вызывающий:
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
mod workdir;

pub(crate) use workdir::PACKAGE_DIR;

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use awgm_proto::fetch::FileRequest;
use awgm_proto::fetch::file::{self, Fail, FileErrorKind};
use awgm_proto::flock;
use awgm_proto::opkg::compare_versions;

use crate::command::{self, Limits, Output, with_detail};
use crate::ipk::{MAX_IPK, version_from_ipk};
use crate::opkg::{PackageRecord, newest_record};
use crate::oplock::OwnedOpGuard;
use crate::package::{
    MINIMUM_VERSION, PackageInfo, UnsupportedReason, detect, is_supported,
};
use crate::process::{ExitInfo, ReadyCancel};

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
    outlives: true,
};

/// Срок загрузки: своего у `awgm-fetch file` нет (MODULES.md §8). Молчащий узел
/// он бросает сам через 30 с, здесь — предел для медленного: 2,2 МиБ на 4 КБ/с.
/// Не успевшее следующая попытка докачает, поэтому SIGKILL — сразу.
const FETCH_BOUND: Duration = Duration::from_secs(10 * 60);

/// Отказ пакетной операции.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageOpError {
    /// Модуль останавливается. Начатый `opkg` продолжает работу: итог узнаёт следующий запуск.
    Interrupted,
    Refused(String),
    /// В фидах нет версии новее установленной.
    UpToDate(String),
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
    fn after_update(self, update: Option<&str>) -> Self {
        let Some(update) = update else { return self };
        let mut error = match self {
            // Списки могли остаться прежними: сказать «последняя» по ним нельзя.
            Self::UpToDate(m) => Self::Refused(m),
            other => other,
        };
        match &mut error {
            Self::Interrupted => {}
            Self::Refused(m) | Self::UpToDate(m) | Self::Update(m) | Self::Info(m) | Self::Fetch(m)
            | Self::Verify(m) | Self::Install(m) | Self::State(m) => {
                m.push_str("; до этого не удался opkg update: ");
                m.push_str(update);
            }
        }
        error
    }
}

impl fmt::Display for PackageOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Interrupted => f.write_str("модуль FIRC останавливается, операция с пакетом прервана"),
            Self::Refused(m) => write!(f, "операция отклонена: {m}"),
            Self::UpToDate(m) => f.write_str(m),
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
/// обрыв HTTP-клиента не отменял уже начатую операцию (B33).
#[derive(Debug)]
pub struct PackageOps {
    root: PathBuf,
    dir: PathBuf,
    opkg: PathBuf,
    fetch: Option<PathBuf>,
    cancel: ReadyCancel,
    opkg_limits: Limits,
    fetch_bound: Duration,
}

impl PackageOps {
    /// `dir` — каталог для ipk. Не `AWGM_RUN_DIR`: тот ядро стирает после выхода
    /// модуля, а `opkg install`, переживший модуль, свой ipk ещё читает. И не
    /// прямо в общем `/tmp`: из каталога ставится пакет, рядом с ним должны
    /// писать только мы. Нет его — создаётся с правами 0700, чужой — отказ.
    /// `fetch` — `Env::fetch`. `cancel` — остановка модуля: загрузка снимается, `opkg`
    /// работает дальше, но его больше не ждут.
    pub fn new(
        root: impl Into<PathBuf>,
        dir: impl Into<PathBuf>,
        opkg: impl Into<PathBuf>,
        fetch: Option<PathBuf>,
        cancel: ReadyCancel,
    ) -> Self {
        Self {
            root: root.into(),
            dir: dir.into(),
            opkg: opkg.into(),
            fetch,
            cancel,
            opkg_limits: OPKG_LIMITS,
            fetch_bound: FETCH_BOUND,
        }
    }

    /// Подготовить установку; допустима только при отсутствии пакета FIRC. `op` — занятый замок:
    /// подготовленное его не переживает.
    pub fn prepare_install<'a>(&'a self, op: &'a OwnedOpGuard) -> Result<Prepared<'a>, PackageOpError> {
        self.check_install_state()?;
        self.prepare(op, None)
    }

    /// Подготовить обновление; допустимо только при установленном пакете и
    /// версии в фиде новее установленной.
    pub fn prepare_upgrade<'a>(&'a self, op: &'a OwnedOpGuard) -> Result<Prepared<'a>, PackageOpError> {
        let installed = self.check_upgrade_state()?;
        self.prepare(op, Some(&installed))
    }

    fn prepare<'a>(&'a self, op: &'a OwnedOpGuard, installed: Option<&str>) -> Result<Prepared<'a>, PackageOpError> {
        let mut update = None;
        match self.obtain(installed, &mut update) {
            Ok((ipk, version)) => Ok(Prepared { ops: self, version, update, ipk, _op: op }),
            Err(e) => Err(self.explain(e, update.as_deref())),
        }
    }

    /// Отказ — с выводом неудачного `opkg update`; при остановке модуля причина одна — она.
    fn explain(&self, e: PackageOpError, update: Option<&str>) -> PackageOpError {
        if self.cancel.is_cancelled() { PackageOpError::Interrupted } else { e.after_update(update) }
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
        self.own_dir().map_err(PackageOpError::State)?;

        // Ровно один update на действие пользователя. Его код — число фидов, списки
        // которых не скачались: сторонний мёртвый фид операцию не срывает.
        let out = self.opkg(&["update"]).map_err(PackageOpError::Update)?;
        if !out.status.success() {
            *update = Some(out.reason());
        }

        let info = self
            .opkg(&["info", PACKAGE_NAME])
            .map_err(PackageOpError::Info)?;
        if !info.status.success() {
            return Err(PackageOpError::Info(info.reason()));
        }
        let record = newest_record(&info.stdout, PACKAGE_NAME)
            .map_err(|e| PackageOpError::Info(e.to_string()))?
            .ok_or_else(|| {
                PackageOpError::Refused(format!("в фидах opkg нет пакета {PACKAGE_NAME}"))
            })?;
        check_record(&record, installed)?;
        let (url, sha256) = self.source(&record)?;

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

    fn opkg(&self, args: &[&str]) -> Result<Output, String> {
        let mut command = Command::new(&self.opkg);
        command.args(args);
        self.run_opkg(command)
    }

    fn run_opkg(&self, command: Command) -> Result<Output, String> {
        let out = command::run(command, None, self.opkg_limits, &self.dir, &self.cancel)?;
        match &out.cut {
            Some(cut) => Err(with_detail(cut, &out.tail())),
            None => Ok(out),
        }
    }

    fn download(&self, fetch: &Path, request: &FileRequest) -> Result<(), String> {
        let program = fetch.display();
        if self.cancel.is_cancelled() {
            return Err(format!("{program}: не запущена, модуль останавливается"));
        }
        // Свой рантайм: операция идёт в блокирующем потоке, и он ждёт загрузчика до конца.
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| format!("{program}: {e}"))?;
        let bound = self.fetch_bound;
        let Err(e) = rt.block_on(file::file(fetch, request, bound, self.cancel.cancelled())) else {
            return Ok(());
        };
        // Только stderr: в stdout — ход загрузки.
        let why = command::tail(&String::from_utf8_lossy(&e.stderr));
        let what = match e.kind {
            FileErrorKind::Io(e) => format!("{program}: {e}"),
            FileErrorKind::Stopped => "снята по отмене".to_owned(),
            FileErrorKind::Timeout => format!("не закончилась за {} с, снята", bound.as_secs()),
            FileErrorKind::Failed { fail, status } => {
                let what = match fail {
                    Fail::Hash => "файл не тот, что записан в фиде",
                    other => other.reason(),
                };
                format!("{what} ({})", ExitInfo::from_status(status))
            }
        };
        Err(with_detail(&what, &why))
    }

    fn install(&self, ipk: &Path, expected: &str) -> Result<(), PackageOpError> {
        let lock = self.lock_file();
        let hold = flock::hold(&lock)
            .map_err(|e| PackageOpError::State(format!("{}: {e}", lock.display())))?;
        let mut command = Command::new(&self.opkg);
        command.arg("install").arg(ipk);
        // SAFETY: замыкание пригодно между `fork` и `exec` (см. `flock::hold`).
        unsafe { command.pre_exec(hold) };
        let out = self.run_opkg(command).map_err(PackageOpError::Install)?;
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

/// Готовая к установке операция: проверенный ipk под занятым замком.
///
/// Получить её можно только подготовкой, установить — только один раз. Брошенная — удаляет ipk.
/// Замок остаётся у вызывающего и до, и после установки: операция не кончилась, пока он не запустил
/// или не восстановил `fircd` (B31).
#[must_use = "без install() подготовленное удаляется"]
#[derive(Debug)]
pub struct Prepared<'a> {
    ops: &'a PackageOps,
    version: String,
    update: Option<String>,
    ipk: Ipk,
    /// Отпустить замок раньше, чем кончится подготовленное, не даёт компилятор.
    _op: &'a OwnedOpGuard,
}

impl Prepared<'_> {
    /// Поставить подготовленный пакет и сверить состояние после `opkg`.
    pub fn install(self) -> Result<(), PackageOpError> {
        let Self { ops, version, update, ipk, _op } = self;
        let result = ops
            .install(&ipk.0, &version)
            .map_err(|e| ops.explain(e, update.as_deref()));
        if result == Err(PackageOpError::Interrupted) {
            // `opkg` работает дальше и ipk ещё читает: удалит следующий запуск модуля.
            std::mem::forget(ipk);
        }
        result
    }
}

/// Скачанный ipk: удаляется в любом исходе, кроме остановки модуля посреди установки
/// ([`PackageOps::install_end`]). Недокачанное рядом — `awgm-fetch`: следующая попытка его
/// продолжит.
#[derive(Debug)]
struct Ipk(PathBuf);

impl Drop for Ipk {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Годна ли запись для загрузки.
fn check_record(record: &PackageRecord, installed: Option<&str>) -> Result<(), PackageOpError> {
    let refused = |why: String| Err(PackageOpError::Refused(why));
    if !valid_filename(&record.filename) {
        return refused(format!("недопустимое имя файла пакета {:?}", record.filename));
    }
    let version = &record.version;
    if version.is_empty() || version.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return refused("версия пакета пуста или содержит недопустимые символы".to_owned());
    }
    if !is_supported(version, MINIMUM_VERSION) {
        return refused(format!("версия пакета {version} ниже минимальной {MINIMUM_VERSION}"));
    }
    if let Some(installed) = installed
        && compare_versions(version, installed) != Ordering::Greater
    {
        return Err(PackageOpError::UpToDate(format!("в репозитории {version}, установлена {installed}")));
    }
    if let Some(size) = record.size.filter(|size| *size > MAX_IPK) {
        return refused(format!("размер пакета {size} Б больше предела {MAX_IPK} Б"));
    }
    Ok(())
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
