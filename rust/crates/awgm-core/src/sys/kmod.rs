//! Модуль ядра amneziawg (Р8, Q11). Файлы всех групп архитектуры ставит пакет; нужный
//! выбирается по модели при каждой загрузке (`kmod_table`), копий и маркеров нет (Q1(а)).
//! Чужой `.ko` той же арки (другой SoC) vermagic не ловит и роняет ядро, поэтому выбор —
//! только по таблице (заметка `reference_keenetic_kernel_config_per_soc`).

use super::exec::{Cmd, ExecError, INSMOD, RMMOD, Runner};
use super::kmod_table::{self, KMOD_VERSION};
use super::netdev::{self, DevKind};
use super::vermagic;
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MODULE: &str = "amneziawg";
/// `version` и `osrelease` — одна строка; больше не читаем.
const SMALL_MAX: u64 = 256;

pub struct Kmod {
    /// `KMOD_DIR`: `amneziawg-<группа>.ko` из пакета.
    pub dir: PathBuf,
    /// В проде — `/sys/module`.
    pub sys_module: PathBuf,
    /// В проде — `/proc`.
    pub proc: PathBuf,
    /// Модель из `/etc/components.xml`; `None` — не прочиталась.
    pub model: Option<String>,
    /// `ensure` и `reload` по одному (финальное ревью I1): две задачи kernel после
    /// перезагрузки роутера иначе обе шлют `insmod`, проигравшая получает EEXIST и стоит
    /// в `NoModule` до действия пользователя.
    gate: tokio::sync::Mutex<()>,
}

#[derive(Debug, thiserror::Error)]
pub enum KmodError {
    #[error("нет модуля ядра {0}")]
    NoFile(PathBuf),
    #[error("модуль ядра собран для ядра {module}, а на роутере {kernel}")]
    ForeignKernel { module: String, kernel: String },
    #[error("модель роутера неизвестна или без модуля ядра: модуль не загружен")]
    UnknownModel,
    #[error("модуль ядра: {0}")]
    Exec(#[from] ExecError),
}

impl Kmod {
    pub fn new(dir: PathBuf, sys_module: PathBuf, proc: PathBuf, model: Option<String>) -> Kmod {
        Kmod { dir, sys_module, proc, model, gate: tokio::sync::Mutex::new(()) }
    }

    /// `/sys/module/<имя>` появляется ещё в состоянии COMING (init модуля не закончен).
    /// Нам этого хватает: модуль грузит один владелец (`ensure` в задаче туннеля), и к
    /// возврату его же insmod init уже завершён.
    pub fn loaded(&self) -> bool {
        self.sys_module.join(MODULE).exists()
    }

    pub fn loaded_version(&self) -> Option<String> {
        read_line(&self.sys_module.join(MODULE).join("version"))
    }

    /// Версия файла, который загрузил бы `ensure`; грузить нечего — `None`, и перезапуск
    /// (выгрузка) не предлагается.
    pub fn disk_version(&self) -> Option<String> {
        self.fitting().ok().map(|_| KMOD_VERSION.to_owned())
    }

    /// Q11: на диске другой модуль, чем загружен, — нужен перезапуск kernel-туннелей.
    /// Неизвестная версия с любой стороны — не повод.
    pub fn restart_needed(&self) -> bool {
        matches!((self.loaded_version(), self.disk_version()), (Some(l), Some(d)) if l != d)
    }

    /// Туннелю kernel модуль достанется: уже в ядре или файл пройдёт проверку `ensure`.
    /// До первого kernel-туннеля модуль не загружен, и `loaded` об этом не говорит.
    pub fn available(&self) -> bool {
        self.loaded() || self.fitting().is_ok()
    }

    /// Файл группы этой модели, если он есть и собран под это ядро (B6, B7).
    fn fitting(&self) -> Result<PathBuf, KmodError> {
        let group = self.model.as_deref().and_then(kmod_table::group).ok_or(KmodError::UnknownModel)?;
        let ko = self.dir.join(format!("{MODULE}-{group}.ko"));
        if !ko.is_file() {
            return Err(KmodError::NoFile(ko));
        }
        // Ядро или `vermagic` не прочитались — сверять нечем, решает `insmod`.
        if let Some(kernel) = read_line(&self.proc.join("sys/kernel/osrelease"))
            && let Ok(bytes) = std::fs::read(&ko)
            && let Some(module) = vermagic::kernel_of(&bytes)
            && module != kernel
        {
            return Err(KmodError::ForeignKernel { module: module.to_owned(), kernel });
        }
        Ok(ko)
    }

