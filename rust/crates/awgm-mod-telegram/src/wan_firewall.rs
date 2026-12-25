//! Политика и жизненный цикл WAN-файрвола прямого MTProto, разбор правил `iptables`,
//! генерация и атомарная установка netfilter-хука с проверкой владения, а также
//! упорядоченные переходы прямого порта с откатом.
//!
//! Покрывает пункты `B5`–`B7`, `B9`, `B12`, `B13`, `B44`–`B52`, `B106`, `B107`, `B109`.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::config::TelegramConfig;
use crate::ports::{
    PortError, PortPolicy, opens_direct_wan_anew, validate_direct_port,
    validate_direct_port_transition, validate_ports_and_upstreams,
};

/// Точный комментарий правил `iptables` прямого порта MTProto (`B46`, `B48`).
pub const DIRECT_WAN_RULE_LABEL: &str = "AWGM_TG_MTPROTO_WAN";

/// Маркер принадлежности netfilter-хука модулю `telegram` (`B46`, `MODULES.md §8`).
pub const DIRECT_WAN_HOOK_MARKER: &str =
    "# Managed by awg-manager (Telegram MTProto direct ingress). Do not edit.";

/// Переменная окружения, отличающая синхронный запуск хука модулем от вызова `ndm` (`B47`).
pub const DIRECT_WAN_SYNC_ENV: &str = "AWGM_SYNC";

/// Стандартный каталог netfilter-хуков Keenetic/Entware (`B46`).
pub const DEFAULT_NETFILTER_DIR: &str = "/opt/etc/ndm/netfilter.d";

/// Штатное имя netfilter-хука по `MODULES.md §8` (`NN-awgm-telegram-*.sh`).
pub const DEFAULT_DIRECT_WAN_HOOK_NAME: &str = "68-awgm-telegram-mtproto-wan.sh";

/// Основной путь к `iptables` в Entware.
pub const DEFAULT_IPTABLES_BIN: &str = "/opt/sbin/iptables";

/// Запасное имя `iptables` в `PATH` на роутере (не применяется при явной изоляции).
const FALLBACK_IPTABLES_BIN: &str = "iptables";

/// Стандартный POSIX-интерпретатор для прямого запуска хука без `sh -c`.
const DEFAULT_SH_BIN: &str = "/bin/sh";

/// Предел чтения существующего файла хука при проверке владения (защита ОЗУ роутера).
const MAX_HOOK_READ_BYTES: u64 = 64 * 1024;

/// Сообщение-подсказка при отсутствии цепочки `_NDM_IP_PUBLIC` (`B49`).
pub const NO_CHAIN_ADVICE_MESSAGE: &str = "в файрволе роутера нет цепочки _NDM_IP_PUBLIC, порт MTProto на WAN открыть нельзя: снимите прямой адрес или выберите веб-мост";

/// Исключаемые префиксы туннельных интерфейсов при отборе WAN (`B45`).
const EXCLUDED_TUNNEL_PREFIXES: [&str; 9] = [
    "opkgtun", "t2s", "tun", "tap", "wg", "nwg", "awg", "sstp", "ovpn",
];

/// Последовательность для уникальных временных файлов при атомарной записи хука.
static HOOK_TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

/// Состояние правила WAN-файрвола для прямого порта MTProto (`B52`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectWanFirewallState {
    /// В `_NDM_IP_PUBLIC` есть TCP-правило `ACCEPT` на целевой порт для активного WAN-интерфейса.
    Open,
    /// Правило, цепочка или активный WAN-интерфейс отсутствуют.
    Closed,
    /// Каталог `/opt/etc/ndm/netfilter.d` отсутствует (не Keenetic).
    NotApplicable,
    /// Не удалось прочитать каталог или правила `iptables`.
    Unknown,
}

/// Итог синхронизации WAN-файрвола (`B44`, `B46`, `B48`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WanFirewallSyncOutcome {
    /// Каталог `netfilter.d` отсутствует — среда не Keenetic, изменений не было (`B46`).
    NotApplicable,
    /// Прямой TCP-порт открыт на активных WAN-интерфейсах в `_NDM_IP_PUBLIC`, хук установлен.
    Opened { port: u16 },
    /// Собственный хук и правила `AWGM_TG_MTPROTO_WAN` сняты.
    Closed,
}

/// Ошибка инспекции или синхронизации WAN-файрвола (`B45`–`B49`, `B52`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WanFirewallError {
    /// Некорректный порт (`0`) при зондировании.
    #[error("некорректный прямой порт MTProto: {port}")]
    InvalidPort { port: u16 },
    /// Недопустимый или зарезервированный прямой порт при попытке открыть WAN (`B5`, `B46`).
    #[error("недопустимый прямой порт MTProto: {cause}")]
    InvalidDirectPort {
        #[source]
        cause: Box<PortError>,
        /// Ошибка сопутствующей очистки устаревшего хука или правил (если возникла).
        cleanup_error: Option<String>,
    },
    /// Недопустимое или чужое имя netfilter-хука (нарушение границы владения `MODULES.md §8`).
    #[error("недопустимое имя netfilter-хука модуля telegram: '{name}'")]
    InvalidHookName { name: String },
    /// Недоступный, не-каталог или символически связанный каталог `netfilter.d`.
    #[error("каталог netfilter.d '{path}' непригоден: {reason}")]
    InvalidNetfilterDir { path: String, reason: String },
    /// Путь хука занят символической ссылкой, каталогом или не-обычным файлом (никогда не перезаписывается).
    #[error("путь хука '{path}' занят объектом типа {kind} и не принадлежит модулю")]
    ForeignHookPath { path: String, kind: &'static str },
    /// Существующий обычный файл по пути хука не содержит маркеров владения модуля `telegram`.
    #[error("файл '{path}' не принадлежит модулю telegram: отсутствуют маркеры владения")]
    ForeignHookFile { path: String },
    /// Владение каталогом или файлом хука утрачено между проверкой и изменением/откатом.
    #[error("утрачено владение хуком '{path}': {reason}")]
    OwnershipLost { path: String, reason: String },
    /// Ошибка файловой операции с хуком.
    #[error("ошибка операции '{op}' над хуком '{path}': {reason}")]
    HookIo {
        op: &'static str,
        path: String,
        reason: String,
    },
    /// Нет цепочки `_NDM_IP_PUBLIC` (`B49`).
    #[error("{NO_CHAIN_ADVICE_MESSAGE}")]
    NoPublicChain,
    /// Нет цепочки `_NDM_IP_PUBLIC` и при откате неудавшейся установки хука возникла ошибка (`B49`).
    #[error("{NO_CHAIN_ADVICE_MESSAGE}; ошибка отката установки: {cleanup_error}")]
    NoPublicChainCleanupFailed { cleanup_error: String },
    /// Запуск netfilter-хука завершился ошибкой (после отката неудавшейся установки, `B47`).
    #[error("ошибка выполнения netfilter-хука: {reason}")]
    HookExecFailed {
        reason: String,
        /// Ошибка отката хука или частичных правил после сбоя установки (если возникла).
        rollback_error: Option<String>,
    },
    /// Ошибка чтения цепочек или удаления правил `AWGM_TG_MTPROTO_WAN` (`B48`).
    #[error("ошибка очистки правил WAN-файрвола: {details}")]
    CleanupFailed { details: String },
    /// Ошибка чтения состояния каталога или `iptables` при инспекции (`B52`).
    #[error("ошибка проверки WAN-файрвола: {reason}")]
    ProbeFailed { reason: String },
}

impl WanFirewallError {
    /// Возвращает `true`, если ошибка вызвана отсутствием цепочки `_NDM_IP_PUBLIC` (`B49`).
    pub fn is_no_public_chain(&self) -> bool {
        matches!(
            self,
            Self::NoPublicChain | Self::NoPublicChainCleanupFailed { .. }
        )
    }
}

/// Входные данные инспекции WAN-файрвола (от изолированного адаптера или fake, `B52`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WanFirewallProbeInput {
    /// Каталог `/opt/etc/ndm/netfilter.d` отсутствует.
    NetfilterDirMissing,
    /// Ошибка доступа к каталогу `netfilter.d` (не `NotFound`).
    NetfilterDirError(String),
    /// Среда Keenetic: выводы `iptables -S _NDM_IP_PUBLIC` и `iptables -S _NDM_INPUT`.
    Rules {
        ndm_ip_public: Result<String, String>,
        ndm_input: Result<String, String>,
    },
}

/// Изолированная раскладка путей и бинарей WAN-файрвола (`B46`, `MODULES.md §7–§8`).
///
/// Гарантирует, что имя хука принадлежит модулю `telegram`, является одним сегментом
/// без обхода каталогов, а при изоляции (`with_sys_root` / `isolated`) исключён выход
/// на хостовые пути `/opt/etc/ndm/netfilter.d` и `/opt/sbin/iptables`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WanFirewallLayout {
    netfilter_dir: PathBuf,
    hook_name: String,
    iptables_bin: Option<PathBuf>,
    sh_bin: PathBuf,
}

impl WanFirewallLayout {
    /// Штатная раскладка путей роутера Keenetic/Entware.
    pub fn router_default() -> Self {
        Self {
            netfilter_dir: PathBuf::from(DEFAULT_NETFILTER_DIR),
            hook_name: DEFAULT_DIRECT_WAN_HOOK_NAME.to_owned(),
            iptables_bin: None,
            sh_bin: PathBuf::from(DEFAULT_SH_BIN),
        }
    }

