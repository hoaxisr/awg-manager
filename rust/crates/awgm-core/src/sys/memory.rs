//! Память процессов AWG Manager для «Обзора»: оба процесса ядра и группа процессов каждого
//! запущенного модуля (pgid = pid модуля, `module/sup`). Перебор имён `/proc` + `getpgid`, `status`
//! читается только у своих: `status` всех процессов роутера раз в 3 с — дорого.

use std::io::ErrorKind;
use std::path::Path;

use awgm_proto::name::ModuleName;
use serde::Serialize;

use super::procfs::kb;

/// Чьи процессы считать.
#[derive(Default)]
pub struct Procs {
    /// `supervise` — родитель `serve`; `None` — ядро запущено без надзора.
    pub supervisor: Option<i32>,
    /// Запущенные модули и pid их процессов.
    pub modules: Vec<(ModuleName, i32)>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleMem {
    pub name: ModuleName,
    /// Нет — память какого-то процесса группы прочесть не удалось.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rss_kb: Option<u32>,
}

#[derive(Debug)]
pub struct Memory {
    /// `serve` и `supervise`.
    pub panel_kb: Option<u32>,
    pub modules: Vec<ModuleMem>,
}

impl Memory {
    /// Панель и все модули; любого слагаемого нет — нет и суммы.
    pub fn total_kb(&self) -> Option<u32> {
        self.modules.iter().try_fold(self.panel_kb?, |sum, m| sum.checked_add(m.rss_kb?))
    }
}

/// `VmRSS` из `<status>`. `Ok(None)` — памяти нет: процесса уже нет или он зомби.
fn rss(status: &Path) -> Result<Option<u32>, ()> {
    let text = match std::fs::read_to_string(status) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound || e.raw_os_error() == Some(libc::ESRCH) => return Ok(None),
        Err(_) => return Err(()),
    };
    match kb(&text, "VmRSS") {
        Some(v) => Ok(Some(v)),
        None if text.contains("\nState:") && !text.contains("\nVmRSS:") => Ok(None),
        None => Err(()),
    }
}

pub fn measure(proc: &Path, procs: &Procs) -> Memory {
    let own = rss(&proc.join("self/status")).ok().flatten();
    let parent = procs.supervisor.map_or(Ok(None), |p| rss(&proc.join(p.to_string()).join("status")));
    let panel_kb = own.zip(parent.ok()).and_then(|(a, b)| a.checked_add(b.unwrap_or(0)));
    Memory { panel_kb, modules: groups(proc, &procs.modules) }
}

/// Строка на модуль, у группы которого есть память; порядок — как в `modules`.
fn groups(proc: &Path, modules: &[(ModuleName, i32)]) -> Vec<ModuleMem> {
    if modules.is_empty() {
        return Vec::new();
    }
    // Сумма по группе: `None` — процессов не нашлось, `Err` — чью-то память не прочитали.
    let mut sums: Vec<Option<Result<u32, ()>>> = vec![None; modules.len()];
    let Ok(dir) = std::fs::read_dir(proc) else {
        return modules.iter().map(|(name, _)| ModuleMem { name: name.clone(), rss_kb: None }).collect();
    };
    for entry in dir.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<i32>().ok()) else { continue };
        // SAFETY: getpgid(2) без указателей; процесса уже нет — `-1`, не равный ни одному pid.
        let group = unsafe { libc::getpgid(pid) };
        let Some(i) = modules.iter().position(|&(_, leader)| leader == group) else { continue };
        let kb = match rss(&entry.path().join("status")) {
            Ok(None) => continue,
            other => other.map(Option::unwrap_or_default),
        };
        sums[i] = Some(sums[i].unwrap_or(Ok(0)).and_then(|sum| sum.checked_add(kb?).ok_or(())));
    }
    modules.iter().zip(sums).filter_map(|((name, _), sum)| Some(ModuleMem { name: name.clone(), rss_kb: sum?.ok() })).collect()
}

#[cfg(test)]
#[path = "memory_tests.rs"]
mod tests;
