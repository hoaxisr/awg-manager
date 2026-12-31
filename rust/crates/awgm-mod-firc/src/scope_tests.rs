//! B30: когда настройки `fircd` можно читать и писать.

use super::*;
use crate::test_opkg::{end, left_running};
use awgm_devkit::TmpDir;
use awgm_proto::env as ev;
use std::fs;

/// Роутер с файлом данных `data` и пакетом версии `package`.
fn said(data: &str, package: Option<&str>, archived: Option<&str>) -> Result<Option<String>, String> {
    let d = TmpDir::new("scope");
    crate::testutil::layout(&d);
    asked(&d, data, package, archived)
}

fn asked(d: &TmpDir, data: &str, package: Option<&str>, archived: Option<&str>) -> Result<Option<String>, String> {
    let (root, file) = (d.join("root"), d.join("data/firc.json"));
    if let Some(v) = package {
        crate::testutil::write_control(&root, v);
    }
    if !data.is_empty() {
        fs::write(&file, data).unwrap();
    }
    scope_at(&root, |k| match k {
        ev::DATA_FILE => Some(file.display().to_string()),
        BACKUP_VERSION => archived.map(str::to_owned),
        ev::FETCH => None,
        k => Some(k.to_owned()),
    })
}

const OURS: &str = r#"{"schema":1,"owner":"awgm"}"#;

// Мутации: не смотреть владельца, `pending` или установку пакета; версия — только годного пакета → красный.
#[tokio::test]
async fn b30_scope_answers_only_for_our_firc() {
    let v = |s: &str| Ok(Some(s.to_owned()));
    let no = |s: &str| Err(s.to_owned());
    assert_eq!(said(OURS, Some("1.0.0-1"), None), v("1.0.0-1"));
    // Пакет старый или его нет: файлы всё равно наши.
    assert_eq!((said(OURS, Some("0.1"), None), said(OURS, None, None)), (v("0.1"), Ok(None)));
    let apart = no("FIRC работает отдельно от AWG Manager");
    assert_eq!((said("", Some("1.0.0-1"), None), said(r#"{"schema":1,"owner":"user"}"#, Some("1.0.0-1"), None)), (apart.clone(), apart));
    assert_eq!(said(r#"{"schema":1,"owner":"awgm","pending":"return"}"#, Some("1.0.0-1"), None), no("передача FIRC не закончена"));
    assert!(said("{", Some("1.0.0-1"), None).is_err());
    let d = TmpDir::new("scope-opkg");
    crate::testutil::layout(&d);
    let opkg = left_running(&d);
    assert_eq!(asked(&d, OURS, Some("1.0.0-1"), None), no("opkg ещё ставит пакет FIRC"));
    end(opkg);
    assert_eq!(asked(&d, OURS, Some("1.0.0-1"), None), v("1.0.0-1"));
}

// Мутации: сравнивать строками; `!=` вместо «старее»; принять версию без пакета → красный.
#[tokio::test]
async fn b30_scope_refuses_settings_of_a_newer_package() {
    for (have, ok) in [("1.10.0-1", true), ("1.9.0-1", true), ("1.9.0-0", false), ("1.9.0~rc1-1", false)] {
        let want = if ok { Ok(Some(have.to_owned())) } else { Err(format!("в копии настройки FIRC более новой версии (1.9.0-1), на роутере {have}")) };
        assert_eq!(said(OURS, Some(have), Some("1.9.0-1")), want);
    }
    assert_eq!(said(OURS, None, Some("1.9.0-1")), Err("в копии настройки FIRC версии 1.9.0-1, а на роутере пакета FIRC нет".to_owned()));
}