    /// Изолированная раскладка под `--sys-root` (без обращения к хостовым `/opt/...`).
    pub fn with_sys_root(sys_root: impl AsRef<Path>) -> Self {
        let root = sys_root.as_ref();
        if root == Path::new("/") {
            return Self::router_default();
        }
        Self {
            netfilter_dir: root.join("opt/etc/ndm/netfilter.d"),
            hook_name: DEFAULT_DIRECT_WAN_HOOK_NAME.to_owned(),
            iptables_bin: Some(root.join("opt/sbin/iptables")),
            sh_bin: PathBuf::from(DEFAULT_SH_BIN),
        }
    }

    /// Явная изолированная раскладка с проверкой владения именем хука.
    pub fn isolated(
        netfilter_dir: impl Into<PathBuf>,
        hook_name: impl Into<String>,
        iptables_bin: impl Into<PathBuf>,
    ) -> Result<Self, WanFirewallError> {
        let dir = netfilter_dir.into();
        if dir.as_os_str().is_empty() {
            return Err(WanFirewallError::InvalidNetfilterDir {
                path: String::new(),
                reason: "пустой путь каталога netfilter.d".to_owned(),
            });
        }
        if dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(WanFirewallError::InvalidNetfilterDir {
                path: dir.display().to_string(),
                reason: "путь содержит недопустимый сегмент '..'".to_owned(),
            });
        }
        let name = hook_name.into();
        if !is_owned_direct_wan_hook_name(&name) {
            return Err(WanFirewallError::InvalidHookName { name });
        }
        Ok(Self {
            netfilter_dir: dir,
            hook_name: name,
            iptables_bin: Some(iptables_bin.into()),
            sh_bin: PathBuf::from(DEFAULT_SH_BIN),
        })
    }

    /// Меняет имя хука с обязательной проверкой принадлежности модулю `telegram` (`Q5`, `MODULES.md §8`).
    pub fn with_hook_name(mut self, hook_name: impl Into<String>) -> Result<Self, WanFirewallError> {
        let name = hook_name.into();
        if !is_owned_direct_wan_hook_name(&name) {
            return Err(WanFirewallError::InvalidHookName { name });
        }
        self.hook_name = name;
        Ok(self)
    }

    /// Задаёт путь к POSIX `sh` (для изолированных сред без `/bin/sh`).
    pub fn with_sh_bin(mut self, sh_bin: impl Into<PathBuf>) -> Self {
        self.sh_bin = sh_bin.into();
        self
    }

    /// Каталог `netfilter.d`.
    pub fn netfilter_dir(&self) -> &Path {
        &self.netfilter_dir
    }

    /// Проверенное имя файла хука.
    pub fn hook_name(&self) -> &str {
        &self.hook_name
    }

    /// Полный путь к файлу хука внутри `netfilter_dir`.
    pub fn hook_path(&self) -> PathBuf {
        self.netfilter_dir.join(&self.hook_name)
    }

    /// Путь к POSIX `sh`.
    pub fn sh_bin(&self) -> &Path {
        &self.sh_bin
    }

    /// Разрешает путь к бинарю `iptables` без обхода явной изоляции.
    pub fn resolved_iptables_bin(&self) -> PathBuf {
        if let Some(bin) = &self.iptables_bin {
            return bin.clone();
        }
        if fs::metadata(DEFAULT_IPTABLES_BIN).is_ok_and(|m| m.is_file()) {
            PathBuf::from(DEFAULT_IPTABLES_BIN)
        } else {
            PathBuf::from(FALLBACK_IPTABLES_BIN)
        }
    }
}

/// Запрос на прямой запуск внешнего процесса без shell-интерполяции (`execve`-форма).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectCommand {
    /// Исполняемый файл (никогда не передаётся через `sh -c`).
    pub program: PathBuf,
    /// Аргументы командной строки, передаваемые напрямую в процесс.
    pub args: Vec<String>,
    /// Переменные окружения, удаляемые перед запуском (защита от унаследованных `type`/`table`).
    pub env_remove: Vec<String>,
    /// Явные переопределения переменных окружения.
    pub env_overrides: Vec<(String, String)>,
}

impl DirectCommand {
    /// Создаёт команду без переопределений окружения.
    pub fn new(program: impl Into<PathBuf>, args: Vec<String>) -> Self {
        Self {
            program: program.into(),
            args,
            env_remove: Vec::new(),
            env_overrides: Vec::new(),
        }
    }
}

/// Вывод выполненной внешней команды.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub success: bool,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CommandOutput {
    /// Объединяет непустые `stdout` и `stderr` для диагностики сбоя.
    pub fn combined_trimmed(&self) -> String {
        let out = self.stdout.trim();
        let err = self.stderr.trim();
        match (out.is_empty(), err.is_empty()) {
            (true, true) => String::new(),
            (false, true) => out.to_owned(),
            (true, false) => err.to_owned(),
            (false, false) => format!("{out}\n{err}"),
        }
    }
}

/// Граница запуска процессов `iptables` и netfilter-хука.
pub trait WanCommandRunner {
    fn run(&self, cmd: &DirectCommand) -> Result<CommandOutput, String>;
}

