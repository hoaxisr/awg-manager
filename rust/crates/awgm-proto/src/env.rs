//! Окружение модуля (MODULES.md §0): модуль путей не вычисляет, всё приходит отсюда.

use std::path::PathBuf;

pub const CORE_SOCK: &str = "AWGM_CORE_SOCK";
pub const MODULE_SOCK: &str = "AWGM_MODULE_SOCK";
pub const MODULE_DIR: &str = "AWGM_MODULE_DIR";
pub const DATA_FILE: &str = "AWGM_DATA_FILE";
pub const RUN_DIR: &str = "AWGM_RUN_DIR";
pub const CORE_VERSION: &str = "AWGM_CORE_VERSION";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Env {
    pub core_sock: PathBuf,
    pub module_sock: PathBuf,
    pub module_dir: PathBuf,
    pub data_file: PathBuf,
    pub run_dir: PathBuf,
    pub core_version: String,
}

impl Env {
    /// Все шесть переменных обязательны; отказ называет отсутствующую.
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Result<Env, String> {
        let var = |k: &str| get(k).ok_or_else(|| format!("нет переменной окружения {k}"));
        Ok(Env {
            core_sock: var(CORE_SOCK)?.into(),
            module_sock: var(MODULE_SOCK)?.into(),
            module_dir: var(MODULE_DIR)?.into(),
            data_file: var(DATA_FILE)?.into(),
            run_dir: var(RUN_DIR)?.into(),
            core_version: var(CORE_VERSION)?,
        })
    }

    pub fn from_process() -> Result<Env, String> {
        Env::read(|k| std::env::var(k).ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn full() -> HashMap<&'static str, String> {
        [CORE_SOCK, MODULE_SOCK, MODULE_DIR, DATA_FILE, RUN_DIR, CORE_VERSION]
            .into_iter()
            .map(|k| (k, format!("/v/{k}")))
            .collect()
    }

    // Мутация: `ok_or` по чужому имени / без имени → красный.
    #[test]
    fn env_read_names_missing_variable() {
        let all = full();
        let e = Env::read(|k| all.get(k).cloned()).unwrap();
        assert_eq!(e.data_file, std::path::PathBuf::from("/v/AWGM_DATA_FILE"));
        assert_eq!(e.core_version, "/v/AWGM_CORE_VERSION");
        let mut part = full();
        part.remove(DATA_FILE);
        let err = Env::read(|k| part.get(k).cloned()).unwrap_err();
        assert!(err.contains("AWGM_DATA_FILE"), "{err}");
    }
}