    pub async fn ensure(&self, run: &dyn Runner) -> Result<(), KmodError> {
        let _g = self.gate.lock().await;
        self.ensure_gated(run).await
    }

    async fn ensure_gated(&self, run: &dyn Runner) -> Result<(), KmodError> {
        if self.loaded() {
            return Ok(());
        }
        let ko = self.fitting()?;
        match run.run(&Cmd { program: INSMOD, args: vec![ko.to_string_lossy().into_owned()], stdin: None }).await {
            // Отказ, а модуль в ядре (EEXIST: загрузил не мы) — цель достигнута.
            Err(_) if self.loaded() => Ok(()),
            r => r.map(drop).map_err(KmodError::from),
        }
    }

    /// Q11: выгрузка и загрузка с диска; kernel-туннели к этому моменту остановлены
    /// вызывающим. Выгрузка не удалась — загрузки нет. Под тем же замком, что `ensure`:
    /// старт, поднявший модуль между `rmmod` и `insmod`, сорвал бы перезагрузку.
    pub async fn reload(&self, run: &dyn Runner) -> Result<(), KmodError> {
        let _g = self.gate.lock().await;
        // Нечего грузить взамен — рабочий модуль не выгружаем.
        self.fitting()?;
        self.unload(run).await?;
        self.ensure_gated(run).await
    }

    /// Выгрузка при удалении пакета: `false` — модуля нет или он занят. Устройства под `sysfs`
    /// (`/sys/class/net`) в `refcnt` не видны — их ядро ОС не считает, и `rmmod` снёс бы их молча.
    pub async fn unload_idle(&self, sysfs: &Path, run: &dyn Runner) -> Result<bool, KmodError> {
        let _g = self.gate.lock().await;
        let devices = || netdev::names(sysfs).map_or(true, |n| n.iter().any(|d| netdev::kind(sysfs, d) == DevKind::Amneziawg));
        let refs = || read_line(&self.sys_module.join(MODULE).join("refcnt"));
        // Счётчик не прочитан — решает `rmmod`.
        if !self.loaded() || devices() || refs().is_some_and(|n| n != "0") {
            return Ok(false);
        }
        self.unload(run).await.map(|()| true)
    }

