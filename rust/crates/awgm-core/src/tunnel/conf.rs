//! Тексты конфигурации AWG: `awg setconf` для kernel, `.conf` для импорта NDMS — и проверки записи, которых мутаторы
//! сделать не могут (версия прошивки, лимиты модуля ядра). Тело `wireguard asc` и строки маскировки — `awgm_proto::asc`.

pub mod read;

use std::net::{IpAddr, SocketAddr};

use awgm_proto::asc::{I_MAX, check_awg, i_bytes, split_tags, write_awg};

use super::record::{self, Backend, Tunnel};
use crate::ndms::firmware::Release;

/// Почему nativewg нельзя на этой прошивке.
pub(in crate::tunnel) const NEEDS_ASC3: &str = "nativewg — только на KeeneticOS 5.02.A.11 и новее (ASC 3.x)";

/// IPv6-endpoint NDMS в импорте отвергает целиком: такой адрес выставит старт.
pub const NDMS_ENDPOINT_PLACEHOLDER: &str = "127.0.0.1:1";

/// Текст для `awg setconf`/`syncconf`: без `Address`/`DNS`/`MTU` (их ставит NDMS) и без
/// `ListenPort`; endpoint — только адрес из аргумента, имя хоста в ядро не идёт.
///
/// Годен для свежего устройства (холодный старт: сначала `del`+`add`, задача 12/B6) или
/// для сверки с устройством той же записи. Атрибуты, уже стоящие на устройстве, текст
/// снять не может: незаданные I1–I5, S3/S4 и параметры 3.x просто не пишутся (#1210).
pub fn setconf(t: &Tunnel, endpoint: Option<SocketAddr>) -> String {
    let i = t.interface();
    let mut b = format!("[Interface]\nPrivateKey = {}\n", i.private_key);
    write_awg(&mut b, &i.awg, |v| v.to_owned());
    // Диапазон keepalive модуль 3.x понимает — уходит как есть.
    let keepalive = t.peer().persistent_keepalive.as_deref().unwrap_or("0");
    write_peer(&mut b, t, endpoint, keepalive);
    b
}

/// Keepalive, который принимает NDMS: от диапазона — нижняя граница.
pub(in crate::tunnel) fn keepalive_floor(k: &str) -> &str {
    k.split_once('-').map_or(k, |(lo, _)| lo)
}

/// `.conf` для импорта NDMS. Разрезка тегов и нижняя граница keepalive — только здесь:
/// запись остаётся как есть, выгрузка отдаёт то, что дал пользователь.
pub fn import(t: &Tunnel, endpoint: SocketAddr) -> String {
    let i = t.interface();
    let mut b = format!("[Interface]\nPrivateKey = {}\n", i.private_key);
    // Без `DNS`: импорт поставил бы серверы имён мимо `dns_set` — их ставит старт и снимает
    // стоп (ревью N10), у выключенной записи их быть не должно.
    b += &format!("Address = {}\nMTU = {}\n", split_addresses(t).0.join(", "), i.mtu);
    write_awg(&mut b, &i.awg, split_tags);
    // Диапазон строгий парсер NDMS отвергает вместе с файлом; нижняя граница ≥ 1 (record).
    // Без ключа NDMS ставит 15 (стенд 5.02.C.2) — выключенный пишем явным 0.
    let keepalive = t.peer().persistent_keepalive.as_deref().map_or("0", keepalive_floor);
    write_peer(&mut b, t, Some(endpoint), keepalive);
    b
}

/// Адреса, которые держит запись прошивки — первый IPv4 и первый IPv6, — и остальные (R149).
pub fn split_addresses(t: &Tunnel) -> (Vec<&str>, Vec<&str>) {
    let mut seen = [false; 2];
    t.interface().addresses.iter().map(String::as_str).partition(|a| !std::mem::replace(&mut seen[usize::from(a.contains(':'))], true))
}

/// `.conf` для пользователя: запись дословно, как её дали. Внутри закрытые ключи — отдаётся только
/// отдельной ручкой.
pub fn export(t: &Tunnel) -> String {
    let i = t.interface();
    let mut b = format!("[Interface]\nPrivateKey = {}\nAddress = {}\n", i.private_key, i.addresses.join(", "));
    if !i.dns.is_empty() {
        b += &format!("DNS = {}\n", i.dns.iter().map(IpAddr::to_string).collect::<Vec<_>>().join(", "));
    }
    b += &format!("MTU = {}\n", i.mtu);
    write_awg(&mut b, &i.awg, |v| v.to_owned());
    // Выключенный — явным 0: без строки чужая программа поставила бы своё.
    write_peer(&mut b, t, Some(&t.peer().endpoint), t.peer().persistent_keepalive.as_deref().unwrap_or("0"));
    b
}

/// Проверки записи, какой она станет: зовёт супервизор внутри мутатора `store.update`
/// после `record::create`/`record::edit` — проверяется ровно ложащаяся на диск запись.
/// Функция чистая; версию прошивки супервизор берёт до правки (мутаторы `record` её не
/// знают).
pub fn check(t: &Tunnel, release: Option<&Release>) -> Result<(), String> {
    if t.backend() == Backend::NativeWg && !release.is_some_and(Release::supports_nativewg) {
        return Err(format!("{NEEDS_ASC3}; выберите kernel"));
    }
    check_values(t)
}

/// То же без версии прошивки: туннель из резервной копии сохраняется и там, где не запустится (backup B15).
pub fn check_values(t: &Tunnel) -> Result<(), String> {
    let p = &t.interface().awg;
    let n = i_bytes(p);
    if t.backend() == Backend::Kernel && n > I_MAX {
        return Err(format!("I1–I5: {n} байт, больше {I_MAX} — модуль ядра не прочитает интерфейс (буфер netlink 4096)"));
    }
    check_awg(p)?;
    if t.peer().persistent_keepalive.as_deref().is_some_and(|k| !record::is_keepalive(k)) {
        return Err("PersistentKeepalive: число 1…65535 или диапазон min-max".to_owned());
    }
    Ok(())
}

fn write_peer(b: &mut String, t: &Tunnel, endpoint: Option<impl std::fmt::Display>, keepalive: &str) {
    let p = t.peer();
    awgm_proto::asc::write_peer(b, &p.public_key, p.preshared_key.as_deref(), &p.allowed_ips, endpoint, keepalive);
}

#[cfg(test)]
mod tests;
