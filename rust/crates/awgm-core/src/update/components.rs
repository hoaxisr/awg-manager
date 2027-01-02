//! Список компонентов с сервера (installer.md B18): файл рядом с индексом пакетов, тем же путём загрузок. Последний
//! полученный живёт в памяти ядра; на накопитель он не пишется. Новый не получен — остаётся прежний.

use std::sync::Arc;

use awgm_proto::catalog::{self, Archive, Catalog};
use awgm_proto::error::ErrorBody;
use awgm_proto::fetch::client::FetchClient;

use super::check::{CheckCode, get};
use super::feed::Feed;

/// Что известно о списке. Операция берёт его раз и работает с ним до конца: следующий список — уже другой `Arc`.
#[derive(Clone, Default)]
pub struct Listing {
    /// Пуст, пока не получен ни один.
    pub catalog: Arc<Catalog>,
    /// Когда получен `catalog`, Unix-секунды.
    pub at: Option<u64>,
    /// Почему не удался последний запрос.
    pub error: Option<ErrorBody>,
}

pub(super) async fn ask(client: &FetchClient, feed: &Feed) -> Result<Catalog, ErrorBody> {
    parse(get(client, &feed.file_url(catalog::FILE), CheckCode::BadCatalog, "списка компонентов").await?.as_bytes())
}

/// Ссылок в тексте отказа нет: в `https://` бывает строка запроса, а у `file:///` — имя модуля.
fn parse(bytes: &[u8]) -> Result<Catalog, ErrorBody> {
    let bad = |why: String| ErrorBody::new(CheckCode::BadCatalog, why);
    let c = Catalog::parse(bytes).map_err(bad)?;
    // Принять — значит объявить снятыми с выпуска все установленные.
    if c.modules.is_empty() {
        return Err(bad("каталог: список компонентов пуст".to_owned()));
    }
    if !cfg!(feature = "dev") {
        let local = |url: &String| url.starts_with("file:///");
        let urls = |a: &Archive| local(&a.url) || a.light.as_ref().is_some_and(|l| local(&l.url));
        let ours = c.modules.iter().find(|e| e.archives.values().any(urls)).map(|e| &e.name);
        if let Some(name) = ours.or_else(|| c.external.iter().find(|e| e.archives.values().any(local)).map(|e| &e.name)) {
            return Err(bad(format!("каталог: {name}: ссылка file:/// только в dev-сборке")));
        }
    }
    Ok(c)
}

/// Dev-сборка: файл под корнем системы вместо запроса — ядро из рабочего дерева ставит свои архивы без сети.
/// `None` — файла нет.
#[cfg(feature = "dev")]
pub(super) fn local(root: &std::path::Path) -> Option<Result<Catalog, ErrorBody>> {
    match std::fs::read(root.join(catalog::FILE)) {
        Ok(bytes) => Some(parse(&bytes)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some(Err(ErrorBody::new(CheckCode::BadCatalog, format!("{}: {e}", catalog::FILE)))),
    }
}

#[cfg(test)]
#[path = "components_tests.rs"]
pub(crate) mod tests;
