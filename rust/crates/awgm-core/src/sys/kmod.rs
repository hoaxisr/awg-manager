//! Модуль ядра amneziawg (Р8, Q11). Файл кладёт установщик в `<data-dir>/modules` рядом
//! с маркером `model` — моделью, под которую он собран. Грузим, только если маркер равен
//! модели из `/etc/components.xml`: чужой `.ko` (другой SoC той же арки) vermagic не
//! ловит и роняет ядро (заметка `reference_keenetic_kernel_config_per_soc`).

use super::exec::{Cmd, ExecError, INSMOD, RMMOD, Runner};
use std::io::Read;
use std::path::{Path, PathBuf};

pub const MODULE: &str = "amneziawg";
/// `model` и `version` — одна строка; больше не читаем.
const SMALL_MAX: u64 = 256;

pub struct Kmod {
    /// `<data-dir>/modules`: `amneziawg.ko`, `version`, `model`.
    pub dir: PathBuf,
    /// В проде — `/sys/module`.
    pub sys_module: PathBuf,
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
    #[error("модуль ядра собран для {marker:?}, а роутер — {model}")]
    ForeignModel { marker: String, model: String },
    #[error("модель роутера неизвестна: модуль ядра не загружен")]
    UnknownModel,
    #[error("модуль ядра: {0}")]
    Exec(#[from] ExecError),
}

impl Kmod {
    pub fn new(dir: PathBuf, sys_module: PathBuf, model: Option<String>) -> Kmod {
        Kmod { dir, sys_module, model, gate: tokio::sync::Mutex::new(()) }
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

    pub fn disk_version(&self) -> Option<String> {
        read_line(&self.dir.join("version"))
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

    /// Файл модуля, если он есть и собран под эту модель.
    fn fitting(&self) -> Result<PathBuf, KmodError> {
        let ko = self.dir.join(format!("{MODULE}.ko"));
        if !ko.is_file() {
            return Err(KmodError::NoFile(ko));
        }
        let model = self.model.as_deref().ok_or(KmodError::UnknownModel)?;
        // Нет маркера — модель файла не доказана: тот же отказ, что и чужая.
        let marker = read_line(&self.dir.join("model")).unwrap_or_default();
        if marker != model {
            return Err(KmodError::ForeignModel { marker, model: model.to_owned() });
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
        run.run(&Cmd { program: RMMOD, args: vec![MODULE.to_owned()], stdin: None }).await?;
        self.ensure_gated(run).await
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

    fn fx(model: Option<&str>, marker: Option<&str>) -> Fx {
        let d = TmpDir::new("kmod");
        let k = Kmod::new(d.join("modules"), d.join("sys_module"), model.map(str::to_owned));
        std::fs::create_dir_all(&k.dir).unwrap();
        std::fs::create_dir_all(&k.sys_module).unwrap();
        std::fs::write(k.dir.join("amneziawg.ko"), b"\x7fELF").unwrap();
        if let Some(m) = marker {
            std::fs::write(k.dir.join("model"), format!("{m}\n")).unwrap();
        }
        Fx { _d: d, k }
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
        // Загружен — ни файла, ни маркера не смотрим: модуль уже в ядре.
        let f = fx(None, None);
        load(&f.k, None);
        let rec = Recorder::default();
        f.k.ensure(&rec).await.unwrap();
        assert!(rec.lines().is_empty(), "{:?}", rec.lines());
    }

    // Мутации: `available` = `loaded` → красный первый случай; без маркера → красный чужой.
    #[test]
    fn kmod_available_before_first_load() {
        let f = fx(Some("KN-1810"), Some("KN-1810"));
        assert!(f.k.available() && !f.k.loaded());
        std::fs::remove_file(f.k.dir.join("amneziawg.ko")).unwrap();
        assert!(!f.k.available());
        load(&f.k, None);
        assert!(f.k.available());

        assert!(!fx(Some("KN-1810"), Some("KN-1010")).k.available());
        assert!(!fx(None, Some("KN-1010")).k.available());
    }

    #[tokio::test]
    async fn tunnels_q3_kmod_ensure_insmods_when_marker_matches() {
        let f = fx(Some("KN-1810"), Some("KN-1810"));
        let rec = Recorder::default();
        f.k.ensure(&rec).await.unwrap();
        assert_eq!(rec.lines(), vec![format!("insmod {}", f.k.dir.join("amneziawg.ko").display())]);

        let rec = Recorder::default();
        rec.rule("amneziawg.ko", Reply::Fail);
        assert!(matches!(f.k.ensure(&rec).await, Err(KmodError::Exec(ExecError::Failed { .. }))));

        std::fs::remove_file(f.k.dir.join("amneziawg.ko")).unwrap();
        let rec = Recorder::default();
        assert!(matches!(f.k.ensure(&rec).await, Err(KmodError::NoFile(p)) if p == f.k.dir.join("amneziawg.ko")));
        assert!(rec.lines().is_empty());
    }

    #[tokio::test]
    async fn tunnels_r8_kmod_refuses_foreign_or_missing_marker() {
        let rec = Recorder::default();
        let f = fx(Some("KN-1810"), Some("KN-1010"));
        let e = f.k.ensure(&rec).await.unwrap_err();
        assert!(matches!(&e, KmodError::ForeignModel { marker, model } if marker == "KN-1010" && model == "KN-1810"), "{e:?}");

        let f = fx(Some("KN-1810"), None);
        let e = f.k.ensure(&rec).await.unwrap_err();
        assert!(matches!(&e, KmodError::ForeignModel { marker, .. } if marker.is_empty()), "{e:?}");

        // Маркер — модель целиком, не её начало.
        let f = fx(Some("KN-1810"), Some("KN-18"));
        assert!(matches!(f.k.ensure(&rec).await, Err(KmodError::ForeignModel { .. })));

        let f = fx(None, Some("KN-1810"));
        assert!(matches!(f.k.ensure(&rec).await, Err(KmodError::UnknownModel)));
        assert!(rec.lines().is_empty(), "{:?}", rec.lines());
    }

    #[test]
    fn tunnels_q11_restart_needed_only_when_both_known_and_differ() {
        let f = fx(Some("KN-1810"), Some("KN-1810"));
        let k = &f.k;
        assert!(!k.loaded());
        assert_eq!((k.loaded_version(), k.disk_version()), (None, None));
        assert!(!k.restart_needed(), "ничего не известно");

        std::fs::write(k.dir.join("version"), "1.0.20251104\n").unwrap();
        assert_eq!(k.disk_version().as_deref(), Some("1.0.20251104"));
        assert!(!k.restart_needed(), "не загружен");

        load(k, None);
        assert!(k.loaded());
        assert!(!k.restart_needed(), "версия загруженного неизвестна");

        load(k, Some("1.0.20251104"));
        assert_eq!(k.loaded_version().as_deref(), Some("1.0.20251104"));
        assert!(!k.restart_needed(), "те же");

        load(k, Some("1.0.20250901"));
        assert!(k.restart_needed());

        std::fs::remove_file(k.dir.join("version")).unwrap();
        assert!(!k.restart_needed(), "версия на диске неизвестна");
        std::fs::write(k.dir.join("version"), "\n").unwrap();
        assert!(!k.restart_needed(), "пустой файл — не версия");
    }

    #[tokio::test]
    async fn tunnels_q11_reload_is_rmmod_then_insmod() {
        let f = fx(Some("KN-1810"), Some("KN-1810"));
        load(&f.k, Some("1"));
        let rec = Recorder::default();
        let m = f.k.sys_module.join(MODULE);
        rec.rule("amneziawg", Reply::Call(Box::new(move || {
            // rmmod снимает модуль из sysfs. Подстрока совпадает и с путём insmod — там
            // каталога уже нет, снос ничего не меняет.
            let _ = std::fs::remove_dir_all(&m);
        })));
        f.k.reload(&rec).await.unwrap();
        assert_eq!(rec.lines(), vec!["rmmod amneziawg".to_owned(), format!("insmod {}", f.k.dir.join("amneziawg.ko").display())]);

        load(&f.k, Some("1"));
        let rec = Recorder::default();
        rec.rule("amneziawg", Reply::Fail);
        assert!(matches!(f.k.reload(&rec).await, Err(KmodError::Exec(_))));
        assert_eq!(rec.lines(), vec!["rmmod amneziawg".to_owned()]);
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
        let f = fx(Some("KN-1810"), Some("KN-1810"));
        let run = Insmod { sys_module: f.k.sys_module.clone(), calls: Default::default(), foreign: false };
        let (a, b) = tokio::join!(f.k.ensure(&run), f.k.ensure(&run));
        assert!(a.is_ok() && b.is_ok(), "{a:?} {b:?}");
        assert_eq!(run.calls.load(std::sync::atomic::Ordering::SeqCst), 1);

        let f = fx(Some("KN-1810"), Some("KN-1810"));
        let run = Insmod { sys_module: f.k.sys_module.clone(), calls: Default::default(), foreign: true };
        assert!(f.k.ensure(&run).await.is_ok());
    }
}
