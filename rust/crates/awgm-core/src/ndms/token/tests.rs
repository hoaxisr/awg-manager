use super::*;
use crate::testutil::{prod_code, prod_sources};
use crate::ndms::transport::tests::{read_req, resp};
use crate::ndms::transport::{Rci, RciConfig, spawn};
use serde_json::json;
use std::collections::VecDeque;
use std::net::SocketAddr;
use std::os::unix::process::ExitStatusExt;
use std::sync::Mutex;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

// Выводы ndmc сняты со стенда 5.02.A.11.0-1 (25.09.2026), включая ^[[K
// (internal/ndms/transport/token_test.go). Описание `awg-manager` заменено на наше,
// запись id 5 с `awg-manager` — чужой токен (панели 2.x), трогать его нельзя.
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

/// Места запуска процессов в прод-коде: (файл, игла), по порядку файлов.
fn exec_sites(sources: Vec<(String, String)>) -> Vec<(String, &'static str)> {
    let mut found = Vec::new();
    for (rel, code) in sources {
        for needle in ["/bin/ndmc", "tokio::process", "process::Command", "\"ndmc\""] {
            if code.contains(needle) {
                found.push((rel.clone(), needle));
            }
        }
    }
    // Порядок файлов у read_dir не задан.
    found.sort();
    found
}

#[test]
fn rci_b5_ndmc_only_from_token() {
    // Самотест сканера: подложенное нарушение вне token.rs находится.
    let planted = vec![(
        "tunnel/x.rs".to_owned(),
        prod_code("use tokio::process::Command;\nfn f() { Command::new(\"ndmc\"); }\n"),
    )];
    assert_eq!(
        exec_sites(planted),
        vec![("tunnel/x.rs".to_owned(), "\"ndmc\""), ("tunnel/x.rs".to_owned(), "process::Command"), ("tunnel/x.rs".to_owned(), "tokio::process")]
    );
    let found = exec_sites(prod_sources());
    let at = |f: &str, n| (f.to_owned(), n);
    assert_eq!(
        found,
        vec![
            at("module/install.rs", "process::Command"),
            at("module/install.rs", "tokio::process"),
            at("module/sup.rs", "process::Command"),
            at("ndms/token.rs", "/bin/ndmc"),
            at("ndms/token.rs", "process::Command"),
            at("ndms/token.rs", "tokio::process"),
            at("run/start.rs", "process::Command"),
            at("run/supervise.rs", "process::Command"),
            at("run/supervise.rs", "tokio::process"),
            at("sys/exec.rs", "process::Command"),
            at("sys/exec.rs", "tokio::process"),
            at("update/apply.rs", "process::Command"),
            at("update/apply.rs", "tokio::process"),
            at("update/install.rs", "tokio::process"),
        ]
    );
    // Сам вырезатель: `//` внутри литерала — не комментарий.
    assert_eq!(prod_code("let u = \"http://x\"; // c\nlet q = '\"'; // d\n"), "let u = \"http://x\"; \nlet q = '\"'; \n");
    // Режется только тестовый модуль, а не первый `#[cfg(test)]` файла.
    let src = "#[cfg(test)]\nmod testutil;\nfn prod() {}\n#[cfg(test)]\npub(crate) mod tests {\nfn t() {}\n}\n";
    assert_eq!(prod_code(src), "#[cfg(test)]\nmod testutil;\nfn prod() {}\n");
}
