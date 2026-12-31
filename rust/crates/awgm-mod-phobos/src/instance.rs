//! Текст `.conf` с `[instance]` (B13, B16–B24): параметры движка и текст без `[instance]` для ядра.

use awgm_proto::fail::Fail;

use crate::data::Params;
use crate::{params, refusal};

/// Предел текста (B13).
pub const TEXT_MAX: usize = 64 * 1024;
/// Незнакомое имя длиннее не повторяется (B23).
const UNKNOWN_MAX: usize = 40;

/// Ключи AmneziaWG: это не PhobosWG (B24).
const AWG: [&str; 16] = ["jc", "jmin", "jmax", "s1", "s2", "s3", "s4", "h1", "h2", "h3", "h4", "i1", "i2", "i3", "i4", "i5"];

/// Поля, которые панель дополняет `= none` («не задано», B22). `masking` тут нет: у него это режим.
const PADDED: [&str; 12] = [
    "address", "mtu", "dns", "presharedkey", "allowedips", "persistentkeepalive", "endpoint", "source-if", "source-lport",
    "idle-timeout", "max-dummy", "verbose",
];
/// Обязательные: `none` у них — отказ (B22).
const REQUIRED: [&str; 4] = ["privatekey", "publickey", "target", "key"];

/// Без `Debug`: в нём ключи.
pub struct Parsed {
    pub params: Params,
    /// `source-lport` из текста.
    pub relay_port: Option<u16>,
    /// `[Interface]` и `[Peer]` с `Endpoint = <target>` — для `conf` ядра (B26).
    pub conf: String,
    /// Имена незнакомых ключей `[instance]` (B23).
    pub ignored: Vec<String>,
    /// `MTU` текста, сниженный в `conf` из-за STUN.
    pub lowered_mtu: Option<u16>,
}

#[derive(Clone, Copy, PartialEq)]
enum Section {
    Skipped,
    Interface,
    Peer,
    Instance,
}

/// Перевод строки `\r\n` — тоже перевод строки; прочие управляющие символы — отказ (B13).
fn checked(text: &str) -> Result<String, Fail> {
    if text.len() > TEXT_MAX {
        return Err(refusal::config("text", "текст длиннее 64 КиБ"));
    }
    let text = text.strip_prefix('\u{feff}').unwrap_or(text).replace("\r\n", "\n");
    if text.chars().any(|c| c.is_control() && c != '\n' && c != '\t') {
        return Err(refusal::config("text", "в тексте управляющие символы"));
    }
    Ok(text)
}

pub fn parse(text: &str) -> Result<Parsed, Fail> {
    let text = checked(text)?;
    let capped = format!("MTU = {}", params::STUN_MTU);
    let mut section = Section::Skipped;
    // Сколько было `[Interface]`, `[Peer]`, `[instance]`.
    let mut seen = [0u32; 3];
    let mut socks5 = false;
    let (mut interface, mut peer) = (Vec::new(), Vec::new());
    let mut instance: Vec<(String, &str)> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        // Комментарий — только строка с `#` в начале: `#` внутри значения — часть ключа (B18).
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            let header = line.split('#').next().unwrap_or_default().trim();
            let is = |name: &str| header.eq_ignore_ascii_case(name);
            socks5 |= is("[socks5]");
            section = if is("[interface]") {
                Section::Interface
            } else if is("[peer]") {
                Section::Peer
            } else if is("[instance]") {
                Section::Instance
            } else {
                Section::Skipped
            };
            match section {
                Section::Interface => seen[0] += 1,
                Section::Peer => seen[1] += 1,
                Section::Instance => seen[2] += 1,
                Section::Skipped => {}
            }
            continue;
        }
        let Some((name, value)) = line.split_once('=') else { continue };
        let (name, value) = (name.trim().to_ascii_lowercase(), value.trim());
        if section == Section::Skipped {
            continue;
        }
        if value.eq_ignore_ascii_case("none") {
            if REQUIRED.contains(&name.as_str()) {
                return Err(refusal::config(field(&name), "не задано обязательное поле"));
            }
            if PADDED.contains(&name.as_str()) {
                continue;
            }
        }
        match section {
            Section::Interface if AWG.contains(&name.as_str()) => {
                return Err(refusal::config("Interface", "это конфигурация AmneziaWG, а не PhobosWG"));
            }
            Section::Interface => interface.push(line),
            // `Endpoint` из текста не берётся: у пира он — реле.
            Section::Peer if name == "endpoint" => {}
            Section::Peer => peer.push(line),
            Section::Instance => instance.push((name, value)),
            Section::Skipped => {}
        }
    }
    // Режим — раньше счёта секций: у SOCKS5 нет ни `[Interface]`, ни `[Peer]` (B16).
    let mode = instance.iter().rev().find(|(n, _)| n == "mode").map(|(_, v)| *v);
    if socks5 || mode.is_some_and(|m| m.eq_ignore_ascii_case("socks5")) {
        return Err(refusal::socks5());
    }
    if mode.is_some_and(|m| !m.eq_ignore_ascii_case("wireguard") && !m.eq_ignore_ascii_case("wg")) {
        return Err(refusal::config("mode", "неизвестный режим"));
    }
    if let Some((_, name)) = seen.iter().zip(["Interface", "Peer", "instance"]).find(|(n, _)| **n != 1) {
        return Err(refusal::config(name, "нужна ровно одна секция [Interface], [Peer] и [instance]"));
    }
    let Instance { params, relay_port, target, ignored } = read(&instance)?;
    let mut lowered_mtu = None;
    // Не заданный MTU ядро ставит 1280 — до предела он не достаёт.
    for line in &mut interface {
        if let Some(was) = mtu(line).filter(|m| params::over_stun(params.masking, *m)) {
            (*line, lowered_mtu) = (capped.as_str(), Some(was));
        }
    }
    let conf = format!("[Interface]\n{}\n[Peer]\nEndpoint = {target}\n{}\n", interface.join("\n"), peer.join("\n"));
    Ok(Parsed { params, relay_port, conf, ignored, lowered_mtu })
}

