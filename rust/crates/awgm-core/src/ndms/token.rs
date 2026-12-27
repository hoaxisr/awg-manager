//! Токен RCI `X-NDMA-TKN` (rci B3, Р1) и второй канал к NDMS — `ndmc` (B5).
//!
//! С 5.02 ndm на каждый запрос к :79 без токена пишет W «obsoleted unauthenticated
//! loopback RCI access will be removed soon». Токен выпускаем сами через ndmc
//! (unix-сокет, авторизации не требует): он на admin, бессрочный, переживает ребут,
//! но id после ребута перенумеровывается — свои токены находим по описанию
//! (`user-data`), а не по id. Токен живёт только в памяти (Р1).
//!
//! Неверный токен — 403 «0x2312, not identified» и попытка в lockout роутера;
//! «0x1218, token required» — строка из бинаря ndm на случай, когда доступ без
//! токена снимут. Выпуск не чаще раза в минуту — ограничение прошивки (стенд 5.02.A.11).

use super::transport::RciError;
use super::write::escape;
use super::{Firmware, Ndmc, NdmcError};
use std::future::Future;
use std::pin::Pin;
use std::process::{Output, Stdio};
use std::sync::Arc;
use std::time::Duration;
use tokio::process::Command;
use tokio::time::Instant;

pub const TOKEN_HEADER: &str = "X-NDMA-TKN";
/// Токены `serve`. Токены с другим описанием (`awg-manager` — Go-демона 2.x, `awgm-core-cli` —
/// CLI стенда) не трогаем никогда: выпуск снимает только токены своего описания.
pub const TOKEN_DESCRIPTION: &str = "awgm-core";
/// Ограничение прошивки: выпуск не чаще раза в минуту, включая первый.
pub const TOKEN_ISSUE_PAUSE: Duration = Duration::from_secs(60);
/// Решение владельца 20.12: упавший выпуск повторяется один раз, не раньше этого срока.
pub const TOKEN_RETRY_AFTER: Duration = Duration::from_secs(5 * 60);
pub const NDMC_TIMEOUT: Duration = Duration::from_secs(5);
/// `X-Detail` отказа именно по токену; прочие 401/403 не повод перевыпускать.
const TOKEN_REJECTED: [&str; 2] = ["0x2312", "0x1218"];

/// `/bin/ndmc -c <cmd>`. Единственное место кода, которое запускает ndmc (страж
/// `rci_b5_ndmc_only_from_token`): каждый вызов — две строки в журнале роутера.
pub struct SysNdmc;

impl Ndmc for SysNdmc {
    fn run<'a>(&'a self, cmd: &'a str) -> Pin<Box<dyn Future<Output = Result<String, NdmcError>> + Send + 'a>> {
        Box::pin(async move {
            let failed = |e: std::io::Error| NdmcError::Failed { cmd: cmd.to_owned(), detail: e.to_string() };
            let child = Command::new("/bin/ndmc")
                .args(["-c", cmd])
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                // Брошенный по сроку вызов не оставляет ndmc висеть.
                .kill_on_drop(true)
                .spawn()
                .map_err(failed)?;
            match tokio::time::timeout(NDMC_TIMEOUT, child.wait_with_output()).await {
                Ok(out) => output(cmd, &out.map_err(failed)?),
                Err(_) => Err(NdmcError::Timeout { cmd: cmd.to_owned() }),
            }
        })
    }
}

fn output(cmd: &str, out: &Output) -> Result<String, NdmcError> {
    // ndmc печатает `ESC[K` (стирание строки) вокруг вывода.
    let stdout = String::from_utf8_lossy(&out.stdout).replace("\x1b[K", "");
    // Неизвестная команда: код 127, текст ошибки в stdout (стенд 5.02.A.11).
    if stdout.contains("no such command") {
        return Err(NdmcError::NoSuchCommand);
    }
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(NdmcError::Failed { cmd: cmd.to_owned(), detail: format!("{}: {}", out.status, stderr.trim()) });
    }
    Ok(stdout)
}

