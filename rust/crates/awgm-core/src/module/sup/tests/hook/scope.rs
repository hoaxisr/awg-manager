//! `bin backup-scope` (MODULES.md §4): тот же вызов, что у хука удаления, но отказ — ответ, а не сбой.

use super::*;

const SAID: &str = "--- backup-scope ---";

async fn mx_scope(hook: &str) -> Mx {
    mx_stopped("aa", &with_hook("exit 0", hook).replace("uninstall", "backup-scope")).await
}

// Мутации: слать `uninstall`; переменная без версии; `AWGM_REPLACED_BY` задана; stdout в никуда → красный.
#[tokio::test]
async fn scope_passes_the_version_and_reads_it_back() {
    let hook = r#"echo "$# $1 ${AWGM_BACKUP_VERSION-нет} ${AWGM_REPLACED_BY-нет}" > "$AWGM_MODULE_DIR/args"; echo 1.0.0-2"#;
    let x = mx_scope(hook).await;
    let c = x.m.claim("aa").await.unwrap();
    let args = || std::fs::read_to_string(x.d.join("aa/args")).unwrap();
    assert_eq!(c.scope(None).await, Ok(Some("1.0.0-2".into())));
    assert_eq!(args(), "1 backup-scope нет нет\n");
    assert_eq!(c.scope(Some("0.9 b".into())).await, Ok(Some("1.0.0-2".into())));
    assert_eq!(args(), "1 backup-scope 0.9 b нет\n");
    assert_eq!(x.info("aa").stderr_tail, [SAID, SAID]);
    drop(c);
    x.fin().await;
}

// Мутации: ненулевой код — успех; отказ строкой `E` → красный.
#[tokio::test]
async fn scope_refusal_is_an_answer() {
    let x = mx_scope("echo 'W не наше' >&2; exit 3").await;
    let c = x.m.claim("aa").await.unwrap();
    crate::log::take_lines();
    assert_eq!(c.scope(None).await, Err(HookError::Failed("код 3".into())));
    let log = crate::log::take_lines();
    assert!(log.contains(&"I модуль aa: backup-scope: код 3".to_owned()) && !log.iter().any(|l| l.starts_with("E ")), "{log:?}");
    let run = x.d.join("aa/run.sh");
    let text = std::fs::read_to_string(&run).unwrap();
    std::fs::write(&run, text.replace("W не наше", "E чужое")).unwrap();
    assert_eq!(c.scope(None).await, Err(HookError::Failed("чужое".into())));
    drop(c);
    x.fin().await;
}

// Мутация: первая строка берётся и из негодного вывода → красный.
#[tokio::test]
async fn scope_drops_an_unfit_version() {
    let hook = r#"cat "$AWGM_MODULE_DIR/out""#;
    let x = mx_scope(hook).await;
    let c = x.m.claim("aa").await.unwrap();
    for (out, want, warned) in [("", None, false), ("1.0", Some("1.0"), false), ("1.0\n2.0\n", None, true), ("версия\n", None, true), ("\n", None, true)] {
        std::fs::write(x.d.join("aa/out"), out).unwrap();
        crate::log::take_lines();
        assert_eq!(c.scope(None).await, Ok(want.map(str::to_owned)), "{out:?}");
        assert_eq!(crate::log::take_lines().iter().any(|l| l.contains("не версия файлов")), warned, "{out:?}");
    }
    drop(c);
    x.fin().await;
}

// Мутация: повреждённый отвечает `Ok`, как на хук удаления → красный.
#[tokio::test]
async fn scope_of_a_broken_module_is_refused() {
    let x = mx(|d| {
        let mut m = module(d, "aa", "exit 0");
        m.bare = true;
        vec![m]
    })
    .await;
    let c = x.m.claim("aa").await.unwrap();
    assert!(matches!(c.scope(None).await, Err(HookError::Failed(why)) if why.contains("один манифест")));
    assert_eq!(c.hook(None).await, Ok(()));
    drop(c);
    x.fin().await;
}