/// Число строки `MTU = …`; читается как у ядра: `#` — комментарий до конца строки.
fn mtu(line: &str) -> Option<u16> {
    let (name, value) = line.split('#').next()?.split_once('=')?;
    name.trim().eq_ignore_ascii_case("mtu").then(|| value.trim().parse().ok())?
}

/// Имя поля в отказе — как в тексте автора.
fn field(name: &str) -> &str {
    match name {
        "privatekey" => "PrivateKey",
        "publickey" => "PublicKey",
        other => other,
    }
}

struct Instance<'a> {
    params: Params,
    relay_port: Option<u16>,
    target: &'a str,
    ignored: Vec<String>,
}

fn read<'a>(lines: &[(String, &'a str)]) -> Result<Instance<'a>, Fail> {
    let bad = |name: &str| refusal::config(name, "негодное значение поля [instance]");
    let mut p = Params {
        key: String::new(),
        masking: None,
        idle_timeout: None,
        in_timeout: None,
        max_dummy: None,
        obfuscate_bytes: None,
        media_pt: None,
        media_ssrc: None,
        media_clock: None,
    };
    let (mut relay_port, mut target, mut ignored) = (None, None, Vec::new());
    for (name, value) in lines {
        let number = || params::number(name, value).ok_or_else(|| bad(name));
        // Пределы `number` укладываются в тип поля.
        let short = || number().map(|n| n as u16);
        match name.as_str() {
            "key" => p.key = params::key(value).ok_or_else(|| bad(name))?.to_owned(),
            "target" => target = Some(params::target(value).ok_or_else(|| bad(name))?),
            "masking" => p.masking = Some(params::masking(value).ok_or_else(|| bad(name))?),
            "source-lport" => relay_port = Some(short()?),
            "idle-timeout" => p.idle_timeout = Some(number()?),
            "in-timeout" => p.in_timeout = Some(number()?),
            "max-dummy" => p.max_dummy = Some(short()?),
            "obfuscate-bytes" => p.obfuscate_bytes = Some(short()?),
            "media-pt" => p.media_pt = Some(number()? as u8),
            "media-ssrc" => p.media_ssrc = Some(number()?),
            "media-clock" => p.media_clock = Some(short()?),
            "mode" | "source-if" | "verbose" | "role" => {}
            _ if name.len() <= UNKNOWN_MAX && !ignored.contains(name) => ignored.push(name.clone()),
            _ => {}
        }
    }
    if p.key.is_empty() {
        return Err(bad("key"));
    }
    let target = target.ok_or_else(|| bad("target"))?;
    Ok(Instance { params: p, relay_port, target, ignored })
}

#[cfg(test)]
pub(crate) mod tests;
