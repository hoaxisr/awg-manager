//! Источники пакетов в `/opt/etc/opkg.conf` и `/opt/etc/opkg/*.conf`.

/// Строка `src <имя> <адрес>` или `src/gz <имя> <адрес>`.
#[derive(Debug)]
pub struct Source {
    pub name: String,
    url: String,
    /// `src/gz`: список лежит сжатым.
    pub gzip: bool,
}

impl Source {
    /// `None` — строка не об источнике.
    pub fn parse(line: &str) -> Option<Source> {
        let mut words = line.split_whitespace();
        let gzip = match words.next()? {
            "src" => false,
            "src/gz" => true,
            _ => return None,
        };
        Some(Source { name: words.next()?.to_owned(), url: words.next()?.to_owned(), gzip })
    }

    /// Узел и путь без схемы и без `/` на конце; `None` — не http и не https. Фиды Entware и наш репозиторий
    /// прописаны через `http://` и отвечают по обеим схемам, а `awgm-fetch` ходит только по HTTPS.
    pub fn address(&self) -> Option<&str> {
        let rest = ["https://", "http://"].iter().find_map(|scheme| self.url.strip_prefix(scheme))?;
        Some(rest.trim_end_matches('/'))
    }
}
