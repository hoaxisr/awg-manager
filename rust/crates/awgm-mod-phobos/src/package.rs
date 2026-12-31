//! `awgm-fetch phobos-package` (B33–B37): два текста из пакета панели, отказ — ответом модуля.

use std::time::Duration;

use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::fetch::phobos::{CertRefusal, PhobosPackage, PhobosRequest, exit};
use awgm_proto::fetch::spawn::{Cut, Launch};
use awgm_proto::fetch::exit as common;
use awgm_proto::log;
use tokio::io::AsyncReadExt;
use tokio::process::Command;

use crate::engine::Engine;
use crate::install_link::InstallLink;

/// Общий срок скачивания пакета (B37).
const BOUND: Duration = Duration::from_secs(60);
/// Два текста по 64 КиБ в JSON.
const STDOUT_MAX: u64 = 1 << 20;

pub async fn fetch(engine: &Engine, link: InstallLink, pin: Option<String>) -> Result<PhobosPackage, Fail> {
    let InstallLink { host, port, token } = link;
    let program = engine.fetch.clone().ok_or_else(|| Fail::common(Code::Unavailable, "загрузчик awgm-fetch неизвестен"))?;
    log::info(format_args!("импорт по ссылке установки с {host}"));
    let request = PhobosRequest { host: host.clone(), port, token: token.clone(), pin };
    let mut input = serde_json::to_vec(&request).map_err(|e| Fail::common(Code::Internal, e.to_string()))?;
    input.push(b'\n');

    // Пакеты — по одному (B11); загрузку движка не ждут.
    let _one = engine.packages.lock().await;
    let mut cmd = Command::new(program);
    cmd.arg("phobos-package");
    // Без своей группы: SIGKILL группе модуля снимает и загрузчик.
    let launch = Launch { cmd, input, bound: BOUND, own_group: false, stderr_max: 4096 };
    let mut stderr = Vec::new();
    let done = launch
        .run(std::future::pending(), &mut stderr, |mut out| async move {
            let mut said = Vec::new();
            let _ = (&mut out).take(STDOUT_MAX).read_to_end(&mut said).await;
            let _ = tokio::io::copy(&mut out, &mut tokio::io::sink()).await;
            said
        })
        .await;
    // Токен в причине загрузчика не должен быть (MODULES.md §8); на случай дефекта — вырезается.
    let why = String::from_utf8_lossy(&stderr).replace(&token, "***");
    let done = done.map_err(|cut| {
        let why = match cut {
            Cut::Spawn(e) => format!("загрузчик не запустился: {e}"),
            Cut::Stopped | Cut::Timeout => "скачивание пакета не уложилось в срок".to_owned(),
        };
        log::warn(format_args!("пакет с {host} не получен: {why}"));
        unreachable_panel()
    })?;
    let ended = done.status.as_ref().ok().copied();
    let status = ended.and_then(|s| s.code()).and_then(|c| u8::try_from(c).ok());
    match status {
        Some(0) => serde_json::from_slice(&done.stdout).map_err(|_| invalid_package()),
        code => {
            log::warn(format_args!("пакет с {host} не получен, {}: {}", awgm_proto::exit::ended(ended), why.trim()));
            Err(refused(code, &host, port, &done.stdout))
        }
    }
}

/// Коды загрузчика (B36); при сертификате без причины в stdout — как прочее.
fn refused(code: Option<u8>, host: &str, port: u16, stdout: &[u8]) -> Fail {
    match code {
        Some(common::TLS) => match serde_json::from_slice::<CertRefusal>(stdout) {
            Ok(cert) => Fail::module(409, "phobos.cert_unverified", "сертификат панели не проверен")
                .with_details(serde_json::json!({"host": host, "port": port, "reason": cert.reason, "sha256": cert.sha256})),
            Err(_) => unreachable_panel(),
        },
        Some(common::ARCHIVE) => invalid_package(),
        Some(exit::INTERNAL) => Fail::module(400, "phobos.link_internal", "адрес панели внутренний"),
        Some(exit::SOCKS5) => crate::refusal::socks5(),
        Some(exit::GONE) => {
            Fail::module(410, "phobos.link_expired", "ссылка не найдена или истекла: она живёт 5 минут, создайте новую")
        }
        _ => unreachable_panel(),
    }
}

fn unreachable_panel() -> Fail {
    Fail::module(502, "phobos.panel_unreachable", "панель не ответила")
}

fn invalid_package() -> Fail {
    Fail::module(400, "phobos.package_invalid", "пакет панели не разобран или больше предела")
}

#[cfg(test)]
mod tests;
