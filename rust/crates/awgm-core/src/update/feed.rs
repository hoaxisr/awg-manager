//! Откуда берётся новая версия (B26, B27). Канал — это адрес источника `awgm` в `awgm.conf`, второй записи
//! нет: панель и `opkg upgrade` из консоли смотрят в один индекс.

use std::io::{self, ErrorKind};
use std::path::Path;

use awgm_proto::opkg::Source;
use awgm_proto::package;
use serde::{Deserialize, Serialize};

use crate::args::under;
use crate::log;
use crate::module::disk::ARCH;

const REPO_HOST: &str = "repo.hoaxisr.ru";
const OPKG_CONF: &str = "/opt/etc/opkg/awgm.conf";
/// Список пакетов источника, скачанный `opkg update`.
const OPKG_LIST: &str = "/opt/var/opkg-lists/awgm";

/// Каталог архитектуры в репозитории. Для сборки разработчика каталога там нет.
pub const fn repo_dir(arch: &str) -> &str {
    match arch.as_bytes() {
        b"mipsel" => "mipsel-k3.4",
        b"mips" => "mips-k3.4",
        b"aarch64" => "aarch64-k3.10",
        _ => arch,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Beta,
}

impl Channel {
    /// Канал сборки, когда `awgm.conf` нет: пакет ставили файлом.
    fn of_build(version: &str) -> Channel {
        if version.contains('~') { Channel::Beta } else { Channel::Stable }
    }

    /// Узел и путь.
    fn base(self) -> String {
        let dir = match self {
            Channel::Stable => "",
            Channel::Beta => "/beta",
        };
        format!("{REPO_HOST}{dir}/{}", repo_dir(ARCH))
    }

    /// Как пишет `scripts/install.sh`.
    fn conf_line(self) -> String {
        format!("src/gz {} http://{}\n", package::NAME, self.base())
    }
}

/// Источник `awgm` в `awgm.conf`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Feed {
    Ours(Channel),
    /// Свой адрес: узел и путь без схемы и без `/` на конце.
    Other(String),
    /// Файла или строки об `awgm` в нём нет.
    Absent,
}

impl Feed {
    /// `None` — свой адрес.
    pub fn channel(&self) -> Option<Channel> {
        match self {
            Feed::Ours(c) => Some(*c),
            Feed::Other(_) => None,
            Feed::Absent => Some(Channel::of_build(crate::VERSION)),
        }
    }

    /// Для строки журнала. Своего адреса в ней нет: в нём бывает пароль.
    pub fn shown(&self) -> &'static str {
        if self.channel().is_some() { REPO_HOST } else { "своём адресе" }
    }

    fn base(&self) -> String {
        match self {
            Feed::Ours(c) => c.base(),
            Feed::Other(base) => base.clone(),
            Feed::Absent => Channel::of_build(crate::VERSION).base(),
        }
    }

    /// Индекс — всегда по HTTPS: в нём сумма пакета.
    pub fn index_url(&self) -> String {
        self.file_url("Packages")
    }

    pub fn file_url(&self, name: &str) -> String {
        format!("https://{}/{name}", self.base())
    }
}

/// Адреса в тексте отказа нет: в своём бывает пароль. Блокирующее.
pub fn read(root: &Path) -> io::Result<Feed> {
    let text = match std::fs::read(under(root, OPKG_CONF)) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Feed::Absent),
        Err(e) => return Err(io::Error::new(e.kind(), format!("{OPKG_CONF}: {e}"))),
    };
    let text = String::from_utf8_lossy(&text);
    let Some(source) = text.lines().filter_map(Source::parse).find(|s| s.name == package::NAME) else { return Ok(Feed::Absent) };
    let Some(base) = source.address() else {
        return Err(io::Error::new(ErrorKind::InvalidData, format!("{OPKG_CONF}: адрес источника {} — не http и не https", package::NAME)));
    };
    let ours = [Channel::Stable, Channel::Beta].into_iter().find(|c| c.base() == base);
    Ok(ours.map_or_else(|| Feed::Other(base.to_owned()), Feed::Ours))
}

/// Записать канал; `false` — он уже действует: файл без нужды не заводится. Скачанный список прежнего адреса стирается первым: не
/// удалась запись — канал прежний, а список `opkg update` скачает снова. Блокирующее.
pub fn write(root: &Path, channel: Channel) -> io::Result<bool> {
    if read(root).is_ok_and(|f| f.channel() == Some(channel)) {
        return Ok(false);
    }
    match std::fs::remove_file(under(root, OPKG_LIST)) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(io::Error::new(e.kind(), format!("{OPKG_LIST}: {e}"))),
        _ => {}
    }
    let conf = under(root, OPKG_CONF);
    if let Some(dir) = conf.parent() {
        std::fs::create_dir_all(dir)?;
    }
    awgm_store::write_atomic(&conf, channel.conf_line().as_bytes(), |m| log::warn(m)).map_err(io::Error::other)?;
    Ok(true)
}

#[cfg(test)]
#[path = "feed_tests.rs"]
mod tests;
