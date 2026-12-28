//! Файл отчёта (system B24–B26). Секретов в нём нет по построению: ключей и паролей в собираемых видах нет;
//! остальное чувствительное заменяют псевдонимы.

use std::collections::BTreeMap;

use axum::body::Bytes;
use serde_json::{Value, json};

use super::Client;
use super::alias::Aliases;
use crate::http::{self, App, save_body, system_body};
use crate::journal::{Entry, Level};
use crate::sys::clock::unix_now;
use crate::sys::exec::{Cmd, IP};

/// Форма отчёта: растёт, когда меняется смысл или место уже имеющегося поля.
const FORMAT: u32 = 1;
/// Записей каждого источника журнала сверх отказов и предупреждений.
const JOURNAL_TAIL: usize = 300;
/// Строк вывода одной команды: списки адресов дают тысячи маршрутов.
const LINES_MAX: usize = 500;

pub(super) async fn collect(a: &App, checks: Value, client: Client) -> Bytes {
    let views = a.tunnels.list().await;
    let publications = a.publications.overview().await;

    let mut aliases = Aliases::default();
    for v in &views {
        if let Some((host, _)) = v.tunnel.peer().endpoint.rsplit_once(':') {
            aliases.server(host);
        }
        if let Some(e) = v.observed.endpoint {
            aliases.server(&e.ip().to_string());
        }
    }
    if let Some(d) = &publications.keendns {
        aliases.host(&d.name);
    }

    let mut stats = a.stats.view();
    if let Some(s) = stats.as_object_mut() {
        // Кольцо для графика «Обзора»: последнего замера достаточно.
        s.remove("history");
    }
    let modules = a.modules.list().into_iter();
    let modules: Vec<Value> = modules
        .map(|m| json!({ "name": m.name, "version": m.version, "state": m.state, "reason": m.reason, "stderr": m.stderr_tail }))
        .collect();
    let mut out = json!({
        "format": FORMAT,
        "at": unix_now(),
        "system": system_body(a).await,
        "stats": stats,
        "routerSave": save_body(&a.saver.status().borrow()),
        "wan": a.tunnels.wan_list().await,
        "network": {
            "addresses": ip(a, &["addr", "show"]).await,
            "routes": ip(a, &["route", "show"]).await,
            "routes6": ip(a, &["-6", "route", "show"]).await,
            "rules": ip(a, &["rule", "show"]).await,
        },
        "modules": modules,
        "tunnels": views.iter().map(http::out).collect::<Vec<_>>(),
        "checks": checks,
        "checkLog": a.tunnels.check_log(None, 0).0,
        "journal": tail(a.journal.read().1),
    });
    aliases.apply(&mut out);
    // После: версия Chrome (`148.0.0.0`) неотличима от адреса, а настоящих адресов здесь нет.
    out["client"] = json!(client);
    out.to_string().into()
}

/// Вывод `ip` по строкам либо причина, почему его нет.
async fn ip(a: &App, args: &[&str]) -> Value {
    let cmd = Cmd { program: IP, args: args.iter().map(|s| (*s).to_owned()).collect(), stdin: None };
    match a.tunnels.world().run.run(&cmd).await {
        Ok(o) => {
            let mut lines: Vec<String> = o.stdout.lines().take(LINES_MAX).map(str::to_owned).collect();
            let more = o.stdout.lines().count() - lines.len();
            if more > 0 {
                lines.push(format!("… ещё строк: {more}"));
            }
            json!(lines)
        }
        Err(e) => json!({ "error": e.to_string() }),
    }
}

/// Все отказы и предупреждения и последние записи каждого источника; новые сверху, как пришли.
fn tail(entries: Vec<Entry>) -> Vec<Entry> {
    let mut seen = BTreeMap::<String, usize>::new();
    let keep = |e: &Entry| {
        let n = seen.entry(e.source.clone()).or_default();
        *n += 1;
        *n <= JOURNAL_TAIL || e.level != Level::Info
    };
    let mut entries = entries;
    entries.retain(keep);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутации: старое предупреждение отброшено вместе с обычными записями; предел общий на все источники.
    #[test]
    fn journal_keeps_every_warning() {
        let entry = |id: usize, source: &str, level| Entry {
            id: id as u64,
            rev: 0,
            at: 0,
            last_at: 0,
            count: 1,
            level,
            source: source.into(),
            area: "",
            text: String::new(),
        };
        let mut all: Vec<Entry> = (0..=JOURNAL_TAIL).map(|n| entry(n, "core", Level::Info)).collect();
        all.extend([entry(1000, "core", Level::Warn), entry(1001, "firc", Level::Info)]);
        let ids: Vec<u64> = tail(all).iter().map(|e| e.id).collect();
        assert_eq!((ids.len(), &ids[JOURNAL_TAIL - 1..]), (JOURNAL_TAIL + 2, &[JOURNAL_TAIL as u64 - 1, 1000, 1001][..]));
    }
}