/// Ответ — отказ по токену (повод перевыпустить и повторить запрос один раз).
pub(in crate::ndms) fn rejects_token(e: &RciError) -> bool {
    matches!(e, RciError::Http { status: 401 | 403, detail: Some(d), .. } if TOKEN_REJECTED.iter().any(|c| d.contains(c)))
}

/// Состояние токена в задаче-владельце транспорта (не разделяется: запросы идут по одному).
pub(in crate::ndms) struct Token {
    /// `None` — токен не используется: нет ndmc, прошивка до 5.02 или неизвестна,
    /// либо выпуск отключён после второго сбоя подряд.
    ndmc: Option<Arc<dyn Ndmc>>,
    value: Option<String>,
    /// Последняя попытка выпуска; ставится до вызова ndmc.
    tried_at: Option<Instant>,
    /// Последняя попытка выпуска упала; следующая — последняя.
    failed: bool,
    description: &'static str,
}

impl Token {
    /// Токен — только по версии из файла (Р1), без пробы командой: на прошивке без
    /// команды проба оставила бы E «no such command» в журнале роутера.
    pub(in crate::ndms) fn new(ndmc: Option<Arc<dyn Ndmc>>, firmware: Option<Firmware>, description: &'static str) -> Self {
        let ndmc = ndmc.filter(|_| firmware.is_some_and(|f| f.supports_token()));
        Self { ndmc, value: None, tried_at: None, failed: false, description }
    }

    /// Токен для очередного запроса; пока его нет — выпуск, если позволяют сроки.
    /// `None` — запрос идёт без заголовка.
    pub(in crate::ndms) async fn current(&mut self) -> Option<&str> {
        if self.value.is_none() {
            self.try_issue().await;
        }
        self.value.as_deref()
    }

    /// Запрос отбит по токену: токен забывается; вне паузы прошивки — перевыпуск.
    pub(in crate::ndms) async fn rejected(&mut self) -> Option<&str> {
        self.value = None;
        self.try_issue().await;
        self.value.as_deref()
    }

    async fn try_issue(&mut self) {
        let Some(ndmc) = self.ndmc.clone() else { return };
        let wait = if self.failed { TOKEN_RETRY_AFTER } else { TOKEN_ISSUE_PAUSE };
        if self.tried_at.is_some_and(|t| t.elapsed() < wait) {
            return;
        }
        self.tried_at = Some(Instant::now());
        self.value = issue(&*ndmc, self.description).await;
        if self.value.is_some() {
            self.failed = false;
        } else if self.failed {
            // Второй сбой подряд — до перезапуска процесса без токена (решение владельца 20.12):
            // 5.2 пока пускает без него, ценой W в журнале роутера.
            crate::log::error(format_args!("rci: второй сбой выпуска токена подряд — токен отключён до перезапуска"));
            self.ndmc = None;
        } else {
            self.failed = true;
        }
    }
}

/// Выпускает токен и только потом снимает прежние наши: упавший выпуск не оставляет
/// роутер без рабочего токена. Сбои снятия не мешают токену — хвосты снимет следующий выпуск.
async fn issue(ndmc: &dyn Ndmc, desc: &str) -> Option<String> {
    // В журнал — только ошибки ndmc и id, никогда значение токена.
    let out = match ndmc.run(&format!("authentication token generate {desc}")).await {
        Ok(out) => out,
        Err(e) => {
            crate::log::warn(format_args!("rci: выпуск токена: {e}"));
            return None;
        }
    };
    match parse_generated(&out) {
        Some((id, tok)) => {
            // Без id новый токен от старых не отличить — снимать нечем.
            if let Some(id) = id {
                revoke_ours(ndmc, desc, Some(id)).await;
            }
            Some(tok)
        }
        None => {
            // Выпущен, но не разобран: снять, иначе каждый заход оставлял бы бессрочный admin-токен.
            crate::log::warn(format_args!("rci: выпуск токена: вывод generate не разобран"));
            revoke_ours(ndmc, desc, None).await;
            None
        }
    }
}

