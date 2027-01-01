//! Источник `awgm` в `awgm.conf`.

use super::*;
use crate::testutil::TmpDir;

const CONF: &str = "opt/etc/opkg/awgm.conf";
const LIST: &str = "opt/var/opkg-lists/awgm";

fn read_of(conf: &str) -> io::Result<Feed> {
    let d = TmpDir::new("feed");
    d.file(CONF, conf);
    read(&d)
}

// B27. Мутации: сравнивать адрес, не снимая `/`; брать первую строку, чья бы ни была → красный.
#[test]
fn our_addresses_are_channels() {
    let dir = repo_dir(ARCH);
    for (path, channel) in [("", Channel::Stable), ("/beta", Channel::Beta)] {
        for line in [
            format!("src/gz awgm http://repo.hoaxisr.ru{path}/{dir}"),
            format!("src awgm https://repo.hoaxisr.ru{path}/{dir}/"),
            format!("# наш\r\nsrc/gz other http://h/x\r\n  src/gz\tawgm  http://repo.hoaxisr.ru{path}/{dir}/\r\nsrc awgm http://h/y\r\n"),
        ] {
            let feed = read_of(&line).unwrap();
            assert_eq!((&feed, feed.channel()), (&Feed::Ours(channel), Some(channel)), "{line}");
            assert_eq!(feed.shown(), "repo.hoaxisr.ru");
            assert_eq!(feed.index_url(), format!("https://repo.hoaxisr.ru{path}/{dir}/Packages"));
        }
    }
}

// Свой адрес — не канал, но проверяется он же. Мутация: чужой путь на нашем узле считать каналом → красный.
#[test]
fn own_address_is_used_as_is() {
    for (url, index) in [
        ("http://repo.hoaxisr.ru/test/mipsel-k3.4", "https://repo.hoaxisr.ru/test/mipsel-k3.4/Packages"),
        ("https://192.168.1.10:8443/awgm/", "https://192.168.1.10:8443/awgm/Packages"),
    ] {
        let feed = read_of(&format!("src/gz awgm {url}\n")).unwrap();
        assert_eq!((feed.channel(), feed.index_url()), (None, index.to_owned()));
        assert!(!index.contains(feed.shown()), "{}", feed.shown());
    }
}

// Мутация: негодную схему принять за отсутствие строки → красный.
#[test]
fn unusable_conf_is_an_error_without_the_address() {
    let e = read_of("src/gz awgm ftp://user:SECRET@h/x\n").unwrap_err().to_string();
    assert!(e.contains(OPKG_CONF) && !e.contains("SECRET"), "{e}");
    let d = TmpDir::new("feed");
    std::fs::create_dir_all(d.join(CONF)).unwrap();
    assert!(read(&d).unwrap_err().to_string().contains(OPKG_CONF));
}

// Мутация: `of_build` не смотрит на `~` → красный.
#[test]
fn channel_of_build_without_conf() {
    let d = TmpDir::new("feed");
    assert_eq!(read(&d).unwrap(), Feed::Absent);
    assert_eq!(read_of("src/gz other http://h/x\n").unwrap(), Feed::Absent);
    let of = ["3.0.0~beta3", "3.0.0", "3.0.1+r2"].map(Channel::of_build);
    assert_eq!(of, [Channel::Beta, Channel::Stable, Channel::Stable]);
    let own = Channel::of_build(crate::VERSION);
    assert_eq!((Feed::Absent.channel(), Feed::Absent.index_url()), (Some(own), Feed::Ours(own).index_url()));
}

// Мутации: список не стёрт; файл дописан, а не заменён; каталога нет — отказ; тот же канал пишется снова; канал сборки
// пишется, хотя файла нет → красный.
#[test]
fn write_replaces_conf_and_drops_the_list() {
    let d = TmpDir::new("feed");
    let own = Channel::of_build(crate::VERSION);
    let other = if own == Channel::Beta { Channel::Stable } else { Channel::Beta };
    assert!(!write(&d, own).unwrap() && !d.join("opt").exists());
    for (channel, changed) in [(other, true), (own, true), (own, false)] {
        d.file(LIST, "Package: awgm\n");
        assert_eq!(write(&d, channel).unwrap(), changed);
        assert_eq!(std::fs::read_to_string(d.join(CONF)).unwrap(), channel.conf_line());
        assert_eq!(d.join(LIST).exists(), !changed);
        assert_eq!(read(&d).unwrap(), Feed::Ours(channel));
    }
    d.file(CONF, "src/gz awgm ftp://h/x\n");
    assert!(write(&d, Channel::Beta).unwrap());
}

// Список стереть нельзя — канал прежний: иначе opkg поставил бы версию прежнего адреса. Мутация: сначала
// запись → красный.
#[test]
fn write_keeps_conf_when_the_list_stays() {
    let d = TmpDir::new("feed");
    d.file(CONF, Channel::Beta.conf_line());
    d.file(&format!("{LIST}/x"), "");
    assert!(write(&d, Channel::Stable).unwrap_err().to_string().contains(OPKG_LIST));
    assert_eq!(read(&d).unwrap(), Feed::Ours(Channel::Beta));
}

/// Значение `имя="…"` в скрипте.
fn var<'a>(script: &'a str, name: &str) -> &'a str {
    let (_, rest) = script.split_once(&format!("\n{name}=\"")).unwrap_or_else(|| panic!("{name}"));
    rest.split_once('"').unwrap().0
}

// Строку и пути пишут двое: ядро и установщик. Мутация: другой каталог, схема или вид строки → красный.
#[test]
fn conf_matches_the_installer_script() {
    let sh = include_str!("../../../../../scripts/install.sh");
    let pkg = var(sh, "PKG");
    let line = var(sh, "    REPO_LINE").replace("$PKG", pkg).replace("${ENTWARE_REPO}", var(sh, "ENTWARE_REPO"));
    assert_eq!(line.replace("${REPO_ARCH}", repo_dir(ARCH)) + "\n", Channel::Beta.conf_line());
    assert_eq!(var(sh, "OPKG_CONF").replace("$PKG", pkg), OPKG_CONF);
    assert!(sh.contains(&format!("rm -f \"{}\"", OPKG_LIST.replace("awgm", "$PKG"))));
    // Архитектуры opkg в скрипте — без `k` перед версией ядра.
    let known = ["mipsel", "mips", "aarch64"].map(|a| repo_dir(a).replace("-k", "-"));
    assert!(sh.contains(&format!("{}) ;;", known.join("|"))), "{known:?}");
}
