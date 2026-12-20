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

/// Снимает токены с описанием `desc`, кроме `keep`.
async fn revoke_ours(ndmc: &dyn Ndmc, desc: &str, keep: Option<&str>) {
    let out = match ndmc.run("show authentication token").await {
        Ok(out) => out,
        Err(e) => {
            crate::log::warn(format_args!("rci: список токенов: {e}"));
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
            crate::log::warn(format_args!("rci: снятие токена {id}: {e}"));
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
pub(in crate::ndms) mod tests {
    use super::*;
    use crate::ndms::transport::tests::{read_req, resp};
    use crate::ndms::transport::{Rci, RciConfig, spawn};
    use serde_json::json;
    use std::collections::VecDeque;
    use std::net::SocketAddr;
    use std::os::unix::process::ExitStatusExt;
    use std::path::Path;
    use std::sync::Mutex;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    // Выводы ndmc сняты со стенда 5.02.A.11.0-1 (25.09.2026), включая ^[[K
    // (internal/ndms/transport/token_test.go). Описание `awg-manager` заменено на наше,
    // запись id 5 с `awg-manager` — токен Go-демона 2.x, который трогать нельзя.
    const STAND_GENERATE: &str = "\x1b[K\n
               id: 3
            value:
                   1dz8KNQ3YSk74t3W2NtZfmWidUurH8i7XPyXIEOHsHRWmAIdoUWhmSdM

Core::Security::Authenticator: Added a token for user \"admin\".
\x1b[K";

    const STAND_SHOW: &str = "\x1b[K\n
            token:
                   id: 2
          fingerprint: 27...1f
      truncated-value: kka...3uC
              service: Core::Security::Authenticator
                local: yes
                 user: admin
            user-data: awgm-core
              expires: never
          last-access: 19

            token:
                   id: 3
          fingerprint: 47...06
      truncated-value: 1dz...SdM
              service: Core::Security::Authenticator
                local: yes
                 user: admin
            user-data: xkeen
              expires: never
          last-access: never

            token:
                   id: 4
          fingerprint: 6a...c4
      truncated-value: rRA...xeA
              service: Core::Security::Authenticator
                local: yes
                 user: admin
            user-data: awgm-core
              expires: never
          last-access: never

            token:
                   id: 5
          fingerprint: 9c...e1
      truncated-value: Zq1...k0P
              service: Core::Security::Authenticator
                local: yes
                 user: admin
            user-data: awg-manager
              expires: never
          last-access: 7
\x1b[K";

    const TOK_A: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const TOK_B: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    const GENERATE: &str = "authentication token generate awgm-core";
    const FW_502: Option<Firmware> = Some(Firmware { major: 5, minor: 2 });

    /// Роутер с токенами из STAND_SHOW: generate отдаёт следующий результат из `issues`
    /// (значение — под id 4, `None` — сбой ndmc). Все команды записываются.
    #[derive(Default)]
    struct FakeNdmc {
        cmds: Mutex<Vec<String>>,
        issues: Mutex<VecDeque<Option<String>>>,
        /// Вывод `show authentication token`; `None` — STAND_SHOW.
        show: Option<String>,
    }

    impl FakeNdmc {
        fn new(issues: &[Option<&str>]) -> Arc<Self> {
            let issues = issues.iter().map(|g| g.map(|v| format!("id: 4\nvalue: \n   {v}\n"))).collect();
            Arc::new(Self { issues: Mutex::new(issues), ..Default::default() })
        }
        fn raw(out: &str) -> Arc<Self> {
            Arc::new(Self { issues: Mutex::new([Some(out.to_owned())].into()), ..Default::default() })
        }
        fn cmds(&self) -> Vec<String> {
            self.cmds.lock().unwrap().clone()
        }
        fn generated(&self) -> usize {
            self.cmds().iter().filter(|c| *c == GENERATE).count()
        }
    }

    impl Ndmc for FakeNdmc {
        fn run<'a>(&'a self, cmd: &'a str) -> Pin<Box<dyn Future<Output = Result<String, NdmcError>> + Send + 'a>> {
            self.cmds.lock().unwrap().push(cmd.to_owned());
            let r = if cmd == "show authentication token" {
                Ok(self.show.clone().unwrap_or_else(|| STAND_SHOW.to_owned()))
            } else if cmd.starts_with("authentication token generate ") {
                let next = self.issues.lock().unwrap().pop_front().expect("unexpected generate");
                next.ok_or(NdmcError::Timeout { cmd: cmd.to_owned() })
            } else {
                Ok(String::new())
            };
            Box::pin(async move { r })
        }
    }

    type Heads = Arc<Mutex<Vec<String>>>;

    /// Роутер :79 — ответ `reply(голова)`; головы (в нижнем регистре) копятся по порядку.
    async fn router(reply: impl Fn(&str) -> String + Send + Sync + 'static) -> (SocketAddr, Heads) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let heads: Heads = Arc::default();
        let (h, reply) = (heads.clone(), Arc::new(reply));
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let (h, reply) = (h.clone(), reply.clone());
                tokio::spawn(async move {
                    while let Some((head, _)) = read_req(&mut s).await {
                        h.lock().unwrap().push(head.clone());
                        s.write_all(reply(&head).as_bytes()).await.unwrap();
                    }
                });
            }
        });
        (addr, heads)
    }

    fn ok(_: &str) -> String {
        resp("200 OK", "", "{}")
    }

    /// Значение заголовка токена в голове запроса (голова в нижнем регистре).
    fn token_of(head: &str) -> Option<String> {
        head.lines().find_map(|l| l.strip_prefix("x-ndma-tkn:")).map(|v| v.trim().to_owned())
    }

    fn tokens(heads: &Heads) -> Vec<Option<String>> {
        heads.lock().unwrap().iter().map(|h| token_of(h)).collect()
    }

    fn lower(t: &str) -> Option<String> {
        Some(t.to_lowercase())
    }

    fn rci(addr: SocketAddr, ndmc: Option<Arc<FakeNdmc>>, firmware: Option<Firmware>) -> Rci {
        let ndmc = ndmc.map(|n| n as Arc<dyn Ndmc>);
        spawn(RciConfig { addr, ndmc, firmware, ..RciConfig::router() })
    }

    #[tokio::test]
    async fn rci_b3_no_probe_below_502() {
        let (addr, heads) = router(ok).await;
        let ndmc = FakeNdmc::new(&[Some(TOK_A)]);
        let rci = rci(addr, Some(ndmc.clone()), Some(Firmware { major: 5, minor: 1 }));
        for _ in 0..3 {
            rci.get("show/version/").await.unwrap();
        }
        assert_eq!(ndmc.cmds(), Vec::<String>::new());
        assert_eq!(tokens(&heads), vec![None, None, None]);
    }

    #[tokio::test]
    async fn rci_b3_no_probe_when_version_unknown() {
        let (addr, heads) = router(ok).await;
        let ndmc = FakeNdmc::new(&[Some(TOK_A)]);
        let rci = rci(addr, Some(ndmc.clone()), None);
        rci.get("show/version/").await.unwrap();
        rci.post(&json!({})).await.unwrap();
        assert_eq!(ndmc.cmds(), Vec::<String>::new());
        assert_eq!(tokens(&heads), vec![None, None]);
    }

    #[tokio::test]
    async fn rci_b3_no_ndmc_means_no_token() {
        let (addr, heads) = router(ok).await;
        let rci = rci(addr, None, FW_502);
        rci.get("show/version/").await.unwrap();
        assert_eq!(tokens(&heads), vec![None]);
    }

    #[tokio::test]
    async fn rci_b3_token_issued_before_first_request_and_sent() {
        let (addr, heads) = router(ok).await;
        let ndmc = FakeNdmc::new(&[Some(TOK_A)]);
        let rci = rci(addr, Some(ndmc.clone()), FW_502);
        rci.get("show/version/").await.unwrap();
        rci.post(&json!({})).await.unwrap();
        assert_eq!(ndmc.cmds()[0], GENERATE);
        assert_eq!(ndmc.generated(), 1);
        assert_eq!(tokens(&heads), vec![lower(TOK_A), lower(TOK_A)]);
        // Имя заголовка — как у прошивки (HTTP-имена регистронезависимы, hyper шлёт строчными).
        assert!(heads.lock().unwrap()[0].contains(&format!("\r\n{}: ", TOKEN_HEADER.to_lowercase())));
    }

    #[test]
    fn rci_b3_parse_generated_token_with_continuation() {
        let tok = "1dz8KNQ3YSk74t3W2NtZfmWidUurH8i7XPyXIEOHsHRWmAIdoUWhmSdM";
        assert_eq!(parse_generated(STAND_GENERATE), Some((Some("3"), tok.to_owned())), "стенд");
        let wrapped = "value: \n   1dz8KNQ3YSk74t3W2NtZfmWidUurH8i7\n   XPyXIEOHsHRWmAIdoUWhmSdM\n\nCore::X: y\n";
        assert_eq!(parse_generated(wrapped), Some((None, tok.to_owned())), "перенос по ширине");
        let next_key = "value: \n   1dz8KNQ3YSk74t3W2NtZfmWidUurH8i7\n   XPyXIEOHsHRWmAIdoUWhmSdM\nid: 7\n";
        assert_eq!(parse_generated(next_key), Some((None, tok.to_owned())), "до следующего ключа");
        assert_eq!(ids_by_description(STAND_SHOW, TOKEN_DESCRIPTION), vec!["2", "4"]);
        assert_eq!(ids_by_description(STAND_SHOW, "awg-manager"), vec!["5"]);
        assert_eq!(ids_by_description("\x1b[K\x1b[K", TOKEN_DESCRIPTION), Vec::<&str>::new());
    }

    #[test]
    fn rci_b3_token_block_without_id_not_revoked() {
        // id чужого блока не переходит к нашему блоку без `id:` — иначе сняли бы чужой токен.
        let out = "\x1b[K
            token:
                   id: 3
            user-data: xkeen

            token:
          fingerprint: 6a...c4
            user-data: awgm-core
\x1b[K";
        assert_eq!(ids_by_description(out, TOKEN_DESCRIPTION), Vec::<&str>::new());
    }

    #[test]
    fn rci_b3_reject_short_or_nonalnum_token() {
        assert_eq!(parse_generated("id: 3\n"), None, "нет value");
        assert_eq!(parse_generated("value: \n   abc def!ghi-jkl-mno-pqr-stu-vwx-yz0123456789\n"), None, "мусор");
        assert_eq!(parse_generated("value: \n   abc\n"), None, "короткий");
        let n31 = format!("value: \n   {}\n", &TOK_A[..31]);
        assert_eq!(parse_generated(&n31), None, "31 символ");
        let n32 = format!("value: \n   {}\n", &TOK_A[..32]);
        assert_eq!(parse_generated(&n32), Some((None, TOK_A[..32].to_owned())), "32 символа");
    }

    #[tokio::test]
    async fn rci_b3_old_tokens_revoked_after_success_only() {
        let (addr, heads) = router(ok).await;
        let ndmc = FakeNdmc::new(&[None]);
        rci(addr, Some(ndmc.clone()), FW_502).get("show/version/").await.unwrap();
        assert_eq!(ndmc.cmds(), vec![GENERATE]);
        assert_eq!(tokens(&heads), vec![None]);
    }

    #[tokio::test]
    async fn rci_b3_only_own_description_revoked() {
        let (addr, _) = router(ok).await;
        let ndmc = FakeNdmc::new(&[Some(TOK_A)]);
        rci(addr, Some(ndmc.clone()), FW_502).get("show/version/").await.unwrap();
        assert_eq!(ndmc.cmds(), vec![GENERATE, "show authentication token", "authentication token delete 2"]);
    }

    /// CLI `--token` рядом с работающим `serve`: у CLI своё описание, и его выпуск снимает
    /// только свои прежние токены — токен демона (`awgm-core`) не трогается никогда.
    // Мутация: описание не параметр (константа `awgm-core`) → красный.
    #[tokio::test]
    async fn rci_b3_cli_description_never_revokes_core_token() {
        let (addr, heads) = router(ok).await;
        let show = format!("{STAND_SHOW}\n token:\n id: 6\n user-data: awgm-core-cli\n\n token:\n id: 7\n user-data: awgm-core-cli\n");
        let ndmc = Arc::new(FakeNdmc {
            issues: Mutex::new([Some(format!("id: 7\nvalue: \n   {TOK_A}\n"))].into()),
            show: Some(show),
            ..Default::default()
        });
        let c = RciConfig { addr, ndmc: Some(ndmc.clone()), firmware: FW_502, token_description: "awgm-core-cli", ..RciConfig::router() };
        spawn(c).get("show/version/").await.unwrap();
        assert_eq!(
            ndmc.cmds(),
            vec!["authentication token generate awgm-core-cli", "show authentication token", "authentication token delete 6"]
        );
        assert_eq!(tokens(&heads), vec![lower(TOK_A)]);
    }

    /// id выпущенного не нашёлся среди наших (`04` против `4`): снимать нельзя ничего —
    /// иначе снялся бы и только что выпущенный, и следующий запрос получил бы 403 0x2312.
    // Мутация: без проверки `keep` в списке → delete 2 и 4, красный.
    #[tokio::test]
    async fn rci_b3_fresh_id_absent_from_list_revokes_nothing() {
        let (addr, heads) = router(ok).await;
        let ndmc = FakeNdmc::raw(&format!("id: 04\nvalue: \n   {TOK_A}\n"));
        crate::log::take_lines();
        rci(addr, Some(ndmc.clone()), FW_502).get("show/version/").await.unwrap();
        assert_eq!(ndmc.cmds(), vec![GENERATE, "show authentication token"]);
        assert_eq!(tokens(&heads), vec![lower(TOK_A)]);
        let w: Vec<_> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ") && l.contains("04")).collect();
        assert_eq!(w.len(), 1, "{w:?}");
    }

    // id идёт в команду ndmc: не цифры — id нет (снимать нечем), как в ids_by_description.
    #[test]
    fn rci_b3_generated_id_digits_only() {
        let out = |id: &str| format!("id: {id}\nvalue: \n   {TOK_A}\n");
        assert_eq!(parse_generated(&out("3; reboot")), Some((None, TOK_A.to_owned())));
        assert_eq!(parse_generated(&out("x1")), Some((None, TOK_A.to_owned())));
        assert_eq!(parse_generated(&out("12")), Some((Some("12"), TOK_A.to_owned())));
    }

    #[tokio::test]
    async fn rci_b3_unparsed_token_is_revoked() {
        let (addr, heads) = router(ok).await;
        let ndmc = FakeNdmc::raw("id: 9\nvalue: \n   short\n");
        rci(addr, Some(ndmc.clone()), FW_502).get("show/version/").await.unwrap();
        assert_eq!(
            ndmc.cmds(),
            vec![GENERATE, "show authentication token", "authentication token delete 2", "authentication token delete 4"]
        );
        assert_eq!(tokens(&heads), vec![None]);
    }

    /// Роутер принимает только токен `valid` (пусто — только запрос без токена),
    /// иначе — `status` с `X-Detail: detail`.
    async fn token_router(
        valid: &str,
        status: &'static str,
        detail: &'static str,
    ) -> (SocketAddr, Heads, Arc<Mutex<Option<String>>>) {
        let valid = Arc::new(Mutex::new(lower(valid).filter(|v| !v.is_empty())));
        let v = valid.clone();
        let (addr, heads) = router(move |head| {
            if token_of(head) == *v.lock().unwrap() {
                resp("200 OK", "", "{}")
            } else {
                resp(status, &format!("x-detail: {detail}\r\n"), "")
            }
        })
        .await;
        (addr, heads, valid)
    }

    async fn reissue_and_retry_once(status: &'static str, detail: &'static str) {
        let (addr, heads, valid) = token_router(TOK_A, status, detail).await;
        let ndmc = FakeNdmc::new(&[Some(TOK_A), Some(TOK_B)]);
        let rci = rci(addr, Some(ndmc.clone()), FW_502);
        let t0 = tokio::time::Instant::now();
        rci.get("show/version/").await.unwrap();
        // Токен отозван на роутере; пауза прошивки прошла.
        *valid.lock().unwrap() = lower(TOK_B);
        tokio::time::sleep_until(t0 + TOKEN_ISSUE_PAUSE + Duration::from_secs(1)).await;
        // POST тоже: отказ по токену отбит до исполнения команды.
        assert_eq!(rci.post(&json!({"system": {}})).await.unwrap(), json!({}));
        assert_eq!(tokens(&heads), vec![lower(TOK_A), lower(TOK_A), lower(TOK_B)]);
        assert_eq!(ndmc.generated(), 2);
        assert!(heads.lock().unwrap()[2].starts_with("post /rci/ "), "{:?}", heads.lock().unwrap()[2]);
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b3_403_reissue_and_retry_once() {
        reissue_and_retry_once("403 Forbidden", "0x2312, not identified").await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b3_401_token_detail_also_reissues() {
        reissue_and_retry_once("401 Unauthorized", "0x1218, token required").await;
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b3_within_pause_drops_token_and_goes_bare() {
        let (addr, heads, valid) = token_router(TOK_A, "403 Forbidden", "0x2312, not identified").await;
        let ndmc = FakeNdmc::new(&[Some(TOK_A), Some(TOK_B)]);
        let rci = rci(addr, Some(ndmc.clone()), FW_502);
        let t0 = tokio::time::Instant::now();
        rci.get("show/version/").await.unwrap();
        *valid.lock().unwrap() = None;
        tokio::time::sleep_until(t0 + Duration::from_secs(10)).await;
        rci.get("show/version/").await.unwrap();
        rci.get("show/version/").await.unwrap();
        assert_eq!(ndmc.generated(), 1);
        assert_eq!(tokens(&heads), vec![lower(TOK_A), lower(TOK_A), None, None]);
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b3_failed_issue_retried_once_after_5min() {
        let (addr, heads) = router(ok).await;
        let ndmc = FakeNdmc::new(&[None, Some(TOK_A)]);
        let rci = rci(addr, Some(ndmc.clone()), FW_502);
        let t0 = tokio::time::Instant::now();
        rci.get("show/version/").await.unwrap();
        for at in [Duration::from_secs(61), Duration::from_secs(4 * 60 + 59)] {
            tokio::time::sleep_until(t0 + at).await;
            rci.get("show/version/").await.unwrap();
            assert_eq!(ndmc.generated(), 1, "{at:?}");
        }
        tokio::time::sleep_until(t0 + TOKEN_RETRY_AFTER).await;
        rci.get("show/version/").await.unwrap();
        assert_eq!(ndmc.generated(), 2);
        assert_eq!(tokens(&heads), vec![None, None, None, lower(TOK_A)]);
    }

    /// Сбои считаются подряд: удачный выпуск между ними сбрасывает счёт, и сбой
    /// перевыпуска после 403 снова даёт один повтор через 5 мин, а не отключение.
    #[tokio::test(start_paused = true)]
    async fn rci_b3_success_resets_failure_count() {
        let accept_a = Arc::new(Mutex::new(true));
        let a = accept_a.clone();
        let (addr, heads) = router(move |head| match token_of(head) {
            None => resp("200 OK", "", "{}"),
            Some(t) if t == TOK_A.to_lowercase() && *a.lock().unwrap() => resp("200 OK", "", "{}"),
            Some(_) => resp("403 Forbidden", "x-detail: 0x2312, not identified\r\n", ""),
        })
        .await;
        let ndmc = FakeNdmc::new(&[None, Some(TOK_A), None, Some(TOK_B)]);
        let rci = rci(addr, Some(ndmc.clone()), FW_502);
        let t0 = tokio::time::Instant::now();
        rci.get("show/version/").await.unwrap();
        tokio::time::sleep_until(t0 + TOKEN_RETRY_AFTER).await;
        rci.get("show/version/").await.unwrap();
        assert_eq!(ndmc.generated(), 2);
        // Токен отозван на роутере; через 61 с — 403, перевыпуск падает, повтор без заголовка.
        *accept_a.lock().unwrap() = false;
        let t1 = t0 + TOKEN_RETRY_AFTER + TOKEN_ISSUE_PAUSE + Duration::from_secs(1);
        tokio::time::sleep_until(t1).await;
        rci.get("show/version/").await.unwrap();
        assert_eq!(ndmc.generated(), 3);
        tokio::time::sleep_until(t1 + TOKEN_RETRY_AFTER - Duration::from_secs(1)).await;
        rci.get("show/version/").await.unwrap();
        assert_eq!(ndmc.generated(), 3, "повтор не раньше 5 мин");
        tokio::time::sleep_until(t1 + TOKEN_RETRY_AFTER).await;
        rci.get("show/version/").await.unwrap();
        assert_eq!(ndmc.generated(), 4, "после удачного выпуска сбой не отключает токен");
        assert!(tokens(&heads).contains(&lower(TOK_B)), "{:?}", tokens(&heads));
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b3_second_failure_disables_token_until_restart() {
        let (addr, heads) = router(ok).await;
        let ndmc = FakeNdmc::new(&[None, None, Some(TOK_A)]);
        let rci = rci(addr, Some(ndmc.clone()), FW_502);
        let t0 = tokio::time::Instant::now();
        for at in [Duration::ZERO, TOKEN_RETRY_AFTER, Duration::from_secs(10 * 60), Duration::from_secs(3600)] {
            tokio::time::sleep_until(t0 + at).await;
            rci.get("show/version/").await.unwrap();
        }
        assert_eq!(ndmc.generated(), 2);
        assert_eq!(tokens(&heads), vec![None; 4]);
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b3_other_403_is_not_token_rejection() {
        let (addr, heads, valid) = token_router(TOK_A, "403 Forbidden", "0x9999").await;
        let ndmc = FakeNdmc::new(&[Some(TOK_A), Some(TOK_B)]);
        let rci = rci(addr, Some(ndmc.clone()), FW_502);
        rci.get("show/version/").await.unwrap();
        // Пауза прошивки прошла: перевыпуск был бы возможен, будь это отказ по токену.
        *valid.lock().unwrap() = None;
        tokio::time::sleep(TOKEN_ISSUE_PAUSE + Duration::from_secs(1)).await;
        let e = rci.get("show/version/").await.unwrap_err();
        assert!(matches!(&e, RciError::Http { status: 403, detail: Some(d), .. } if d == "0x9999"), "{e:?}");
        assert_eq!(tokens(&heads), vec![lower(TOK_A), lower(TOK_A)]);
        assert_eq!(ndmc.generated(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b3_bare_rejected_returned_as_is() {
        let (addr, heads, _) = token_router(TOK_B, "403 Forbidden", "0x1218, token required").await;
        // Выпущен, но не разобран: токена нет, пауза прошивки идёт.
        let ndmc = FakeNdmc::raw("value: garbage\n");
        let rci = rci(addr, Some(ndmc.clone()), FW_502);
        let e = rci.get("show/version/").await.unwrap_err();
        assert!(matches!(&e, RciError::Http { status: 403, .. }), "{e:?}");
        assert_eq!(tokens(&heads), vec![None]);
        assert_eq!(ndmc.generated(), 1);
    }

    #[test]
    fn rci_b5_ndmc_output_strips_escape_and_no_such_command() {
        let out = |code: i32, stdout: &str| Output {
            status: std::process::ExitStatus::from_raw(code << 8),
            stdout: stdout.as_bytes().to_vec(),
            stderr: b"boom\n".to_vec(),
        };
        assert_eq!(output("c", &out(0, "\x1b[K\nid: 3\n\x1b[K")).unwrap(), "\nid: 3\n");
        let e = output("c", &out(127, "\x1b[K\nCommand::Base error[7405600]: no such command: x.\n"));
        assert!(matches!(e, Err(NdmcError::NoSuchCommand)), "{e:?}");
        let e = output("c", &out(1, "")).unwrap_err();
        assert!(matches!(&e, NdmcError::Failed { detail, .. } if detail.ends_with(": boom")), "{e:?}");
    }

    /// Прод-часть файла без комментариев: до тестового модуля (`#[cfg(test)]`, за которым
    /// строка `… mod tests {`), а не до первого `#[cfg(test)]` — в main.rs он стоит у
    /// `mod testutil;` в начале файла. `//` вне строкового литерала — до конца строки.
    /// `'"'` — символ, а не начало строки.
    pub(in crate::ndms) fn prod_code(src: &str) -> String {
        let lines: Vec<&str> = src.lines().collect();
        let end = lines
            .windows(2)
            .position(|w| w[0].trim() == "#[cfg(test)]" && w[1].trim_end().ends_with("mod tests {"))
            .unwrap_or(lines.len());
        let mut code = String::new();
        for line in &lines[..end] {
            let b = line.as_bytes();
            let (mut i, mut in_str, mut end) = (0, false, b.len());
            while i < b.len() {
                match b[i] {
                    b'\\' if in_str => i += 1,
                    b'"' => in_str = !in_str,
                    b'\'' if !in_str && b[i..].starts_with(b"'\"'") => i += 2,
                    b'/' if !in_str && b[i..].starts_with(b"//") => {
                        end = i;
                        break;
                    }
                    _ => {}
                }
                i += 1;
            }
            code.push_str(&line[..end]);
            code.push('\n');
        }
        code
    }

    /// Прод-код всех файлов крейта: (путь от `src/`, код). Проверка `main.rs` — гард видит
    /// прод-код и за ранним `#[cfg(test)] mod testutil;` (раньше файл резался на нём).
    pub(in crate::ndms) fn prod_sources() -> Vec<(String, String)> {
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        rust_files(&src, &mut files);
        let out: Vec<(String, String)> = files
            .iter()
            .map(|f| (f.strip_prefix(&src).unwrap().to_string_lossy().into_owned(), prod_code(&std::fs::read_to_string(f).unwrap())))
            .collect();
        assert!(out.len() > 3, "{files:?}");
        let main = out.iter().find(|(rel, _)| rel == "main.rs").expect("main.rs не найден");
        assert!(main.1.contains("async fn serve("), "сканер не видит прод-код main.rs");
        out
    }

    pub(in crate::ndms) fn rust_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                rust_files(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }

    #[test]
    fn rci_b5_ndmc_only_from_token() {
        let mut found = Vec::new();
        for (rel, code) in prod_sources() {
            for needle in ["/bin/ndmc", "tokio::process", "process::Command", "\"ndmc\""] {
                if code.contains(needle) {
                    found.push((rel.clone(), needle));
                }
            }
        }
        let own = |n| ("ndms/token.rs".to_owned(), n);
        assert_eq!(found, vec![own("/bin/ndmc"), own("tokio::process"), own("process::Command")]);
        // Сам вырезатель: `//` внутри литерала — не комментарий.
        assert_eq!(prod_code("let u = \"http://x\"; // c\nlet q = '\"'; // d\n"), "let u = \"http://x\"; \nlet q = '\"'; \n");
        // Режется только тестовый модуль, а не первый `#[cfg(test)]` файла.
        let src = "#[cfg(test)]\nmod testutil;\nfn prod() {}\n#[cfg(test)]\npub(crate) mod tests {\nfn t() {}\n}\n";
        assert_eq!(prod_code(src), "#[cfg(test)]\nmod testutil;\nfn prod() {}\n");
    }
}