/// Штатный исполнитель процессов через `std::process::Command` без `sh -c`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl WanCommandRunner for SystemCommandRunner {
    fn run(&self, cmd: &DirectCommand) -> Result<CommandOutput, String> {
        let mut proc_cmd = Command::new(&cmd.program);
        proc_cmd
            .args(&cmd.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for key in &cmd.env_remove {
            proc_cmd.env_remove(key);
        }
        for (key, val) in &cmd.env_overrides {
            proc_cmd.env(key, val);
        }
        let output = proc_cmd
            .output()
            .map_err(|err| format!("{}: {err}", cmd.program.display()))?;
        Ok(CommandOutput {
            success: output.status.success(),
            exit_code: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// Проверяет, принадлежит ли имя файла хука модулю `telegram` (`MODULES.md §4, §8`).
///
/// Допускается только одиночное имя вида `NN-awgm-telegram-*.sh`
/// без разделителей пути, `..`, пробелов и shell-метасимволов.
pub fn is_owned_direct_wan_hook_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() < 6 || !name.ends_with(".sh") {
        return false;
    }
    if !bytes[0].is_ascii_digit() || !bytes[1].is_ascii_digit() {
        return false;
    }
    if !bytes
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return false;
    }
    if name.contains("..") {
        return false;
    }
    let after_digits = &name[2..name.len() - 3];
    after_digits
        .strip_prefix("-awgm-telegram-")
        .is_some_and(|rest| !rest.is_empty())
}

/// Проверяет, содержит ли содержимое хука обязательные маркеры владения модуля `telegram`.
pub fn is_owned_direct_wan_hook_content(content: &str) -> bool {
    content.starts_with("#!/bin/sh\n")
        && content.contains(DIRECT_WAN_HOOK_MARKER)
        && content.contains(&format!("CMT=\"{DIRECT_WAN_RULE_LABEL}\""))
}

/// Извлекает порт из собственного netfilter-хука (для восстановления при сбое установки).
fn extract_port_from_owned_hook(content: &str) -> Option<u16> {
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("PORT=\"")
            && let Some(digits) = rest.strip_suffix('"')
        {
            return digits.parse::<u16>().ok().filter(|&p| p > 0);
        }
    }
    None
}

/// Контроллер жизненного цикла WAN-файрвола прямого MTProto (`B44`–`B49`, `B52`).
///
/// Выполняет проверку каталога `netfilter.d`, строгую проверку владения файлом хука и
/// правилами `AWGM_TG_MTPROTO_WAN`, атомарную установку хука с правами `0755`, прямой запуск
/// `/bin/sh <hook>` без shell-интерполяции, откат неудавшейся установки и очистку устаревших правил.
#[derive(Debug, Clone)]
pub struct WanFirewallManager<R: WanCommandRunner = SystemCommandRunner> {
    layout: WanFirewallLayout,
    runner: R,
    port_policy: PortPolicy,
}

impl WanFirewallManager<SystemCommandRunner> {
    /// Создаёт контроллер для реального окружения (роутер или `--sys-root`).
    pub fn with_system_runner(layout: WanFirewallLayout, port_policy: PortPolicy) -> Self {
        Self::new(layout, SystemCommandRunner, port_policy)
    }
}

impl<R: WanCommandRunner> WanFirewallManager<R> {
    /// Создаёт контроллер с заданной раскладкой путей, исполнителем команд и политикой портов.
    pub fn new(layout: WanFirewallLayout, runner: R, port_policy: PortPolicy) -> Self {
        Self {
            layout,
            runner,
            port_policy,
        }
    }

    /// Возвращает раскладку путей.
    pub fn layout(&self) -> &WanFirewallLayout {
        &self.layout
    }

    /// Возвращает ссылку на исполнитель команд (удобно для проверок в тестах).
    pub fn runner(&self) -> &R {
        &self.runner
    }

    /// Инспектирует состояние WAN-файрвола для прямого порта `port` (`B52`).
    pub fn probe_port(&self, port: u16) -> Result<DirectWanFirewallState, WanFirewallError> {
        if port == 0 {
            return Err(WanFirewallError::InvalidPort { port });
        }
        match check_netfilter_dir_path(self.layout.netfilter_dir()) {
            Ok(None) => return Ok(DirectWanFirewallState::NotApplicable),
            Ok(Some(_)) => {}
            Err(err) => {
                return Err(WanFirewallError::ProbeFailed {
                    reason: err.to_string(),
                });
            }
        }

        let ipt = self.layout.resolved_iptables_bin();
        let pub_res = run_iptables(
            &self.runner,
            &ipt,
            &["-S".to_owned(), "_NDM_IP_PUBLIC".to_owned()],
        );
        if let Err(err) = &pub_res {
            if is_iptables_no_such_chain(err) {
                return Ok(DirectWanFirewallState::Closed);
            }
            return Err(WanFirewallError::ProbeFailed {
                reason: format!("чтение _NDM_IP_PUBLIC: {err}"),
            });
        }

        let input_res = run_iptables(
            &self.runner,
            &ipt,
            &["-S".to_owned(), "_NDM_INPUT".to_owned()],
        );

        inspect_wan_firewall_state(
            port,
            &WanFirewallProbeInput::Rules {
                ndm_ip_public: pub_res,
                ndm_input: input_res,
            },
        )
    }

    /// Синхронизирует WAN-файрвол и netfilter-хук с желаемым состоянием `(port, enabled)` (`B44`–`B49`).
    ///
    /// Порядок операций:
    /// - Проверяется вся иерархия каталога `netfilter.d` на отсутствие символических ссылок.
    /// - При закрытии (`enabled == false`) или недопустимом порте сначала снимается собственный
    ///   хук (с проверкой владения), затем удаляются все правила `AWGM_TG_MTPROTO_WAN` в `INPUT`
    ///   и `_NDM_IP_PUBLIC`.
    /// - При открытии или смене порта (`enabled == true`) сначала проверяется владение путём хука,
    ///   затем атомарно записывается и напрямую запускается новый хук (`AWGM_SYNC=1`), и только
    ///   после успешной установки удаляются устаревшие правила прежнего порта и широкие правила.
    /// - При сбое запуска хука откат повторно проверяет неизменность каталога и владение файлом хука
    ///   (отказываясь перезаписывать чужой файл, симлинк или изменённый хук), при этом очистка
    ///   частичных правил нового порта выполняется в любом случае, даже при ошибке восстановления хука.
    pub fn sync(&self, port: u16, enabled: bool) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        let Some(initial_dir_id) = check_netfilter_dir_path(self.layout.netfilter_dir())? else {
            return Ok(WanFirewallSyncOutcome::NotApplicable);
        };

        let hook_path = self.layout.hook_path();
        let port_validation = if enabled {
            validate_direct_port(port, &self.port_policy)
        } else {
            Ok(())
        };

        if !enabled || port_validation.is_err() {
            // Порядок закрытия: сначала убрать хук (чтобы reload ndm не восстановил правило),
            // затем удалить все собственные правила в INPUT и _NDM_IP_PUBLIC.
            let remove_res = remove_owned_hook_verified(&self.layout, initial_dir_id, None);
            let cleanup_res = self.cleanup_owned_rules(None, None);

            if let Err(port_err) = port_validation {
                let cleanup_error = combine_error_messages(
                    remove_res.err().map(|e| e.to_string()),
                    cleanup_res.err(),
                );
                return Err(WanFirewallError::InvalidDirectPort {
                    cause: Box::new(port_err),
                    cleanup_error,
                });
            }

            return match (remove_res, cleanup_res) {
                (Ok(_), Ok(())) => Ok(WanFirewallSyncOutcome::Closed),
                (Err(err), Ok(())) => Err(err),
                (Ok(_), Err(details)) => Err(WanFirewallError::CleanupFailed { details }),
                (
                    Err(
                        err @ (WanFirewallError::ForeignHookPath { .. }
                        | WanFirewallError::ForeignHookFile { .. }
                        | WanFirewallError::OwnershipLost { .. }
                        | WanFirewallError::InvalidNetfilterDir { .. }),
                    ),
                    Err(details),
                ) => Err(WanFirewallError::OwnershipLost {
                    path: hook_path.display().to_string(),
                    reason: format!("{err}; очистка правил: {details}"),
                }),
                (Err(err), Err(details)) => Err(WanFirewallError::CleanupFailed {
                    details: format!("{err}; {details}"),
                }),
            };
        }

        // 1. Проверка владения существующим путём хука ДО любых изменений на диске и в iptables.
        let prev_hook = inspect_existing_hook(&hook_path)?;

        let ipt = self.layout.resolved_iptables_bin();

        // 2. Читаем _NDM_INPUT, чтобы знать актуальные публичные WAN-интерфейсы для последующей очистки.
        let mut ndm_err = None;
        let mut keep_wan_ifaces = None;
        match run_iptables(
            &self.runner,
            &ipt,
            &["-S".to_owned(), "_NDM_INPUT".to_owned()],
        ) {
            Ok(out) => {
                keep_wan_ifaces = Some(parse_public_wan_ifaces(&out).into_iter().collect());
            }
            Err(err) if is_iptables_no_such_chain(&err) => {}
            Err(err) => {
                ndm_err = Some(format!("чтение _NDM_INPUT: {err}"));
            }
        }

        // 3. Атомарная запись или ремонт прав хука ДО удаления правил старого порта.
        let desired_hook = render_direct_wan_hook(port);
        let (needs_rewrite, expected_before_write) = match &prev_hook {
            ExistingHookState::Absent => (true, ExpectedHookBeforeWrite::Absent),
            ExistingHookState::Owned(snap) => (
                !snap.mode_ok || snap.content != desired_hook,
                ExpectedHookBeforeWrite::Owned {
                    content: &snap.content,
                    identity: snap.identity,
                },
            ),
        };
        let installed_id = if needs_rewrite {
            write_hook_atomically(
                &self.layout,
                initial_dir_id,
                &desired_hook,
                &expected_before_write,
            )?
        } else {
            match &prev_hook {
                ExistingHookState::Owned(snap) => snap.identity,
                ExistingHookState::Absent => unreachable!("needs_rewrite == true при Absent"),
            }
        };
        let installed_content = if needs_rewrite {
            desired_hook.as_str()
        } else {
            match &prev_hook {
                ExistingHookState::Owned(snap) => snap.content.as_str(),
                ExistingHookState::Absent => unreachable!("needs_rewrite == true при Absent"),
            }
        };

        // 4. Повторная проверка неизменности каталога и владения хуком перед прямым запуском `/bin/sh`.
        verify_netfilter_dir_unchanged(self.layout.netfilter_dir(), initial_dir_id)?;
        verify_hook_matches_installed(&hook_path, installed_content, installed_id)?;

        // 4б. Прямой запуск `/bin/sh <hook_path>` с очищенным окружением (без `sh -c`).
        if let Err(exec_reason) = self.exec_hook(&hook_path) {
            let no_chain = run_iptables(
                &self.runner,
                &ipt,
                &["-S".to_owned(), "_NDM_IP_PUBLIC".to_owned()],
            )
            .err()
            .is_some_and(|e| is_iptables_no_such_chain(&e));

            let rollback_ctx = FailedInstallContext {
                initial_dir_id,
                hook_path: &hook_path,
                prev_hook: &prev_hook,
                rewrote_hook: needs_rewrite,
                installed_content,
                installed_id,
                failed_port: port,
                keep_wan_ifaces: keep_wan_ifaces.as_ref(),
            };
            let rollback_error = self.rollback_failed_install(&rollback_ctx);

            if no_chain {
                return match rollback_error {
                    None => Err(WanFirewallError::NoPublicChain),
                    Some(cleanup_error) => {
                        Err(WanFirewallError::NoPublicChainCleanupFailed { cleanup_error })
                    }
                };
            }
            return Err(WanFirewallError::HookExecFailed {
                reason: exec_reason,
                rollback_error,
            });
        }

        // 5. Только после успешной установки нового порта снимаем устаревшие и широкие правила (`B48`).
        let cleanup_err = self
            .cleanup_owned_rules(Some(port), keep_wan_ifaces.as_ref())
            .err();
        if let Some(details) = combine_error_messages(ndm_err, cleanup_err) {
            return Err(WanFirewallError::CleanupFailed { details });
        }

        Ok(WanFirewallSyncOutcome::Opened { port })
    }

    /// Прямой запуск `/bin/sh <hook_path>` с очисткой унаследованных `type`/`table`/`AWGM_SYNC`.
    fn exec_hook(&self, hook_path: &Path) -> Result<(), String> {
        let hook_arg = hook_path
            .to_str()
            .ok_or_else(|| format!("путь хука '{}' не является UTF-8", hook_path.display()))?
            .to_owned();
        let cmd = DirectCommand {
            program: self.layout.sh_bin.clone(),
            args: vec![hook_arg],
            env_remove: vec![
                "type".to_owned(),
                "table".to_owned(),
                DIRECT_WAN_SYNC_ENV.to_owned(),
            ],
            env_overrides: vec![
                ("type".to_owned(), "iptables".to_owned()),
                ("table".to_owned(), "filter".to_owned()),
                (DIRECT_WAN_SYNC_ENV.to_owned(), "1".to_owned()),
            ],
        };
        match self.runner.run(&cmd) {
            Ok(out) if out.success => Ok(()),
            Ok(out) => Err(format_failed_output(&out)),
            Err(err) => Err(err),
        }
    }

    /// Откатывает хук (только при сохранённом владении каталогом и файлом) и в любом случае
    /// очищает частичные правила нового порта после сбоя установки.
    fn rollback_failed_install(&self, ctx: &FailedInstallContext<'_>) -> Option<String> {
        let mut errs = Vec::new();

        match ctx.prev_hook {
            ExistingHookState::Absent => {
                if ctx.rewrote_hook
                    && let Err(err) = remove_owned_hook_verified(
                        &self.layout,
                        ctx.initial_dir_id,
                        Some((ctx.installed_content, ctx.installed_id)),
                    )
                {
                    errs.push(format!("удаление нового хука: {err}"));
                }
                // При свежей установке снимаем любые частично вставленные правила, даже если откат хука не удался.
                if let Err(err) = self.cleanup_owned_rules(None, None) {
                    errs.push(format!("очистка частичных правил: {err}"));
                }
            }
            ExistingHookState::Owned(prev_snap) => {
                if ctx.rewrote_hook {
                    let expected_current = ExpectedHookBeforeWrite::Owned {
                        content: ctx.installed_content,
                        identity: ctx.installed_id,
                    };
                    if let Err(err) = write_hook_atomically(
                        &self.layout,
                        ctx.initial_dir_id,
                        &prev_snap.content,
                        &expected_current,
                    ) {
                        errs.push(format!("восстановление прежнего хука: {err}"));
                    }
                } else if let Err(err) = verify_netfilter_dir_unchanged(
                    self.layout.netfilter_dir(),
                    ctx.initial_dir_id,
                ) {
                    errs.push(format!("проверка каталога при откате: {err}"));
                } else if let Err(err) = verify_hook_matches_installed(
                    ctx.hook_path,
                    ctx.installed_content,
                    ctx.installed_id,
                ) {
                    errs.push(format!("проверка владения хуком при откате: {err}"));
                }

                // Если менялся порт, снимаем частичные правила нового порта (сохраняя прежний порт),
                // независимо от исхода восстановления файла хука.
                if let Some(prev_p) = prev_snap.port
                    && prev_p != ctx.failed_port
                    && let Err(err) = self.cleanup_owned_rules(Some(prev_p), ctx.keep_wan_ifaces)
                {
                    errs.push(format!(
                        "очистка частичных правил порта {}: {err}",
                        ctx.failed_port
                    ));
                }
            }
        }

        if errs.is_empty() {
            None
        } else {
            Some(errs.join("; "))
        }
    }

    /// Удаляет устаревшие собственные правила `AWGM_TG_MTPROTO_WAN` в `INPUT` и `_NDM_IP_PUBLIC` (`B48`).
    fn cleanup_owned_rules(
        &self,
        keep_port: Option<u16>,
        keep_wan_ifaces: Option<&BTreeSet<String>>,
    ) -> Result<(), String> {
        let ipt = self.layout.resolved_iptables_bin();
        let mut errs = Vec::new();

        for chain in ["INPUT", "_NDM_IP_PUBLIC"] {
            let rules_out = match run_iptables(
                &self.runner,
                &ipt,
                &["-S".to_owned(), chain.to_owned()],
            ) {
                Ok(out) => out,
                Err(err) if is_iptables_no_such_chain(&err) => continue,
                Err(err) => {
                    errs.push(format!("чтение {chain}: {err}"));
                    continue;
                }
            };

            let deletions = plan_wan_rule_deletions(chain, &rules_out, keep_port, keep_wan_ifaces);
            for args in deletions {
                if let Err(err) = run_iptables(&self.runner, &ipt, &args) {
                    errs.push(format!("удаление правила в {chain} ({}): {err}", args.join(" ")));
                }
            }
        }

        if errs.is_empty() {
            Ok(())
        } else {
            Err(errs.join("; "))
        }
    }
}

