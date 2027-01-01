//! Каталог выпуска (installer.md): какие модули есть, откуда их качать и чем проверять.
//! Разбирается строго: неизвестное поле — отказ, правила, которых не выражает serde,
//! проверяет `Catalog::parse`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::fetch::{is_sha256, url_ok};
use crate::manifest::{L10n, ShellSection, engine_group_ok, plain_path};
use crate::name::ModuleName;

/// Причина, с которой ядро без feature `dev` отвергает каталог; по ней его узнаёт `awgm-devkit up`.
pub const FILE_URL_DEV_ONLY: &str = "ссылка file:/// только в dev-сборке";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Catalog {
    pub version: String,
    pub modules: Vec<Entry>,
    /// Сторонние в нашем списке (B29): ядро только показывает, ставятся они по ссылке (`probe`).
    #[serde(default)]
    pub external: Vec<External>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct External {
    pub name: ModuleName,
    pub title: L10n,
    pub description: L10n,
    pub group: ShellSection,
    pub author: String,
    /// Архитектура → постоянная ссылка на последний выпуск автора.
    pub archives: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Entry {
    pub name: ModuleName,
    pub title: L10n,
    pub description: L10n,
    pub group: ShellSection,
    pub requires: Vec<ModuleName>,
    /// Группа движков (`exclusive.group` манифеста): в группе установлен один модуль (B5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive: Option<String>,
    /// Ключ — архитектура сборки модуля.
    pub archives: BTreeMap<String, Archive>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Archive {
    pub url: String,
    pub size: u64,
    pub unpacked_size: u64,
    pub sha256: String,
    /// Тот же архив без движка: для обновления, когда движок у стоящей версии тот же.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
}

/// Облегчённый архив: он и файлы `reuse` вместе — ровно полный. `unpacked_size` — без `reuse`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Light {
    pub url: String,
    pub size: u64,
    pub unpacked_size: u64,
    pub sha256: String,
    /// Путь пропущенного файла → его sha256.
    pub reuse: BTreeMap<String, String>,
}

impl Light {
    /// Чем качать: облегчённый архив как самостоятельный.
    pub fn archive(&self) -> Archive {
        Archive { url: self.url.clone(), size: self.size, unpacked_size: self.unpacked_size, sha256: self.sha256.clone(), light: None }
    }
}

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

impl Catalog {
    pub fn parse(bytes: &[u8]) -> Result<Catalog, String> {
        let c: Catalog = serde_json::from_slice(bytes).map_err(|e| format!("каталог: {e}"))?;
        c.check()?;
        Ok(c)
    }

    pub fn get(&self, name: &str) -> Option<&Entry> {
        self.modules.iter().find(|e| e.name.as_str() == name)
    }

    /// `names` и их зависимости без повторов, зависимости первыми. Имя вне каталога остаётся
    /// в списке как есть: решает вызывающий (`get` вернёт `None`).
    pub fn order(&self, names: &[ModuleName]) -> Vec<ModuleName> {
        fn visit(c: &Catalog, n: &ModuleName, out: &mut Vec<ModuleName>) {
            if out.contains(n) {
                return;
            }
            if let Some(e) = c.get(n.as_str()) {
                for d in &e.requires {
                    visit(c, d, out);
                }
            }
            out.push(n.clone());
        }
        let mut out = Vec::new();
        for n in names {
            visit(self, n, &mut out);
        }
        out
    }

    fn check(&self) -> Result<(), String> {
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
            if let Some(g) = e.exclusive.as_ref().filter(|g| !engine_group_ok(g)) {
                return Err(format!("каталог: {}.exclusive = {g:?}: группа — [a-z0-9-], до 64 символов", e.name));
            }
            for r in &e.requires {
                if *r == e.name {
                    return Err(format!("каталог: {}.requires = {:?}: модуль не зависит от себя", e.name, r.as_str()));
                }
                if self.get(r.as_str()).is_none() {
                    return Err(format!("каталог: {}.requires = {:?}: модуля нет в каталоге", e.name, r.as_str()));
                }
            }
            for (arch, a) in &e.archives {
                a.check(&format!("каталог: {}.archives.{arch}", e.name))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const H: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn sample() -> Value {
        let ar = |u: &str| json!({"url": u, "size": 1000, "unpackedSize": 4000, "sha256": H});
        json!({
            "version": "3.0.1",
            "modules": [
                {"name": "firc", "title": {"ru": "FIRC", "en": "FIRC"}, "description": {"ru": "р", "en": "d"},
                 "group": "rules", "requires": [], "exclusive": "routing",
                 "archives": {"mipsel": ar("https://h/firc-mipsel.tar.zst"), "mips": ar("https://h/firc-mips.tar.zst"),
                              "aarch64": ar("file:///opt/firc-aarch64.tar.zst")}},
                {"name": "ingress", "title": {"ru": "VLESS / REALITY", "en": "VLESS / REALITY"}, "description": {"ru": "р", "en": "d"},
                 "group": "servers", "requires": ["firc"],
                 "archives": {"mipsel": ar("https://h/ingress-mipsel.tar.zst")}}
            ]
        })
    }

    fn with(f: impl FnOnce(&mut Value)) -> Vec<u8> {
        let mut v = sample();
        f(&mut v);
        serde_json::to_vec(&v).unwrap()
    }

    fn n(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    // Мутация на правило: снять проверку → свой случай красный.
    #[test]
    fn catalog_parses_and_rejects() {
        let l = |ru: &str, en: &str| L10n { ru: ru.into(), en: en.into() };
        let ar = |u: &str| Archive { url: u.into(), size: 1000, unpacked_size: 4000, sha256: H.into(), light: None };
        let want = Catalog {
            version: "3.0.1".into(),
            external: vec![],
            modules: vec![
                Entry {
                    name: n("firc"),
                    title: l("FIRC", "FIRC"),
                    description: l("р", "d"),
                    group: ShellSection::Rules,
                    requires: vec![],
                    exclusive: Some("routing".into()),
                    archives: BTreeMap::from([
                        ("mipsel".into(), ar("https://h/firc-mipsel.tar.zst")),
                        ("mips".into(), ar("https://h/firc-mips.tar.zst")),
                        ("aarch64".into(), ar("file:///opt/firc-aarch64.tar.zst")),
                    ]),
                },
                Entry {
                    name: n("ingress"),
                    title: l("VLESS / REALITY", "VLESS / REALITY"),
                    description: l("р", "d"),
                    group: ShellSection::Servers,
                    requires: vec![n("firc")],
                    exclusive: None,
                    archives: BTreeMap::from([("mipsel".into(), ar("https://h/ingress-mipsel.tar.zst"))]),
                },
            ],
        };
        let got = Catalog::parse(&with(|_| {})).unwrap();
        assert_eq!(got, want);
        assert_eq!(got.get("ingress").unwrap().requires, vec![n("firc")]);
        assert!(got.get("nope").is_none());

        type Case = (&'static str, fn(&mut Value), &'static str);
        let cases: [Case; 15] = [
            ("повтор имени", |v| {
                v["modules"][1]["name"] = json!("firc");
                v["modules"][1]["requires"] = json!([]);
            }, "имя повторено"),
            ("63 символа", |v| v["modules"][0]["archives"]["mips"]["sha256"] = json!(&H[..63]),
                "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\""),
            ("SHA заглавными", |v| v["modules"][0]["archives"]["mips"]["sha256"] = json!(H.to_uppercase()), "ABCDEF"),
            ("http://", |v| v["modules"][0]["archives"]["mips"]["url"] = json!("http://h/a?key=secret"),
                "firc.archives.mips.url: нужен https:// или file:///"),
            ("зависимость от отсутствующего", |v| v["modules"][1]["requires"] = json!(["ghost"]),
                "\"ghost\": модуля нет в каталоге"),
            ("цикл", |v| v["modules"][0]["requires"] = json!(["ingress"]), "цикл firc -> ingress -> firc"),
            ("size 0", |v| v["modules"][0]["archives"]["mips"]["size"] = json!(0), "archives.mips.size"),
            ("unpackedSize 0", |v| v["modules"][0]["archives"]["mips"]["unpackedSize"] = json!(0), "archives.mips.unpackedSize"),
            ("лишнее поле у Entry", |v| v["modules"][0]["colour"] = json!("red"), "unknown field `colour`"),
            ("лишнее поле у Catalog", |v| v["colour"] = json!("red"), "unknown field `colour`"),
            ("лишнее поле у Archive", |v| v["modules"][0]["archives"]["mips"]["colour"] = json!("red"), "unknown field `colour`"),
            ("себя", |v| v["modules"][1]["requires"] = json!(["ingress"]), "ingress.requires = \"ingress\": модуль не зависит от себя"),
            ("без group", |v| drop(v["modules"][0].as_object_mut().unwrap().remove("group")), "missing field `group`"),
            ("группа движков", |v| v["modules"][0]["exclusive"] = json!("Routing"), "firc.exclusive = \"Routing\": группа"),
            ("пустой sha", |v| v["modules"][0]["archives"]["mips"]["sha256"] = json!(""), "archives.mips.sha256 = \"\""),
        ];
        for (what, f, want) in cases {
            let e = Catalog::parse(&with(f)).unwrap_err();
            assert!(e.contains(want), "{what}: {e}");
            assert!(!e.contains("secret"), "{what}: ссылка в тексте: {e}");
        }
        assert!(Catalog::parse(b"{").is_err());
    }

    // R152. Мутация на правило: снять проверку → свой случай красный.
    #[test]
    fn catalog_light_parses_and_rejects() {
        let light = |v: &mut Value| {
            v["modules"][0]["archives"]["mips"]["light"] =
                json!({"url": "https://h/l?key=secret", "size": 10, "unpackedSize": 3999, "sha256": H, "reuse": {"bin/shoes": H, "licenses/MIT.txt": H}});
        };
        let got = Catalog::parse(&with(light)).unwrap();
        let of = |arch: &str| got.get("firc").unwrap().archives[arch].light.clone();
        let reuse = BTreeMap::from([("bin/shoes".into(), H.into()), ("licenses/MIT.txt".into(), H.into())]);
        assert_eq!(of("mips"), Some(Light { url: "https://h/l?key=secret".into(), size: 10, unpacked_size: 3999, sha256: H.into(), reuse }));
        assert_eq!(of("mipsel"), None);
        // Без облегчённого каталог прежний: лишнего поля нет.
        assert!(!serde_json::to_string(&Catalog::parse(&with(|_| {})).unwrap()).unwrap().contains("light"));

        type Case = (&'static str, Box<dyn Fn(&mut Value)>, &'static str);
        let set = |key: &'static str, to: Value| -> Box<dyn Fn(&mut Value)> { Box::new(move |l| l[key] = to.clone()) };
        let path = |p: &'static str| -> Case { (p, set("reuse", json!({p: H})), "путь — относительный, без ..") };
        let cases: Vec<Case> = vec![
            ("ссылка", set("url", json!("http://h/l?key=secret")), "mips.light.url"),
            ("размер", set("size", json!(0)), "mips.light.size"),
            ("сумма", set("sha256", json!("ab")), "mips.light.sha256"),
            ("не меньше полного", set("unpackedSize", json!(4000)), "mips.light.unpackedSize = 4000"),
            ("пропускать нечего", set("reuse", json!({})), "mips.light.reuse: пусто"),
            ("сумма файла", set("reuse", json!({"bin/shoes": "ab"})), "reuse[\"bin/shoes\"] = \"ab\""),
            ("лишнее поле", set("light", json!(1)), "unknown field `light`"),
            path(""),
            path("/bin/shoes"),
            path("bin/"),
            path(".."),
            path("../bin/shoes"),
            path("bin/../../shoes"),
            path("bin//shoes"),
            path("./bin"),
        ];
        for (what, f, want) in cases {
            let e = Catalog::parse(&with(|v| {
                light(v);
                f(&mut v["modules"][0]["archives"]["mips"]["light"]);
            }))
            .unwrap_err();
            assert!(e.contains(want), "{what}: {e}");
            assert!(!e.contains("secret"), "{what}: ссылка в тексте: {e}");
        }
    }

    // Q14: имя стороннего модуля каталогу не принадлежит. Мутация: снять проверку → красный.
    #[test]
    fn catalog_rejects_third_party_name() {
        let e = Catalog::parse(&with(|v| {
            v["modules"][0]["name"] = json!("x-firc");
            v["modules"][1]["requires"] = json!([]);
        }))
        .unwrap_err();
        assert!(e.contains("\"x-firc\"") && e.contains("сторонн"), "{e}");
    }

    // Мутация: вернуть `names` → красный.
    #[test]
    fn catalog_order_dependencies_first() {
        let e = |name: &str, req: &[&str]| {
            json!({"name": name, "title": {"ru": "т", "en": "t"}, "description": {"ru": "р", "en": "d"},
                   "group": "system", "requires": req, "archives": {}})
        };
        let mut v = sample();
        v["modules"] = json!([e("aa", &["bb"]), e("bb", &["cc"]), e("cc", &[])]);
        let c = Catalog::parse(&serde_json::to_vec(&v).unwrap()).unwrap();
        assert_eq!(c.order(&[n("aa")]), vec![n("cc"), n("bb"), n("aa")]);
        assert_eq!(c.order(&[n("aa"), n("cc")]), vec![n("cc"), n("bb"), n("aa")]);
        assert_eq!(c.order(&[n("cc"), n("aa")]), vec![n("cc"), n("bb"), n("aa")]);
    }

    // B29: сторонние в нашем списке. Мутация на правило: снять проверку → свой случай красный.
    #[test]
    fn catalog_external_parses_and_rejects() {
        let ext = |v: &mut Value| {
            v["external"] = json!([{"name": "x-telegram", "title": {"ru": "Т", "en": "T"}, "description": {"ru": "р", "en": "d"},
                "group": "servers", "author": "Автор", "archives": {"mipsel": "https://h/x-mipsel.tar.zst", "mips": "file:///x.tar.zst"}}]);
        };
        // Без поля — пусто.
        assert_eq!(Catalog::parse(&with(|_| {})).unwrap().external, vec![]);
        let got = Catalog::parse(&with(ext)).unwrap();
        assert_eq!(got.external, vec![External {
            name: n("x-telegram"),
            title: L10n { ru: "Т".into(), en: "T".into() },
            description: L10n { ru: "р".into(), en: "d".into() },
            group: ShellSection::Servers,
            author: "Автор".into(),
            archives: BTreeMap::from([("mipsel".into(), "https://h/x-mipsel.tar.zst".into()), ("mips".into(), "file:///x.tar.zst".into())]),
        }]);

        type Case = (&'static str, fn(&mut Value), &'static str);
        let cases: [Case; 6] = [
            ("своё имя", |v| v["external"][0]["name"] = json!("telegram"), "\"telegram\": нужно имя стороннего"),
            ("повтор", |v| {
                let e = v["external"][0].clone();
                v["external"].as_array_mut().unwrap().push(e);
            }, "имя повторено"),
            ("автор пуст", |v| v["external"][0]["author"] = json!("  "), "x-telegram.author"),
            ("без архивов", |v| v["external"][0]["archives"] = json!({}), "x-telegram.archives: пусто"),
            ("ссылка", |v| v["external"][0]["archives"]["mips"] = json!("https://u:secret@h/a"), "x-telegram.archives.mips: "),
            ("лишнее поле", |v| v["external"][0]["sha256"] = json!(H), "unknown field `sha256`"),
        ];
        for (what, f, want) in cases {
            let e = Catalog::parse(&with(|v| {
                ext(v);
                f(v);
            }))
            .unwrap_err();
            assert!(e.contains(want), "{what}: {e}");
            assert!(!e.contains("secret"), "{what}: ссылка в тексте: {e}");
        }
    }
}

