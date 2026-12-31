//! Итог обновления (B32, B33): `update.json` в `RUN_DIR`, до перезагрузки роутера. Пишет сценарий (`apply`), читает
//! ядро — и пережившее обновление, и запущенное им. Отказ до сценария ядро складывает в ту же форму само.

use std::io;
use std::path::Path;

use awgm_proto::error::Code;
use awgm_proto::package;
use serde::{Deserialize, Serialize};

use crate::sys::tmpfs;

const RESULT_FILE: &str = "update.json";
/// Держит сценарий, пока жив; в нём его pid.
pub const LOCK_FILE: &str = "update.lock";
/// Вывод идущей команды `opkg`.
pub const OUTPUT_FILE: &str = "update.out";

/// Пределы списка причин: его показывает панель.
const ERRORS_MAX: usize = 8;
const ERROR_MAX: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    /// До сценария: ничего не изменилось.
    Download,
    Install,
}

/// Что посоветовать.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hint {
    /// Репозитории недоступны.
    Dns,
    Space,
    /// Работает другой `opkg`.
    Lock,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    /// Какую версию ставили.
    pub version: String,
    pub ok: bool,
    /// Секунды Unix.
    pub at: u64,
    pub stage: Stage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<Code>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hint: Option<Hint>,
    /// Код `opkg install`; снят сигналом — нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opkg_code: Option<i32>,
    /// Причины словами `opkg`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub errors: Vec<String>,
}

impl Outcome {
    pub fn done(version: &str, at: u64) -> Outcome {
        Outcome { version: version.to_owned(), ok: true, at, stage: Stage::Install, code: None, message: None, hint: None, opkg_code: None, errors: Vec::new() }
    }

    pub fn failed(version: &str, at: u64, stage: Stage, code: Code, message: String) -> Outcome {
        Outcome { ok: false, stage, code: Some(code), message: Some(message), ..Outcome::done(version, at) }
    }
}

/// Причины из вывода `opkg`, последние `ERRORS_MAX`: строки ` * …` после «Collected errors:» и отказ сценария пакета
/// (`awgm: …`) — о нём `opkg` скажет только, что тот не удался. Повторы и отказы убрать прежние файлы (на исход не
/// влияют) пропускаются.
pub fn collected(output: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let theirs = output.lines().skip_while(|l| !l.starts_with("Collected errors:")).filter_map(|l| l.strip_prefix(" * "));
    for l in output.lines().filter_map(|l| l.strip_prefix(package::NAME)?.strip_prefix(": ")).chain(theirs) {
        let mut l = without_logins(l.trim());
        l.truncate(l.floor_char_boundary(ERROR_MAX));
        if !l.is_empty() && !l.starts_with("remove_obsolesced_files:") && !found.contains(&l) {
            found.push(l);
        }
    }
    found.split_off(found.len().saturating_sub(ERRORS_MAX))
}

/// Без имени и пароля в адресах: у своего репозитория они бывают.
fn without_logins(line: &str) -> String {
    let mut parts = line.split("://");
    let mut out = parts.next().unwrap_or_default().to_owned();
    for p in parts {
        let host = p.find(|c: char| c == '/' || c.is_whitespace()).unwrap_or(p.len());
        out.push_str("://");
        out.push_str(p[..host].rfind('@').map_or(p, |at| &p[at + 1..]));
    }
    out
}

/// По всему выводу: `preinst` пишет о нехватке места раньше «Collected errors:».
pub fn hint(output: &str) -> Option<Hint> {
    let text = output.to_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| text.contains(w));
    if says(&["could not lock"]) {
        Some(Hint::Lock)
    } else if says(&["no space left", "мало места"]) {
        Some(Hint::Space)
    } else if says(&["bad address", "unable to resolve", "wget returned", "failed to download"]) {
        Some(Hint::Dns)
    } else {
        None
    }
}

pub fn write(run: &Path, o: &Outcome) -> io::Result<()> {
    tmpfs::write(&run.join(RESULT_FILE), &serde_json::to_vec(o)?)
}

/// Не прочитался — как не было.
pub fn read(run: &Path) -> Option<Outcome> {
    tmpfs::read_json(&run.join(RESULT_FILE))
}