/// Снимок запущенных исполнителей до перехода для соблюдения `B13` при откате.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DirectRuntimeState {
    pub direct_running: bool,
    pub raw_running: bool,
    pub web_running: bool,
}

impl DirectRuntimeState {
    /// Возвращает `true`, если до операции работал хотя бы один исполнитель.
    pub fn any_running(self) -> bool {
        self.direct_running || self.raw_running || self.web_running
    }
}

/// Граница управления локальными исполнителями для упорядоченного перехода и отката (`B12`, `B13`, `B42`, `B43`).
pub trait DirectRuntimeController {
    /// Фиксирует состояние исполнителей до изменения конфигурации (`B13`).
    fn capture_state(&self) -> DirectRuntimeState;
    /// Применяет новую конфигурацию к исполнителям.
    fn apply_config(&mut self, cfg: &TelegramConfig) -> Result<(), String>;
    /// Проверяет готовность требуемых сценарием слушателей (`B43`).
    fn check_readiness(&self, cfg: &TelegramConfig) -> Result<(), String>;
    /// Восстанавливает прежнюю конфигурацию, не поднимая ранее остановленных исполнителей (`B13`).
    fn restore_config(
        &mut self,
        prev: &TelegramConfig,
        prior: DirectRuntimeState,
    ) -> Result<(), String>;
}

/// Абстракция синхронизации WAN-файрвола для оркестрации переходов прямого порта (`B44`, `B50`, `B51`).
pub trait WanFirewallSync {
    fn sync_direct_wan(
        &mut self,
        port: u16,
        enabled: bool,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError>;
}

impl<R: WanCommandRunner> WanFirewallSync for WanFirewallManager<R> {
    fn sync_direct_wan(
        &mut self,
        port: u16,
        enabled: bool,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        self.sync(port, enabled)
    }
}

/// Итог успешного перехода прямого порта или сходимости WAN-файрвола (`B44`, `B51`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectPortTransitionReport {
    /// Итог синхронизации WAN-файрвола (если завершилась успешно).
    pub wan_outcome: Option<WanFirewallSyncOutcome>,
    /// Неблокирующая ошибка WAN-файрвола для отражения в статусе (`B51`), `None` после успеха.
    pub direct_wan_error: Option<String>,
}

/// Ошибка перехода прямого порта с диагностикой отката (`B5`–`B8`, `B12`, `B13`, `B50`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DirectPortTransitionError {
    /// Предварительная проверка прямого порта, переходов или коллизий отклонила переход до любых эффектов (`B5`–`B8`).
    #[error(transparent)]
    InvalidPort(#[from] PortError),
    /// Сбой применения конфигурации к исполнителям (выполнен откат исполнителей; файрвол не изменялся).
    #[error("сбой запуска исполнителей: {cause}")]
    RuntimeApply {
        cause: String,
        rollback_errors: Vec<String>,
    },
    /// Сбой проверки готовности исполнителей (выполнен откат исполнителей; файрвол не изменялся, `B43`).
    #[error("исполнители не прошли проверку готовности: {cause}")]
    Readiness {
        cause: String,
        rollback_errors: Vec<String>,
    },
    /// Сбой при первичном открытии или смене прямого порта на WAN — выполнен полный откат (`B12`, `B50`).
    #[error("открыть порт MTProto на WAN (tcp/{port}): {cause}")]
    WanFirewallOpen {
        port: u16,
        #[source]
        cause: Box<WanFirewallError>,
        rollback_errors: Vec<String>,
    },
    /// Сбой атомарного сохранения конфигурации — выполнен полный откат исполнителей и WAN-файрвола (`B12`).
    #[error("ошибка сохранения конфигурации: {cause}")]
    Commit {
        cause: String,
        rollback_errors: Vec<String>,
    },
}

impl DirectPortTransitionError {
    /// Возвращает ошибки, возникшие в ходе отката (пустой срез при чистом откате).
    pub fn rollback_errors(&self) -> &[String] {
        match self {
            Self::InvalidPort(_) => &[],
            Self::RuntimeApply {
                rollback_errors, ..
            }
            | Self::Readiness {
                rollback_errors, ..
            }
            | Self::WanFirewallOpen {
                rollback_errors, ..
            }
            | Self::Commit {
                rollback_errors, ..
            } => rollback_errors,
        }
    }
}

/// Вычисляет целевые аргументы `(port, enabled)` для WAN-файрвола по конфигурации (`B44`).
pub fn desired_direct_wan_target(cfg: &TelegramConfig) -> (u16, bool) {
    if cfg.opens_direct_wan() {
        (cfg.effective_direct_port(), true)
    } else {
        (0, false)
    }
}

/// Выполняет упорядоченный переход конфигурации прямого порта с полным откатом (`B5`–`B8`, `B12`, `B13`, `B44`, `B50`, `B51`).
///
/// Строгий порядок шагов:
/// 1. Валидация перехода прямого порта и отсутствия коллизий (до любых побочных эффектов).
/// 2. Снимок текущего состояния исполнителей (`B13`).
/// 3. Применение конфигурации к исполнителям и проверка готовности (при сбое — откат исполнителей без касания файрвола).
/// 4. Синхронизация WAN-файрвола: при новом открытии или смене порта (`opens_direct_wan_anew`) сбой откатывает
///    исполнителей и файрвол и отменяет сохранение (`B50`); при закрытии, остановке или неизменном открытом порте
///    сбой не блокирует переход и фиксируется в `direct_wan_error` (`B51`).
/// 5. Сохранение конфигурации (`commit`): при сбое откатываются и исполнители, и WAN-файрвол (`B12`).
pub fn apply_direct_port_transition<RT, FW, C>(
    old: &TelegramConfig,
    next: &TelegramConfig,
    port_policy: &PortPolicy,
    runtime: &mut RT,
    firewall: &mut FW,
    commit: C,
) -> Result<DirectPortTransitionReport, DirectPortTransitionError>
where
    RT: DirectRuntimeController,
    FW: WanFirewallSync,
    C: FnOnce(&TelegramConfig) -> Result<(), String>,
{
    validate_direct_port_transition(old, next, port_policy)?;
    validate_ports_and_upstreams(next)?;

    let prior_state = runtime.capture_state();
    let opens_anew = opens_direct_wan_anew(old, next);

    if let Err(cause) = runtime.apply_config(next) {
        let mut rollback_errors = Vec::new();
        if let Err(rb_err) = runtime.restore_config(old, prior_state) {
            rollback_errors.push(format!("откат исполнителей: {rb_err}"));
        }
        return Err(DirectPortTransitionError::RuntimeApply {
            cause,
            rollback_errors,
        });
    }

    if next.enabled
        && let Err(cause) = runtime.check_readiness(next)
    {
        let mut rollback_errors = Vec::new();
        if let Err(rb_err) = runtime.restore_config(old, prior_state) {
            rollback_errors.push(format!("откат исполнителей: {rb_err}"));
        }
        return Err(DirectPortTransitionError::Readiness {
            cause,
            rollback_errors,
        });
    }

    let (target_port, target_enabled) = desired_direct_wan_target(next);
    let (wan_outcome, direct_wan_error) = match firewall.sync_direct_wan(target_port, target_enabled)
    {
        Ok(outcome) => (Some(outcome), None),
        Err(fw_err) if opens_anew => {
            let mut rollback_errors = Vec::new();
            if let Err(rb_err) = runtime.restore_config(old, prior_state) {
                rollback_errors.push(format!("откат исполнителей: {rb_err}"));
            }
            let (prev_port, prev_enabled) = desired_direct_wan_target(old);
            if let Err(rb_fw) = firewall.sync_direct_wan(prev_port, prev_enabled) {
                rollback_errors.push(format!("откат WAN-файрвола: {rb_fw}"));
            }
            return Err(DirectPortTransitionError::WanFirewallOpen {
                port: target_port,
                cause: Box::new(fw_err),
                rollback_errors,
            });
        }
        Err(fw_err) => (None, Some(fw_err.to_string())),
    };

    if let Err(cause) = commit(next) {
        let mut rollback_errors = Vec::new();
        if let Err(rb_err) = runtime.restore_config(old, prior_state) {
            rollback_errors.push(format!("откат исполнителей: {rb_err}"));
        }
        let (prev_port, prev_enabled) = desired_direct_wan_target(old);
        if let Err(rb_fw) = firewall.sync_direct_wan(prev_port, prev_enabled) {
            rollback_errors.push(format!("откат WAN-файрвола: {rb_fw}"));
        }
        return Err(DirectPortTransitionError::Commit {
            cause,
            rollback_errors,
        });
    }

    Ok(DirectPortTransitionReport {
        wan_outcome,
        direct_wan_error,
    })
}