    async fn unload(&self, run: &dyn Runner) -> Result<(), KmodError> {
        run.run(&Cmd { program: RMMOD, args: vec![MODULE.to_owned()], stdin: None }).await.map(drop).map_err(KmodError::from)
    }
}

/// Первая строка файла без пробелов по краям; нет файла или пусто — `None`.
fn read_line(path: &Path) -> Option<String> {
    let mut s = String::new();
    std::fs::File::open(path).ok()?.take(SMALL_MAX).read_to_string(&mut s).ok()?;
    Some(s.lines().next()?.trim().to_owned()).filter(|l| !l.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::exec::{Recorder, Reply};
    use crate::testutil::TmpDir;

    struct Fx {
        _d: TmpDir,
        k: Kmod,
    }

    /// В каталоге — файл группы KN-1810, собранный под `4.9-ndm-5`; `osrelease` пуст.
    fn fx(model: Option<&str>) -> Fx {
        let d = TmpDir::new("kmod");
        let k = Kmod::new(d.join("kmod"), d.join("sys_module"), d.join("proc"), model.map(str::to_owned));
        for dir in [&k.dir, &k.sys_module, &k.proc.join("sys/kernel")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(ko(&k), b"\x7fELF\0vermagic=4.9-ndm-5 SMP mod_unload\0").unwrap();
        Fx { _d: d, k }
    }

    fn ko(k: &Kmod) -> PathBuf {
        k.dir.join("amneziawg-KN-1810.ko")
    }

    fn load(k: &Kmod, version: Option<&str>) {
        let m = k.sys_module.join(MODULE);
        std::fs::create_dir_all(&m).unwrap();
        if let Some(v) = version {
            std::fs::write(m.join("version"), format!("{v}\n")).unwrap();
        }
    }

    #[tokio::test]
    async fn tunnels_q3_kmod_ensure_loaded_runs_nothing() {
        // Загружен — ни модели, ни файла не смотрим: модуль уже в ядре.
        let f = fx(None);
        load(&f.k, None);
        let rec = Recorder::default();
        f.k.ensure(&rec).await.unwrap();
        assert!(rec.lines().is_empty(), "{:?}", rec.lines());
    }

    // Мутации: `available` = `loaded` → красный первый случай; без таблицы → красный чужой.
    #[test]
    fn kmod_available_before_first_load() {
        let f = fx(Some("KN-1810"));
        assert!(f.k.available() && !f.k.loaded());
        std::fs::remove_file(ko(&f.k)).unwrap();
        assert!(!f.k.available());
        load(&f.k, None);
        assert!(f.k.available());

        assert!(!fx(Some("KN-1012")).k.available(), "файла своей группы нет");
        assert!(!fx(None).k.available());
    }

    #[tokio::test]
    async fn tunnels_q3_kmod_ensure_insmods_group_file() {
        let f = fx(Some("KN-1810"));
        let rec = Recorder::default();
        f.k.ensure(&rec).await.unwrap();
        assert_eq!(rec.lines(), vec![format!("insmod {}", ko(&f.k).display())]);

        let rec = Recorder::default();
        rec.rule("amneziawg", Reply::Fail);
        assert!(matches!(f.k.ensure(&rec).await, Err(KmodError::Exec(ExecError::Failed { .. }))));

        std::fs::remove_file(ko(&f.k)).unwrap();
        let rec = Recorder::default();
        assert!(matches!(f.k.ensure(&rec).await, Err(KmodError::NoFile(p)) if p == ko(&f.k)));
        assert!(rec.lines().is_empty());
    }

    // Мутации: точное равенство модели и имени файла; файл по умолчанию для чужой → красный.
    #[tokio::test]
    async fn kmod_b6_group_by_model() {
        // NC — международное имя того же железа.
        for model in ["KN-1010", "NC-1010", "ku_rd"] {
            let f = fx(Some(model));
            let rec = Recorder::default();
            f.k.ensure(&rec).await.unwrap();
            assert_eq!(rec.lines(), vec![format!("insmod {}", ko(&f.k).display())], "{model}");
        }
        for model in [Some("KN-9999"), Some("KN-181"), None] {
            let f = fx(model);
            std::fs::write(f.k.dir.join("amneziawg.ko"), b"\x7fELF").unwrap();
            let rec = Recorder::default();
            let e = f.k.ensure(&rec).await.unwrap_err();
            assert!(matches!(e, KmodError::UnknownModel), "{model:?}: {e:?}");
            assert!(rec.lines().is_empty(), "{:?}", rec.lines());
        }
    }

    // Мутации: без сверки → `insmod` чужого ядра; сверять всю строку `vermagic` → свой отвергнут.
    #[tokio::test]
    async fn kmod_b7_refuses_foreign_kernel() {
        let f = fx(Some("KN-1810"));
        let release = f.k.proc.join("sys/kernel/osrelease");
        std::fs::write(&release, "4.9-ndm-6\n").unwrap();
        let rec = Recorder::default();
        let e = f.k.ensure(&rec).await.unwrap_err();
        assert_eq!(e.to_string(), "модуль ядра собран для ядра 4.9-ndm-5, а на роутере 4.9-ndm-6");
        assert!(rec.lines().is_empty() && !f.k.available(), "{:?}", rec.lines());

        std::fs::write(&release, "4.9-ndm-5\n").unwrap();
        f.k.ensure(&rec).await.unwrap();
        // Ядро не прочиталось — решает `insmod`.
        std::fs::remove_file(&release).unwrap();
        f.k.ensure(&rec).await.unwrap();
        assert_eq!(rec.lines().len(), 2, "{:?}", rec.lines());
    }

    // Мутации: версия на диске без проверки файла → перезапуск без файла, красный;
    // сравнение не с константой → красный.
    #[test]
    fn kmod_q11_restart_needed_against_const() {
        let f = fx(Some("KN-1810"));
        let k = &f.k;
        assert!(!k.loaded());
        assert_eq!(k.loaded_version(), None);
        assert_eq!(k.disk_version().as_deref(), Some(KMOD_VERSION));
        assert!(!k.restart_needed(), "не загружен");

        load(k, None);
        assert!(k.loaded());
        assert!(!k.restart_needed(), "версия загруженного неизвестна");

        load(k, Some(KMOD_VERSION));
        assert!(!k.restart_needed(), "те же");

        load(k, Some("3.1.20250901"));
        assert_eq!(k.loaded_version().as_deref(), Some("3.1.20250901"));
        assert!(k.restart_needed());

        std::fs::remove_file(ko(k)).unwrap();
        assert_eq!(k.disk_version(), None);
        assert!(!k.restart_needed(), "грузить нечего — выгружать незачем");
    }

    #[tokio::test]
    async fn tunnels_q11_reload_is_rmmod_then_insmod() {
        let f = fx(Some("KN-1810"));
        load(&f.k, Some("1"));
        let rec = Recorder::default();
        let m = f.k.sys_module.join(MODULE);
        rec.rule("amneziawg", Reply::Call(Box::new(move || {
            // rmmod снимает модуль из sysfs. Подстрока совпадает и с путём insmod — там
            // каталога уже нет, снос ничего не меняет.
            let _ = std::fs::remove_dir_all(&m);
        })));
        f.k.reload(&rec).await.unwrap();
        assert_eq!(rec.lines(), vec!["rmmod amneziawg".to_owned(), format!("insmod {}", ko(&f.k).display())]);

        load(&f.k, Some("1"));
        let rec = Recorder::default();
        rec.rule("amneziawg", Reply::Fail);
        assert!(matches!(f.k.reload(&rec).await, Err(KmodError::Exec(_))));
        assert_eq!(rec.lines(), vec!["rmmod amneziawg".to_owned()]);

        // Мутация: `rmmod` без проверки файла → модуль выгружен, а грузить нечего, красный.
        std::fs::remove_file(ko(&f.k)).unwrap();
        let rec = Recorder::default();
        assert!(matches!(f.k.reload(&rec).await, Err(KmodError::NoFile(_))));
        assert!(rec.lines().is_empty(), "{:?}", rec.lines());
    }

    /// `insmod` как в ядре: модуль уже в `/sys/module` — EEXIST, иначе он появляется.
    /// Уступает рантайму до ответа — второй вызов успевает начаться (`Recorder` синхронен).
    struct Insmod {
        sys_module: PathBuf,
        calls: std::sync::atomic::AtomicUsize,
        /// Модуль загружает кто-то другой, а этот `insmod` получает EEXIST.
        foreign: bool,
    }

    impl Runner for Insmod {
        fn run<'a>(&'a self, _: &'a Cmd) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<crate::sys::exec::Output, ExecError>> + Send + 'a>> {
            Box::pin(async move {
                self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                tokio::task::yield_now().await;
                let m = self.sys_module.join(MODULE);
                let eexist = || ExecError::Failed { line: "insmod".into(), code: 1, stderr: "File exists".into() };
                if m.exists() {
                    return Err(eexist());
                }
                std::fs::create_dir_all(&m).unwrap();
                if self.foreign {
                    return Err(eexist());
                }
                Ok(crate::sys::exec::Output { stdout: String::new() })
            })
        }
    }

    // Финальное ревью I1: две задачи kernel после перезагрузки роутера грузят модуль разом —
    // обе получают Ok, `insmod` один. Мутации: без замка → второй EEXIST, красный; без
    // повторной проверки после отказа → `foreign` красный.
    #[tokio::test]
    async fn tunnels_i1_kmod_concurrent_ensure_one_insmod() {
        let f = fx(Some("KN-1810"));
        let run = Insmod { sys_module: f.k.sys_module.clone(), calls: Default::default(), foreign: false };
        let (a, b) = tokio::join!(f.k.ensure(&run), f.k.ensure(&run));
        assert!(a.is_ok() && b.is_ok(), "{a:?} {b:?}");
        assert_eq!(run.calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        let f = fx(Some("KN-1810"));
        let run = Insmod { sys_module: f.k.sys_module.clone(), calls: Default::default(), foreign: true };
        assert!(f.k.ensure(&run).await.is_ok());
    }
}
