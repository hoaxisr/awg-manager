//! Конфиг движка (B41–B43): одна секция, только ключи, которые модуль пишет сам. Среди ключей движка есть
//! `config`, `socks5-*` и `static-bindings`, поэтому присланное сюда как есть не попадает.

use std::fmt::{Display, Write};
use std::net::SocketAddr;

use crate::data::Params;
use crate::params;

/// Срок ожидания ответа сервера, если его не задали: такой панель автора пишет роутерам (Q3).
const IN_TIMEOUT: u32 = 12;

/// `target` — адрес, а не имя: с именем движок сменил бы его сам и ушёл туда, куда маршрута нет. Негодное
/// значение — причина отказа: файл данных могли править руками.
pub fn render(p: &Params, relay_port: u16, target: SocketAddr) -> Result<String, &'static str> {
    let key = params::key(&p.key).ok_or("ключ в файле данных негоден: задайте его заново")?;
    // Без `verbose = INFO` движок не напечатает строку готовности (B44); `threads` — Q2.
    let mut text = format!(
        "[main]\nsource-if = 127.0.0.1\nsource-lport = {relay_port}\ntarget = {target}\nverbose = INFO\nthreads = 2\nkey = {key}\n"
    );
    line(&mut text, "masking", p.masking.map(|m| m.as_str()));
    line(&mut text, "idle-timeout", p.idle_timeout);
    line(&mut text, "in-timeout", Some(p.in_timeout.unwrap_or(IN_TIMEOUT)));
    line(&mut text, "max-dummy", p.max_dummy);
    // Ниже `masking`: `MEDIA` подставляет 16, только если число ещё не задано.
    line(&mut text, "obfuscate-bytes", p.obfuscate_bytes);
    line(&mut text, "media-pt", p.media_pt);
    line(&mut text, "media-ssrc", p.media_ssrc);
    line(&mut text, "media-clock", p.media_clock);
    Ok(text)
}

fn line(text: &mut String, name: &str, value: Option<impl Display>) {
    if let Some(value) = value {
        let _ = writeln!(text, "{name} = {value}");
    }
}

#[cfg(test)]
mod tests;