/// Идемпотентная сходимость прямого режима и WAN-файрвола на старте модуля (`B44`, `B51`, `B106`, `B107`).
///
/// - При `enabled == false` исполнители не запускаются, а остаточный хук и правила WAN снимаются.
/// - При `enabled == true` сначала поднимаются и проверяются исполнители; при сбое запуска или
///   готовности исполнители останавливаются, а WAN-файрвол закрывается (`B107`).
/// - Сбой WAN-файрвола на старте (например, WAN ещё не поднят) не блокирует запуск и отражается
///   в `direct_wan_error` без фоновых таймеров (`B51`, `Q4`).
pub fn converge_direct_on_start<RT, FW>(
    cfg: &TelegramConfig,
    runtime: &mut RT,
    firewall: &mut FW,
) -> Result<DirectPortTransitionReport, DirectPortTransitionError>
where
    RT: DirectRuntimeController,
    FW: WanFirewallSync,
{
    if !cfg.enabled {
        if runtime.capture_state().any_running()
            && let Err(cause) = runtime.apply_config(cfg)
        {
            let mut rollback_errors = Vec::new();
            if let Err(rb_fw) = firewall.sync_direct_wan(0, false) {
                rollback_errors.push(format!("закрытие WAN-файрвола: {rb_fw}"));
            }
            return Err(DirectPortTransitionError::RuntimeApply {
                cause,
                rollback_errors,
            });
        }
        return Ok(reconcile_direct_wan(cfg, firewall));
    }

    validate_ports_and_upstreams(cfg)?;

    let mut stopped_cfg = cfg.clone();
    stopped_cfg.enabled = false;

    if let Err(cause) = runtime.apply_config(cfg) {
        let mut rollback_errors = Vec::new();
        if let Err(rb_err) = runtime.restore_config(&stopped_cfg, DirectRuntimeState::default()) {
            rollback_errors.push(format!("остановка исполнителей: {rb_err}"));
        }
        if let Err(rb_fw) = firewall.sync_direct_wan(0, false) {
            rollback_errors.push(format!("закрытие WAN-файрвола: {rb_fw}"));
        }
        return Err(DirectPortTransitionError::RuntimeApply {
            cause,
            rollback_errors,
        });
    }

    if let Err(cause) = runtime.check_readiness(cfg) {
        let mut rollback_errors = Vec::new();
        if let Err(rb_err) = runtime.restore_config(&stopped_cfg, DirectRuntimeState::default()) {
            rollback_errors.push(format!("остановка исполнителей: {rb_err}"));
        }
        if let Err(rb_fw) = firewall.sync_direct_wan(0, false) {
            rollback_errors.push(format!("закрытие WAN-файрвола: {rb_fw}"));
        }
        return Err(DirectPortTransitionError::Readiness {
            cause,
            rollback_errors,
        });
    }

    Ok(reconcile_direct_wan(cfg, firewall))
}

/// Событийная или явная сверка WAN-файрвола без таймеров (`B44`, `B51`, `Q4`).
///
/// При успехе очищает `direct_wan_error` (`None`), при сбое возвращает текст ошибки для статуса.
pub fn reconcile_direct_wan<FW: WanFirewallSync>(
    cfg: &TelegramConfig,
    firewall: &mut FW,
) -> DirectPortTransitionReport {
    let (port, enabled) = desired_direct_wan_target(cfg);
    match firewall.sync_direct_wan(port, enabled) {
        Ok(outcome) => DirectPortTransitionReport {
            wan_outcome: Some(outcome),
            direct_wan_error: None,
        },
        Err(err) => DirectPortTransitionReport {
            wan_outcome: None,
            direct_wan_error: Some(err.to_string()),
        },
    }
}

/// Явное снятие собственного netfilter-хука и правил `AWGM_TG_MTPROTO_WAN` при сбросе или удалении (`B109`).
pub fn teardown_direct_wan<FW: WanFirewallSync>(
    firewall: &mut FW,
) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
    firewall.sync_direct_wan(0, false)
}

/// Проверяет, допускается ли интерфейс как публичный WAN для прямого MTProto (`B45`).
///
/// Исключаются пустое имя, `lo`, `br[0-9]*` и туннельные префиксы
/// (`opkgtun`, `t2s`, `tun`, `tap`, `wg`, `nwg`, `awg`, `sstp`, `ovpn`).
pub fn is_allowed_direct_wan_interface(ifc: &str) -> bool {
    let val = ifc.trim().to_ascii_lowercase();
    if val.is_empty() || val == "lo" {
        return false;
    }
    let bytes = val.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'b' && bytes[1] == b'r' && bytes[2].is_ascii_digit() {
        return false;
    }
    !EXCLUDED_TUNNEL_PREFIXES
        .iter()
        .any(|pfx| val.starts_with(pfx))
}

/// Извлекает уникальные публичные WAN-интерфейсы из вывода `iptables -S _NDM_INPUT` (`B45`).
///
/// Выбираются правила перехода `-j _NDM_IP_PUBLIC` без отрицания `!` перед `-i`,
/// с фильтрацией через [`is_allowed_direct_wan_interface`].
pub fn parse_public_wan_ifaces(ndm_input_rules: &str) -> Vec<String> {
    let mut ifaces = Vec::new();
    let mut seen = BTreeSet::new();

    for line in ndm_input_rules.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(fields) = split_iptables_fields(trimmed) else {
            continue;
        };
        if fields.len() < 4 || fields[0] != "-A" || fields[1] != "_NDM_INPUT" {
            continue;
        }

        let mut in_if = "";
        let mut target = "";
        let mut neg_if = false;
        let mut i = 2usize;
        while i < fields.len() {
            let tok = fields[i].as_str();
            if tok == "!" {
                i += 1;
                continue;
            }
            let neg = i > 2 && fields[i - 1] == "!";
            match tok {
                "-i" | "--in-interface" if i + 1 < fields.len() => {
                    in_if = fields[i + 1].as_str();
                    neg_if = neg;
                    i += 1;
                }
                "-j" | "--jump" if i + 1 < fields.len() => {
                    target = fields[i + 1].as_str();
                    i += 1;
                }
                _ => {}
            }
            i += 1;
        }

        if target != "_NDM_IP_PUBLIC" || neg_if || !is_allowed_direct_wan_interface(in_if) {
            continue;
        }
        if seen.insert(in_if.to_owned()) {
            ifaces.push(in_if.to_owned());
        }
    }

    ifaces
}

/// Проверяет, содержит ли цепочка `_NDM_IP_PUBLIC` разрешающее TCP-правило `ACCEPT`
/// на целевой порт для одного из активных WAN-интерфейсов без отрицаний, масок `+` и суженного `-s` (`B52`).
pub fn direct_chain_accepts_tcp_port(
    rules_out: &str,
    port: u16,
    allowed_wan_ifaces: &BTreeSet<String>,
) -> bool {
    if allowed_wan_ifaces.is_empty() || port == 0 {
        return false;
    }
    let target_port = port.to_string();

    for line in rules_out.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(fields) = split_iptables_fields(trimmed) else {
            continue;
        };
        if fields.len() < 4 || fields[0] != "-A" || fields[1] != "_NDM_IP_PUBLIC" {
            continue;
        }

        let mut proto_ok = false;
        let mut dport_ok = false;
        let mut jump_accept = false;
        let mut has_valid_wan_in_if = false;
        let mut disqualified = false;

        let mut i = 2usize;
        while i < fields.len() {
            let tok = fields[i].as_str();
            if tok == "!" {
                i += 1;
                continue;
            }
            let neg = i > 2 && fields[i - 1] == "!";
            match tok {
                "-p" | "--protocol" if i + 1 < fields.len() => {
                    let val = fields[i + 1].to_ascii_lowercase();
                    if neg || val != "tcp" {
                        disqualified = true;
                    } else {
                        proto_ok = true;
                    }
                    i += 1;
                }
                "--dport" if i + 1 < fields.len() => {
                    let val = fields[i + 1].as_str();
                    if neg {
                        disqualified = true;
                    } else if val == target_port {
                        dport_ok = true;
                    }
                    i += 1;
                }
                "-j" | "--jump" if i + 1 < fields.len() => {
                    if fields[i + 1] == "ACCEPT" {
                        jump_accept = true;
                    }
                    i += 1;
                }
                "-s" | "--source" if i + 1 < fields.len() => {
                    let val = fields[i + 1].to_ascii_lowercase();
                    if neg || (val != "0.0.0.0/0" && val != "0.0.0.0/0.0.0.0") {
                        disqualified = true;
                    }
                    i += 1;
                }
                "-i" | "--in-interface" if i + 1 < fields.len() => {
                    let val = fields[i + 1].as_str();
                    if neg
                        || val.contains('+')
                        || !is_allowed_direct_wan_interface(val)
                        || !allowed_wan_ifaces.contains(val)
                    {
                        disqualified = true;
                    } else {
                        has_valid_wan_in_if = true;
                    }
                    i += 1;
                }
                _ => {}
            }
            i += 1;
        }

        if !disqualified && proto_ok && dport_ok && jump_accept && has_valid_wan_in_if {
            return true;
        }
    }

    false
}

