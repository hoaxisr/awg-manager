//! Правила каталога, которых не выражает serde.

use std::collections::BTreeSet;

use super::*;
use crate::fetch::{is_sha256, url_ok};
use crate::manifest::{engine_group_ok, page_addr, plain_path, text_ok, version_ok};

/// Длина `notes` на одном языке, в символах.
const NOTES_MAX: usize = 512;

impl Archive {
    /// Правила одного архива; `at` — где он в каталоге.
    fn check(&self, at: &str) -> Result<(), String> {
        if !(self.url.starts_with("https://") || self.url.starts_with("file:///")) {
            // Ссылка в текст не идёт: в ней бывает строка запроса.
            return Err(format!("{at}.url: нужен https:// или file:///"));
        }
        if !is_sha256(&self.sha256) {
            return Err(format!("{at}.sha256 = {:?}: нужно 64 символа [0-9a-f]", self.sha256));
        }
        if self.size == 0 {
            return Err(format!("{at}.size = 0: размер больше нуля"));
        }
        if self.unpacked_size == 0 {
            return Err(format!("{at}.unpackedSize = 0: размер больше нуля"));
        }
        let Some(l) = &self.light else { return Ok(()) };
        let at = format!("{at}.light");
        l.archive().check(&at)?;
        if l.unpacked_size >= self.unpacked_size {
            return Err(format!("{at}.unpackedSize = {}: нужно меньше, чем у полного", l.unpacked_size));
        }
        if l.reuse.is_empty() {
            return Err(format!("{at}.reuse: пусто"));
        }
        for (path, sum) in &l.reuse {
            if path.is_empty() || path.starts_with('/') || path.ends_with('/') || !plain_path(path) {
                return Err(format!("{at}.reuse: {path:?}: путь — относительный, без .."));
            }
            if !is_sha256(sum) {
                return Err(format!("{at}.reuse[{path:?}] = {sum:?}: нужно 64 символа [0-9a-f]"));
            }
        }
        Ok(())
    }
}

impl Entry {
    /// Правила самой записи: связи с другими — `Catalog::check`.
    pub fn check(&self) -> Result<(), String> {
        let at = format!("каталог: {}", self.name);
        for (field, v) in [("version", Some(&self.version)), ("core", self.core.as_ref())] {
            if let Some(v) = v.filter(|v| !version_ok(v)) {
                return Err(format!("{at}.{field} = {v:?}: не версия"));
            }
        }
        for r in &self.routes {
            page_addr(&self.name, r).map_err(|why| format!("{at}.routes = {r:?}: {why}"))?;
        }
        // Единственный текст каталога в несколько строк.
        let bad = |s: &str| !text_ok(&s.replace('\n', " "), NOTES_MAX);
        if self.notes.as_ref().is_some_and(|n| bad(&n.ru) || bad(&n.en)) {
            return Err(format!("{at}.notes: на каждом языке до {NOTES_MAX} символов, не пусто и без управляющих, кроме перевода строки"));
        }
        if let Some(g) = self.exclusive.as_ref().filter(|g| !engine_group_ok(g)) {
            return Err(format!("{at}.exclusive = {g:?}: группа — [a-z0-9-], до 64 символов"));
        }
        for (arch, a) in &self.archives {
            a.check(&format!("{at}.archives.{arch}"))?;
        }
        Ok(())
    }
}

impl Catalog {
    pub(super) fn check(&self) -> Result<(), String> {
        let mut seen = BTreeSet::new();
        for e in &self.modules {
            if e.name.is_third_party() {
                return Err(format!("каталог: modules.name = {:?}: имя стороннего модуля", e.name.as_str()));
            }
            if !seen.insert(e.name.as_str()) {
                return Err(format!("каталог: modules.name = {:?}: имя повторено", e.name.as_str()));
            }
        }
        for e in &self.modules {
            e.check()?;
            for r in &e.requires {
                if *r == e.name {
                    return Err(format!("каталог: {}.requires = {:?}: модуль не зависит от себя", e.name, r.as_str()));
                }
                if self.get(r.as_str()).is_none() {
                    return Err(format!("каталог: {}.requires = {:?}: модуля нет в каталоге", e.name, r.as_str()));
                }
            }
        }
        let mut seen = BTreeSet::new();
        for e in &self.external {
            let at = format!("каталог: {}", e.name);
            if !e.name.is_third_party() {
                return Err(format!("каталог: external.name = {:?}: нужно имя стороннего модуля (x-…)", e.name.as_str()));
            }
            if !seen.insert(e.name.as_str()) {
                return Err(format!("каталог: external.name = {:?}: имя повторено", e.name.as_str()));
            }
            if e.author.trim().is_empty() {
                return Err(format!("{at}.author: пусто"));
            }
            if e.archives.is_empty() {
                return Err(format!("{at}.archives: пусто"));
            }
            // `file:///` выпускное ядро отвергает при загрузке каталога, как у своих архивов.
            if let Some((arch, _)) = e.archives.iter().find(|(_, url)| !url_ok(url, true)) {
                // Ссылка в текст не идёт: в ней бывает строка запроса.
                return Err(format!("{at}.archives.{arch}: нужна ссылка https:// или file:///"));
            }
        }
        // Цикл: обход в глубину по `requires`, `path` — текущая цепочка.
        fn walk<'a>(c: &'a Catalog, n: &'a ModuleName, path: &mut Vec<&'a str>, done: &mut BTreeSet<&'a str>) -> Result<(), String> {
            if done.contains(n.as_str()) {
                return Ok(());
            }
            if let Some(i) = path.iter().position(|p| *p == n.as_str()) {
                let mut ring = path[i..].to_vec();
                ring.push(n.as_str());
                return Err(format!("каталог: requires: цикл {}", ring.join(" -> ")));
            }
            path.push(n.as_str());
            if let Some(e) = c.get(n.as_str()) {
                for d in &e.requires {
                    walk(c, d, path, done)?;
                }
            }
            path.pop();
            done.insert(n.as_str());
            Ok(())
        }
        let mut done = BTreeSet::new();
        for e in &self.modules {
            walk(self, &e.name, &mut Vec::new(), &mut done)?;
        }
        Ok(())
    }
}
