//! Разбор аргументов `serve`, `start`, `stop`, `status` и `cleanup`.

use super::*;

pub(super) struct ServeArgs<'a> {
    pub(super) listen: Option<&'a str>,
    pub(super) data_dir: PathBuf,
    pub(super) rci: Option<&'a str>,
    pub(super) sys_root: PathBuf,
    /// `--module <имя>=<каталог>` по порядку флагов (только dev).
    #[cfg(feature = "dev")]
    pub(super) modules: Vec<&'a str>,
}

/// Флаги `serve` парами, каждый не больше раза (`--module` dev-сборки — сколько угодно).
pub(super) fn parse_serve<'a>(args: &[&'a str]) -> Option<ServeArgs<'a>> {
    let (mut listen, mut data_dir, mut rci, mut sys_root) = (None, None, None, None);
    #[cfg(feature = "dev")]
    let mut modules = Vec::new();
    let mut it = args.iter();
    while let Some(&flag) = it.next() {
        let v = *it.next()?;
        match flag {
            "--listen" if listen.is_none() => listen = Some(v),
            "--data-dir" if data_dir.is_none() => data_dir = Some(PathBuf::from(v)),
            "--rci" if rci.is_none() => rci = Some(v),
            "--sys-root" if sys_root.is_none() => sys_root = Some(PathBuf::from(v)),
            #[cfg(feature = "dev")]
            "--module" => modules.push(v),
            _ => return None,
        }
    }
    Some(ServeArgs {
        listen,
        data_dir: data_dir.unwrap_or_else(|| PathBuf::from(DATA_DIR)),
        rci,
        sys_root: sys_root.unwrap_or_else(|| PathBuf::from("/")),
        #[cfg(feature = "dev")]
        modules,
    })
}

/// Единственный флаг `stop` и `status`.
pub(crate) fn parse_root(args: &[&str]) -> Option<PathBuf> {
    match args {
        [] => Some("/".into()),
        ["--sys-root", dir] => Some(dir.into()),
        _ => None,
    }
}

pub(crate) struct CommonArgs {
    pub(crate) data_dir: PathBuf,
    pub(crate) rci: Option<SocketAddr>,
    pub(crate) sys_root: PathBuf,
}

/// Флаги `start` и `cleanup` — те же, что у `serve`, кроме `--listen` и `--module`.
pub(crate) fn parse_common(args: &[&str]) -> Option<CommonArgs> {
    let (mut data_dir, mut rci, mut sys_root) = (None, None, None);
    let mut it = args.iter();
    while let Some(&flag) = it.next() {
        let v = *it.next()?;
        match flag {
            "--data-dir" if data_dir.is_none() => data_dir = Some(v),
            "--rci" if rci.is_none() => rci = Some(v.parse().ok()?),
            "--sys-root" if sys_root.is_none() => sys_root = Some(v),
            _ => return None,
        }
    }
    Some(CommonArgs { data_dir: data_dir.unwrap_or(DATA_DIR).into(), rci, sys_root: sys_root.unwrap_or("/").into() })
}

/// Метка dev-сборки: её строку `scripts/rust-dev-gate.sh` ищет в бинаре и не пускает такой
/// бинарь в выпуск. Печатается при старте `serve` — оптимизатор строку не выбросит.
#[cfg(feature = "dev")]
pub(super) const DEV_MARKER: &str = "AWGM-DEV-UNSIGNED-MODULES";

/// Системный путь под `--sys-root` (на роутере — `/`, путь не меняется).
pub(crate) fn under(root: &Path, abs: impl AsRef<Path>) -> PathBuf {
    let abs = abs.as_ref();
    root.join(abs.strip_prefix("/").unwrap_or(abs))
}