/// Определяет состояние WAN-файрвола по снимку зондирования (`B52`).
pub fn inspect_wan_firewall_state(
    port: u16,
    input: &WanFirewallProbeInput,
) -> Result<DirectWanFirewallState, WanFirewallError> {
    if port == 0 {
        return Err(WanFirewallError::InvalidPort { port });
    }
    match input {
        WanFirewallProbeInput::NetfilterDirMissing => Ok(DirectWanFirewallState::NotApplicable),
        WanFirewallProbeInput::NetfilterDirError(msg) => {
            Err(WanFirewallError::ProbeFailed { reason: msg.clone() })
        }
        WanFirewallProbeInput::Rules {
            ndm_ip_public,
            ndm_input,
        } => {
            let pub_rules = match ndm_ip_public {
                Ok(out) => out,
                Err(err) if is_iptables_no_such_chain(err) => {
                    return Ok(DirectWanFirewallState::Closed);
                }
                Err(err) => {
                    return Err(WanFirewallError::ProbeFailed {
                        reason: format!("чтение _NDM_IP_PUBLIC: {err}"),
                    });
                }
            };
            let input_rules = match ndm_input {
                Ok(out) => out,
                Err(err) if is_iptables_no_such_chain(err) => {
                    return Err(WanFirewallError::ProbeFailed {
                        reason: "цепочка _NDM_INPUT не найдена: WAN-интерфейсы неизвестны"
                            .to_owned(),
                    });
                }
                Err(err) => {
                    return Err(WanFirewallError::ProbeFailed {
                        reason: format!("чтение _NDM_INPUT: {err}"),
                    });
                }
            };
            let wan_set: BTreeSet<String> =
                parse_public_wan_ifaces(input_rules).into_iter().collect();
            if wan_set.is_empty() {
                return Ok(DirectWanFirewallState::Closed);
            }
            if direct_chain_accepts_tcp_port(pub_rules, port, &wan_set) {
                Ok(DirectWanFirewallState::Open)
            } else {
                Ok(DirectWanFirewallState::Closed)
            }
        }
    }
}

/// Вычисляет список команд `iptables -D ...` для очистки устаревших правил
/// с точным комментарием `AWGM_TG_MTPROTO_WAN` в цепочке `chain` (`B48`).
///
/// Чужие правила, префиксные и многословные совпадения комментариев не затрагиваются;
/// правила в `INPUT`, старые правила без `-i` и широкие правила с маской `+` удаляются
/// даже при совпадении порта `keep_port`.
pub fn plan_wan_rule_deletions(
    chain: &str,
    rules_out: &str,
    keep_port: Option<u16>,
    keep_wan_ifaces: Option<&BTreeSet<String>>,
) -> Vec<Vec<String>> {
    let mut deletions = Vec::new();

    for line in rules_out.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(fields) = split_iptables_fields(trimmed) else {
            continue;
        };
        if fields.len() < 2 || fields[0] != "-A" || fields[1] != chain {
            continue;
        }
        if !rule_has_exact_comment(&fields, DIRECT_WAN_RULE_LABEL) {
            continue;
        }

        if chain == "_NDM_IP_PUBLIC"
            && let Some(kp) = keep_port.filter(|&p| p > 0)
            && rule_is_valid_scoped_wan_keep(&fields, kp, keep_wan_ifaces)
        {
            continue;
        }

        let mut args = Vec::with_capacity(fields.len());
        args.push("-D".to_owned());
        args.extend(fields.into_iter().skip(1));
        deletions.push(args);
    }

    deletions
}

/// Проверяет вывод `iptables` на отсутствие цепочки (`B49`).
pub fn is_iptables_no_such_chain(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    lower.contains("no chain/target/match") || lower.contains("no such chain")
}

/// Генерирует POSIX shell-хук `netfilter.d` для открытия прямого TCP-порта MTProto на WAN (`B45`–`B47`).
///
/// Совпадает по логике фильтрации интерфейсов и обработке `AWGM_SYNC=1` с Go-эталоном.
pub fn render_direct_wan_hook(port: u16) -> String {
    format!(
        r#"#!/bin/sh
# Managed by awg-manager (Telegram MTProto direct ingress). Do not edit.
[ "$type" = "ip6tables" ] && exit 0
[ "$table" = "filter" ] || [ -z "$table" ] || exit 0
PORT="{port}"
CMT="{DIRECT_WAN_RULE_LABEL}"
IPTABLES=/opt/sbin/iptables
[ -x "$IPTABLES" ] || IPTABLES=iptables
KREL="$(uname -r 2>/dev/null || true)"
if [ -n "$KREL" ] && ! grep -q "^xt_comment " /proc/modules 2>/dev/null; then
    for p in "/lib/modules/${{KREL}}/xt_comment.ko" "/lib/modules/${{KREL}}/kernel/net/netfilter/xt_comment.ko"; do
        if [ -f "$p" ]; then
            insmod "$p" 2>/dev/null || true
            break
        fi
    done
fi
run() {{ "$IPTABLES" -w 5 "$@" 2>/dev/null || "$IPTABLES" -w "$@" 2>/dev/null || "$IPTABLES" "$@" 2>/dev/null; }}

# Открывать пока некуда: файрвол ещё не собран или WAN не поднят. Для ndm это
# не сбой — он позовёт хук снова на следующей пересборке; awg-manager же ждёт
# результата и получает причину.
not_ready() {{
    [ -n "$AWGM_SYNC" ] || exit 0
    echo "$1"
    exit 1
}}

run -L _NDM_IP_PUBLIC -n >/dev/null 2>&1 || not_ready "нет цепочки _NDM_IP_PUBLIC"

WAN_IFACES=""
NDM_RULES="$(run -S _NDM_INPUT)" || not_ready "не удалось прочитать цепочку _NDM_INPUT: WAN-интерфейсы неизвестны"
set -f
while IFS= read -r line; do
    set -- $line
    [ "$1" = "-A" ] && [ "$2" = "_NDM_INPUT" ] || continue
    in_if=""
    target=""
    neg_if=0
    prev=""
    prev2=""
    for tok in "$@"; do
        if [ "$prev" = "-i" ] || [ "$prev" = "--in-interface" ]; then
            if [ "$prev2" = "!" ]; then
                neg_if=1
            else
                in_if="$tok"
            fi
        elif [ "$prev" = "-j" ] || [ "$prev" = "--jump" ]; then
            target="$tok"
        fi
        prev2="$prev"
        prev="$tok"
    done
    [ "$target" = "_NDM_IP_PUBLIC" ] || continue
    [ "$neg_if" = "0" ] || continue
    case "$in_if" in
        ""|lo|br[0-9]*|opkgtun*|t2s*|tun*|tap*|wg*|nwg*|awg*|sstp*|ovpn*) continue ;;
    esac
    case " $WAN_IFACES " in
        *" $in_if "*) ;;
        *) WAN_IFACES="${{WAN_IFACES:+$WAN_IFACES }}$in_if" ;;
    esac
done <<EOF
$NDM_RULES
EOF

[ -n "$WAN_IFACES" ] || not_ready "нет активного WAN-интерфейса: порт tcp/${{PORT}} открывать не на чем"

ok=1
for ifc in $WAN_IFACES; do
    if ! run -C _NDM_IP_PUBLIC -i "$ifc" -p tcp -m tcp --dport "$PORT" -m comment --comment "$CMT" -j ACCEPT; then
        run -I _NDM_IP_PUBLIC 1 -i "$ifc" -p tcp -m tcp --dport "$PORT" -m comment --comment "$CMT" -j ACCEPT || ok=0
    fi
done

if [ "$ok" != "1" ]; then
    logger -t awgm-tg-mtproto-wan "FAILED to apply WAN firewall rule for tcp/${{PORT}}" 2>/dev/null || true
    exit 1
fi
exit 0
"#
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl FileIdentity {
    #[cfg(unix)]
    fn from_metadata(meta: &fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self {
            dev: meta.dev(),
            ino: meta.ino(),
        }
    }

    #[cfg(not(unix))]
    fn from_metadata(_meta: &fs::Metadata) -> Self {
        Self {}
    }
}

struct OwnedHookSnapshot {
    content: String,
    port: Option<u16>,
    mode_ok: bool,
    identity: FileIdentity,
}

enum ExistingHookState {
    Absent,
    Owned(OwnedHookSnapshot),
}