/// Снимает токены с описанием `desc` (`cleanup`); отказ одного остальные не держит. Команда есть с
/// 5.02 (`Firmware::supports_token`). Возврат — отказы; значений токенов в них нет: у списка в отказ
/// идёт только stderr ndmc.
pub async fn revoke_all(ndmc: &dyn Ndmc, desc: &str) -> Vec<String> {
    let out = match ndmc.run("show authentication token").await {
        Ok(out) => out,
        Err(e) => return vec![format!("токены {desc}: {e}")],
    };
    let mut failed = Vec::new();
    for id in ids_by_description(&out, desc) {
        if let Err(e) = ndmc.run(&format!("authentication token delete {id}")).await {
            failed.push(format!("токен {desc} {id}: {e}"));
        }
    }
    failed
}

/// Снимает токены с описанием `desc`, кроме `keep`.
async fn revoke_ours(ndmc: &dyn Ndmc, desc: &str, keep: Option<&str>) {
    let out = match ndmc.run("show authentication token").await {
        Ok(out) => out,
        Err(e) => {
            crate::log::warn(format_args!("rci: список токенов: {}", escape(&e.to_string())));
            return;
        }
    };
    let ids = ids_by_description(&out, desc);
    // Выпущенного нет среди наших (иная форма id в выводах generate и show): «снять всех,
    // кроме него» сняло бы и его — следующий запрос получил бы 403 0x2312. Хвосты снимет
    // следующий выпуск.
    if let Some(k) = keep
        && !ids.contains(&k)
    {
        crate::log::warn(format_args!("rci: выпущенный токен {k} не найден в списке — прежние не снимаются"));
        return;
    }
    for id in ids {
        if Some(id) == keep {
            continue;
        }
        if let Err(e) = ndmc.run(&format!("authentication token delete {id}")).await {
            crate::log::warn(format_args!("rci: снятие токена {id}: {}", escape(&e.to_string())));
            return;
        }
    }
}

/// Разбор `show authentication token`: блоки «id: N … user-data: X», описание после id.
/// id — только цифры: значение идёт в команду ndmc.
fn ids_by_description<'a>(out: &'a str, desc: &str) -> Vec<&'a str> {
    let mut ids = Vec::new();
    let mut id = None;
    for line in out.lines() {
        let Some((k, v)) = line.trim().split_once(':') else { continue };
        match k {
            // Новый блок: id прежнего блока не наследуется блоком без `id:`.
            "token" => id = None,
            "id" => id = Some(v.trim()).filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())),
            "user-data" if v.trim() == desc => ids.extend(id.take()),
            _ => {}
        }
    }
    ids
}

/// id и значение из вывода generate: «value:» и сам токен строкой ниже; ndmc переносит
/// длинные значения по ширине — строки-продолжения (без «:») склеиваются до следующего
/// ключа. Значение — только `[A-Za-z0-9]` и не короче 32, иначе `None`.
fn parse_generated(out: &str) -> Option<(Option<&str>, String)> {
    let mut id = None;
    let mut tok = String::new();
    let mut in_value = false;
    for line in out.lines() {
        let s = line.trim();
        if let Some((k, v)) = s.split_once(':') {
            if in_value {
                break;
            }
            match k {
                // Только цифры, как в ids_by_description: id идёт в команду ndmc.
                "id" => id = Some(v.trim()).filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())),
                "value" => {
                    in_value = true;
                    tok.push_str(v.trim());
                }
                _ => {}
            }
            continue;
        }
        if in_value {
            if s.is_empty() {
                break;
            }
            tok.push_str(s);
        }
    }
    (tok.len() >= 32 && tok.bytes().all(|b| b.is_ascii_alphanumeric())).then_some((id, tok))
}

#[cfg(test)]
pub(in crate::ndms) mod tests;