pub fn remove(run: &Path) -> io::Result<()> {
    tmpfs::remove(&run.join(RESULT_FILE))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::testutil::TmpDir;

    /// `opkg install` пакета без зависимости в фидах (стенд 23.12): код 0, ничего не поставлено.
    pub(crate) const NO_DEP: &str = "Unknown package 'x'.\n * до заголовка — не причина\nCollected errors:\n * pkg_hash_fetch_best_installation_candidate: Packages for x found, but incompatible\n * satisfy_dependencies_for: Cannot satisfy the following dependencies for awgm:\n *  x\n * opkg_install_cmd: Cannot install package awgm.\n";

    // Мутации: строки до «Collected errors:»; первые вместо последних; без предела длины; обрез по байту;
    // повторы; отказы уборки; слов `preinst` нет → красный.
    #[test]
    fn b33_collected_errors() {
        let got = collected(NO_DEP);
        assert_eq!(got.len(), 4, "{got:?}");
        assert!(got[0].starts_with("pkg_hash_fetch") && got[2] == "x", "{got:?}");
        assert_eq!(collected("Configuring awgm.\n * строка"), [""; 0]);
        let refused = "\nawgm: на /opt мало места: свободно 1 КиБ, нужно 2 КиБ.\nОсвободите место.\nCollected errors:\n * pkg_run_script: x\n";
        assert_eq!(collected(refused), ["на /opt мало места: свободно 1 КиБ, нужно 2 КиБ.", "pkg_run_script: x"]);

        let many: String = (0..20).map(|n| format!(" * e{n}\n * e{n}\n * remove_obsolesced_files: /opt/x\n")).collect();
        let want: Vec<String> = (12..20).map(|n| format!("e{n}")).collect();
        assert_eq!(collected(&format!("Collected errors:\n{many}")), want);
        let long = &collected(&format!("Collected errors:\n * a{}\n", "я".repeat(600)))[0];
        assert_eq!(long.len(), ERROR_MAX - 1);
    }

    // Мутации: вывод как есть; срез до первой `@`; срез по `@` в пути → красный.
    #[test]
    fn b33_no_logins_in_errors() {
        let out = "Collected errors:\n * Failed to download http://me:p@ss@host/a@b, http://two:word@h2 and https://plain/x@y\n";
        assert_eq!(collected(out), ["Failed to download http://host/a@b, http://h2 and https://plain/x@y"]);
    }

    // Мутации: `None` всегда; без любой из строк-образцов → красный.
    #[test]
    fn b33_hint_by_output() {
        for (line, want) in [
            (" * opkg_conf_load: Could not lock /opt/tmp/opkg.lock: Resource temporarily unavailable.", Some(Hint::Lock)),
            ("awgm: мало места на накопителе: нужно 9 МиБ", Some(Hint::Space)),
            (" * write: No space left on device.", Some(Hint::Space)),
            (" * opkg_download: Failed to download http://h/Packages.gz", Some(Hint::Dns)),
            ("wget: unable to resolve host address 'h'", Some(Hint::Dns)),
            ("wget: bad address 'h'", Some(Hint::Dns)),
            (" * http_download: wget returned 4.", Some(Hint::Dns)),
            (NO_DEP, None),
        ] {
            assert_eq!(hint(line), want, "{line}");
        }
    }

    // Мутации: `read` мимо файла `write`; поля без camelCase; пустые поля в JSON → красный.
    #[test]
    fn b33_outcome_round_trip() {
        let d = TmpDir::new("update-outcome");
        assert_eq!(read(&d), None);
        let ok = Outcome::done("3.0.1", 7);
        let bad = Outcome { hint: Some(Hint::Lock), opkg_code: Some(255), errors: vec!["e".into()], ..Outcome::failed("3.0.1", 7, Stage::Install, Code::Internal, "м".into()) };
        for (o, json) in [
            (&ok, r#"{"version":"3.0.1","ok":true,"at":7,"stage":"install"}"#),
            (&bad, r#"{"version":"3.0.1","ok":false,"at":7,"stage":"install","code":"internal","message":"м","hint":"lock","opkgCode":255,"errors":["e"]}"#),
        ] {
            write(&d, o).unwrap();
            assert_eq!(std::fs::read_to_string(d.join(RESULT_FILE)).unwrap(), json);
            assert_eq!(read(&d).as_ref(), Some(o));
        }
        remove(&d).unwrap();
        assert_eq!(read(&d), None);
    }
}