enum ExpectedHookBeforeWrite<'a> {
    Absent,
    Owned {
        content: &'a str,
        identity: FileIdentity,
    },
}

struct FailedInstallContext<'a> {
    initial_dir_id: FileIdentity,
    hook_path: &'a Path,
    prev_hook: &'a ExistingHookState,
    rewrote_hook: bool,
    installed_content: &'a str,
    installed_id: FileIdentity,
    failed_port: u16,
    keep_wan_ifaces: Option<&'a BTreeSet<String>>,
}

/// Проверяет всю иерархию каталога `netfilter.d` на отсутствие символических ссылок,
/// `..` и не-каталогов. Возвращает `Ok(None)` при `NotFound`, `Ok(Some(FileIdentity))` при успехе.
fn check_netfilter_dir_path(dir: &Path) -> Result<Option<FileIdentity>, WanFirewallError> {
    if dir.as_os_str().is_empty() {
        return Err(WanFirewallError::InvalidNetfilterDir {
            path: String::new(),
            reason: "пустой путь каталога netfilter.d".to_owned(),
        });
    }

    let mut cur = PathBuf::new();
    let mut last_id = None;
    for comp in dir.components() {
        if matches!(comp, std::path::Component::ParentDir) {
            return Err(WanFirewallError::InvalidNetfilterDir {
                path: dir.display().to_string(),
                reason: "путь содержит недопустимый сегмент '..'".to_owned(),
            });
        }
        cur.push(comp);
        if matches!(
            comp,
            std::path::Component::RootDir | std::path::Component::Prefix(_)
        ) {
            continue;
        }
        let meta = match fs::symlink_metadata(&cur) {
            Ok(m) => m,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(err) => {
                return Err(WanFirewallError::InvalidNetfilterDir {
                    path: dir.display().to_string(),
                    reason: format!("проверка '{}': {err}", cur.display()),
                });
            }
        };
        if meta.file_type().is_symlink() {
            let reason = if cur == dir {
                "каталог является символической ссылкой".to_owned()
            } else {
                format!(
                    "родительский каталог '{}' является символической ссылкой",
                    cur.display()
                )
            };
            return Err(WanFirewallError::InvalidNetfilterDir {
                path: dir.display().to_string(),
                reason,
            });
        }
        if !meta.is_dir() {
            return Err(WanFirewallError::InvalidNetfilterDir {
                path: dir.display().to_string(),
                reason: format!("'{}' не является каталогом", cur.display()),
            });
        }
        last_id = Some(FileIdentity::from_metadata(&meta));
    }

    match last_id {
        Some(id) => Ok(Some(id)),
        None => Err(WanFirewallError::InvalidNetfilterDir {
            path: dir.display().to_string(),
            reason: "путь не указывает на каталог netfilter.d".to_owned(),
        }),
    }
}

/// Проверяет, что каталог `netfilter.d` и его родительская иерархия не подменены с момента проверки.
fn verify_netfilter_dir_unchanged(
    dir: &Path,
    expected_id: FileIdentity,
) -> Result<(), WanFirewallError> {
    match check_netfilter_dir_path(dir)? {
        Some(cur_id) if cur_id == expected_id => Ok(()),
        Some(_) => Err(WanFirewallError::OwnershipLost {
            path: dir.display().to_string(),
            reason: "каталог netfilter.d был подменён между проверкой и операцией".to_owned(),
        }),
        None => Err(WanFirewallError::OwnershipLost {
            path: dir.display().to_string(),
            reason: "каталог netfilter.d исчез между проверкой и операцией".to_owned(),
        }),
    }
}

/// Проверяет, что путь хука либо свободен, либо занят обычным файлом с маркерами владения модуля.
fn inspect_existing_hook(hook_path: &Path) -> Result<ExistingHookState, WanFirewallError> {
    let path_str = hook_path.display().to_string();
    let lmeta = match fs::symlink_metadata(hook_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(ExistingHookState::Absent),
        Err(err) => {
            return Err(WanFirewallError::HookIo {
                op: "lstat",
                path: path_str,
                reason: err.to_string(),
            });
        }
    };

    if lmeta.file_type().is_symlink() {
        return Err(WanFirewallError::ForeignHookPath {
            path: path_str,
            kind: "symlink",
        });
    }
    if lmeta.is_dir() {
        return Err(WanFirewallError::ForeignHookPath {
            path: path_str,
            kind: "directory",
        });
    }
    if !lmeta.file_type().is_file() {
        return Err(WanFirewallError::ForeignHookPath {
            path: path_str,
            kind: "non_regular",
        });
    }

    let file = fs::File::open(hook_path).map_err(|err| WanFirewallError::HookIo {
        op: "open",
        path: path_str.clone(),
        reason: err.to_string(),
    })?;
    let fmeta = file.metadata().map_err(|err| WanFirewallError::HookIo {
        op: "fstat",
        path: path_str.clone(),
        reason: err.to_string(),
    })?;
    let lid = FileIdentity::from_metadata(&lmeta);
    let fid = FileIdentity::from_metadata(&fmeta);
    if !fmeta.file_type().is_file() || lid != fid {
        return Err(WanFirewallError::ForeignHookPath {
            path: path_str,
            kind: "replaced_during_open",
        });
    }

    let mut raw = Vec::new();
    file.take(MAX_HOOK_READ_BYTES + 1)
        .read_to_end(&mut raw)
        .map_err(|err| WanFirewallError::HookIo {
            op: "read",
            path: path_str.clone(),
            reason: err.to_string(),
        })?;
    if raw.len() as u64 > MAX_HOOK_READ_BYTES {
        return Err(WanFirewallError::ForeignHookFile { path: path_str });
    }
    let Ok(content) = String::from_utf8(raw) else {
        return Err(WanFirewallError::ForeignHookFile { path: path_str });
    };
    if !is_owned_direct_wan_hook_content(&content) {
        return Err(WanFirewallError::ForeignHookFile { path: path_str });
    }

    let port = extract_port_from_owned_hook(&content);
    let mode_ok = is_mode_0755(&fmeta);
    Ok(ExistingHookState::Owned(OwnedHookSnapshot {
        content,
        port,
        mode_ok,
        identity: fid,
    }))
}

/// Проверяет, что текущее состояние хука по-прежнему совпадает со снимком до записи/отката.
fn verify_hook_before_write(
    hook_path: &Path,
    expected: &ExpectedHookBeforeWrite<'_>,
) -> Result<(), WanFirewallError> {
    let path_str = hook_path.display().to_string();
    match (expected, inspect_existing_hook(hook_path)?) {
        (ExpectedHookBeforeWrite::Absent, ExistingHookState::Absent) => Ok(()),
        (ExpectedHookBeforeWrite::Absent, ExistingHookState::Owned(_)) => {
            Err(WanFirewallError::OwnershipLost {
                path: path_str,
                reason: "по пути хука появился сторонний файл между проверкой и записью".to_owned(),
            })
        }
        (ExpectedHookBeforeWrite::Owned { .. }, ExistingHookState::Absent) => {
            Err(WanFirewallError::OwnershipLost {
                path: path_str,
                reason: "хук был удалён извне между проверкой и операцией".to_owned(),
            })
        }
        (
            ExpectedHookBeforeWrite::Owned { content, identity },
            ExistingHookState::Owned(cur),
        ) => {
            if cur.identity != *identity || cur.content != *content {
                return Err(WanFirewallError::OwnershipLost {
                    path: path_str,
                    reason: "хук был изменён или подменён между проверкой и операцией".to_owned(),
                });
            }
            Ok(())
        }
    }
}

/// Проверяет, что установленный хук по-прежнему принадлежит нам, имеет 0755 и не был подменён.
fn verify_hook_matches_installed(
    hook_path: &Path,
    expected_content: &str,
    expected_id: FileIdentity,
) -> Result<(), WanFirewallError> {
    let path_str = hook_path.display().to_string();
    match inspect_existing_hook(hook_path)? {
        ExistingHookState::Absent => Err(WanFirewallError::OwnershipLost {
            path: path_str,
            reason: "установленный хук исчез до завершения операции".to_owned(),
        }),
        ExistingHookState::Owned(cur) => {
            if cur.identity != expected_id || cur.content != expected_content || !cur.mode_ok {
                return Err(WanFirewallError::OwnershipLost {
                    path: path_str,
                    reason: "установленный хук был изменён или подменён между установкой и проверкой"
                        .to_owned(),
                });
            }
            Ok(())
        }
    }
}

/// Удаляет файл хука только после подтверждения неизменности каталога и владения.
fn remove_owned_hook_verified(
    layout: &WanFirewallLayout,
    expected_dir_id: FileIdentity,
    expected_installed: Option<(&str, FileIdentity)>,
) -> Result<bool, WanFirewallError> {
    let netfilter_dir = layout.netfilter_dir();
    let hook_path = layout.hook_path();
    verify_netfilter_dir_unchanged(netfilter_dir, expected_dir_id)?;

    match inspect_existing_hook(&hook_path)? {
        ExistingHookState::Absent => {
            if expected_installed.is_some() {
                return Err(WanFirewallError::OwnershipLost {
                    path: hook_path.display().to_string(),
                    reason: "установленный хук исчез между установкой и откатом".to_owned(),
                });
            }
            Ok(false)
        }
        ExistingHookState::Owned(cur) => {
            if let Some((exp_content, exp_id)) = expected_installed
                && (cur.identity != exp_id || cur.content != exp_content)
            {
                return Err(WanFirewallError::OwnershipLost {
                    path: hook_path.display().to_string(),
                    reason: "хук был изменён или подменён между установкой и откатом".to_owned(),
                });
            }
            verify_netfilter_dir_unchanged(netfilter_dir, expected_dir_id)?;
            match fs::remove_file(&hook_path) {
                Ok(()) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    if expected_installed.is_some() {
                        return Err(WanFirewallError::OwnershipLost {
                            path: hook_path.display().to_string(),
                            reason: "установленный хук исчез прямо перед удалением".to_owned(),
                        });
                    }
                    return Ok(false);
                }
                Err(err) => {
                    return Err(WanFirewallError::HookIo {
                        op: "remove",
                        path: hook_path.display().to_string(),
                        reason: err.to_string(),
                    });
                }
            }
            fsync_dir(netfilter_dir);
            Ok(true)
        }
    }
}

struct TempFileGuard {
    path: PathBuf,
    armed: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// Атомарно записывает хук в `netfilter_dir` через `create_new` + `fchmod 0755` + `sync_all` + `rename`
/// с повторной проверкой неизменности каталога и владения целевым файлом перед заменой.
fn write_hook_atomically(
    layout: &WanFirewallLayout,
    expected_dir_id: FileIdentity,
    content: &str,
    expected_existing: &ExpectedHookBeforeWrite<'_>,
) -> Result<FileIdentity, WanFirewallError> {
    let netfilter_dir = layout.netfilter_dir();
    let hook_path = layout.hook_path();
    let hook_name = layout.hook_name();

    verify_netfilter_dir_unchanged(netfilter_dir, expected_dir_id)?;
    verify_hook_before_write(&hook_path, expected_existing)?;

    let pid = std::process::id();
    let mut created = None;

    for _ in 0..64 {
        let seq = HOOK_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = netfilter_dir.join(format!(".{hook_name}.tmp.{pid}.{seq}"));
        match open_new_hook_temp(&tmp_path) {
            Ok(file) => {
                created = Some((tmp_path, file));
                break;
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(WanFirewallError::HookIo {
                    op: "create_temp",
                    path: tmp_path.display().to_string(),
                    reason: err.to_string(),
                });
            }
        }
    }

    let Some((tmp_path, mut file)) = created else {
        return Err(WanFirewallError::HookIo {
            op: "create_temp",
            path: netfilter_dir.display().to_string(),
            reason: "не удалось создать уникальный временный файл хука".to_owned(),
        });
    };

    let mut guard = TempFileGuard::new(tmp_path.clone());
    let tmp_str = tmp_path.display().to_string();

    file.write_all(content.as_bytes())
        .map_err(|err| WanFirewallError::HookIo {
            op: "write",
            path: tmp_str.clone(),
            reason: err.to_string(),
        })?;
    set_hook_file_mode(&file).map_err(|err| WanFirewallError::HookIo {
        op: "chmod",
        path: tmp_str.clone(),
        reason: err.to_string(),
    })?;
    file.sync_all().map_err(|err| WanFirewallError::HookIo {
        op: "sync",
        path: tmp_str.clone(),
        reason: err.to_string(),
    })?;
    let tmp_meta = file.metadata().map_err(|err| WanFirewallError::HookIo {
        op: "fstat",
        path: tmp_str.clone(),
        reason: err.to_string(),
    })?;
    let new_id = FileIdentity::from_metadata(&tmp_meta);
    drop(file);

    verify_netfilter_dir_unchanged(netfilter_dir, expected_dir_id)?;
    verify_hook_before_write(&hook_path, expected_existing)?;

    fs::rename(&tmp_path, &hook_path).map_err(|err| WanFirewallError::HookIo {
        op: "rename",
        path: hook_path.display().to_string(),
        reason: err.to_string(),
    })?;
    guard.disarm();
    fsync_dir(netfilter_dir);
    Ok(new_id)
}

/// Запускает `iptables` с приоритетом `-w 5`, затем `-w`, затем без `-w` (без shell-интерполяции).
fn run_iptables(
    runner: &dyn WanCommandRunner,
    iptables_bin: &Path,
    args: &[String],
) -> Result<String, String> {
    let mut w5 = Vec::with_capacity(args.len() + 2);
    w5.push("-w".to_owned());
    w5.push("5".to_owned());
    w5.extend_from_slice(args);
    match runner.run(&DirectCommand::new(iptables_bin, w5)) {
        Ok(out) if out.success => return Ok(out.stdout),
        Ok(out) => {
            let msg = format_failed_output(&out);
            if is_iptables_no_such_chain(&msg) {
                return Err(msg);
            }
        }
        Err(_) => {}
    }

    let mut w = Vec::with_capacity(args.len() + 1);
    w.push("-w".to_owned());
    w.extend_from_slice(args);
    match runner.run(&DirectCommand::new(iptables_bin, w)) {
        Ok(out) if out.success => return Ok(out.stdout),
        Ok(out) => {
            let msg = format_failed_output(&out);
            if is_iptables_no_such_chain(&msg) {
                return Err(msg);
            }
        }
        Err(_) => {}
    }

    match runner.run(&DirectCommand::new(iptables_bin, args.to_vec())) {
        Ok(out) if out.success => Ok(out.stdout),
        Ok(out) => Err(format_failed_output(&out)),
        Err(err) => Err(err),
    }
}

fn format_failed_output(out: &CommandOutput) -> String {
    let combined = out.combined_trimmed();
    if !combined.is_empty() {
        return combined;
    }
    match out.exit_code {
        Some(code) => format!("код выхода {code}"),
        None => "процесс завершён сигналом".to_owned(),
    }
}

fn combine_error_messages(first: Option<String>, second: Option<String>) -> Option<String> {
    match (first, second) {
        (None, None) => None,
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (Some(a), Some(b)) => Some(format!("{a}; {b}")),
    }
}

/// Разбирает строку `iptables -S` с учётом двойных кавычек (например, `--comment "..."`),
/// чтобы многословный чужой комментарий не совпал с точной меткой модуля.
fn split_iptables_fields(line: &str) -> Option<Vec<String>> {
    let mut fields = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut in_token = false;
    let mut escaped = false;

    for ch in line.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            in_token = true;
            continue;
        }
        if in_quotes {
            match ch {
                '\\' => escaped = true,
                '"' => in_quotes = false,
                _ => current.push(ch),
            }
            continue;
        }
        match ch {
            '"' => {
                in_quotes = true;
                in_token = true;
            }
            c if c.is_whitespace() => {
                if in_token {
                    fields.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            _ => {
                current.push(ch);
                in_token = true;
            }
        }
    }

    if in_quotes || escaped {
        return None;
    }
    if in_token {
        fields.push(current);
    }
    Some(fields)
}

fn rule_has_exact_comment(fields: &[String], label: &str) -> bool {
    fields
        .windows(2)
        .any(|w| w[0] == "--comment" && w[1] == label)
}

fn rule_is_valid_scoped_wan_keep(
    fields: &[String],
    keep_port: u16,
    keep_wan_ifaces: Option<&BTreeSet<String>>,
) -> bool {
    let mut proto_tcp = false;
    let mut dport_ok = false;
    let mut jump_accept = false;
    let mut in_if: Option<&str> = None;
    let mut disqualified = false;
    let mut i = 2usize;

    while i < fields.len() {
        let tok = fields[i].as_str();
        if tok == "!" {
            i += 1;
            continue;
        }
        let neg = i > 2 && fields[i - 1] == "!";
        match tok {
            "-p" | "--protocol" if i + 1 < fields.len() => {
                let val = fields[i + 1].to_ascii_lowercase();
                if neg || val != "tcp" {
                    disqualified = true;
                } else {
                    proto_tcp = true;
                }
                i += 1;
            }
            "--dport" if i + 1 < fields.len() => {
                if neg || fields[i + 1].parse::<u16>().ok() != Some(keep_port) {
                    disqualified = true;
                } else {
                    dport_ok = true;
                }
                i += 1;
            }
            "-j" | "--jump" if i + 1 < fields.len() => {
                if fields[i + 1] == "ACCEPT" {
                    jump_accept = true;
                } else {
                    disqualified = true;
                }
                i += 1;
            }
            "-s" | "--source" if i + 1 < fields.len() => {
                let val = fields[i + 1].to_ascii_lowercase();
                if neg || (val != "0.0.0.0/0" && val != "0.0.0.0/0.0.0.0") {
                    disqualified = true;
                }
                i += 1;
            }
            "-i" | "--in-interface" if i + 1 < fields.len() => {
                let val = fields[i + 1].as_str();
                if neg || val.contains('+') || !is_allowed_direct_wan_interface(val) {
                    disqualified = true;
                } else {
                    in_if = Some(val);
                }
                i += 1;
            }
            _ => {}
        }
        i += 1;
    }

    if disqualified || !proto_tcp || !dport_ok || !jump_accept {
        return false;
    }
    let Some(ifc) = in_if else {
        return false;
    };
    match keep_wan_ifaces {
        None => true,
        Some(allowed) => allowed.contains(ifc),
    }
}

#[cfg(unix)]
fn is_mode_0755(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    (meta.permissions().mode() & 0o7777) == 0o755
}

#[cfg(not(unix))]
fn is_mode_0755(_meta: &fs::Metadata) -> bool {
    true
}

#[cfg(unix)]
fn open_new_hook_temp(path: &Path) -> io::Result<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o755)
        .open(path)
}

#[cfg(not(unix))]
fn open_new_hook_temp(path: &Path) -> io::Result<fs::File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
}

#[cfg(unix)]
fn set_hook_file_mode(file: &fs::File) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    file.set_permissions(fs::Permissions::from_mode(0o755))
}

#[cfg(not(unix))]
fn set_hook_file_mode(_file: &fs::File) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn fsync_dir(dir: &Path) {
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
}

#[cfg(not(unix))]
fn fsync_dir(_dir: &Path) {}
