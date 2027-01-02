//! Облегчённый архив (R152): движок у стоящей версии тот же — качается только остальное.

use super::*;
use sha2::{Digest, Sha256};
use std::os::unix::fs::MetadataExt;

const LICENSE: &[u8] = b"MIT";
/// Размер полного архива; облегчённого — 7, распакованного из него — 9.
const FULL: u64 = 1000;

fn engine() -> Vec<u8> {
    std::fs::read("/bin/true").unwrap()
}

/// Сколько занимает то, чего в облегчённом архиве нет.
fn reused() -> u64 {
    (engine().len() + LICENSE.len()) as u64
}

/// Распакованный `bb`: больше всего, что в прежней `aa` сверх движка.
const BB: u64 = 5000;

/// `aa` с движком и облегчённым архивом, `bb` с нуждой в `aa`.
fn light_catalog() -> Catalog {
    let mut c = catalog_of(&[("aa", disk::ARCH, &[]), ("bb", disk::ARCH, &["aa"])]);
    let sum = |b: &[u8]| Sha256::digest(b).iter().map(|b| format!("{b:02x}")).collect::<String>();
    c.modules[1].archives.get_mut(disk::ARCH).unwrap().unpacked_size = BB;
    let a = c.modules[0].archives.get_mut(disk::ARCH).unwrap();
    (a.size, a.unpacked_size) = (FULL, 9 + reused());
    a.light = Some(awgm_proto::catalog::Light {
        url: "https://h/light".into(),
        size: 7,
        unpacked_size: 9,
        sha256: "1".repeat(64),
        reuse: [("bin/engine".to_owned(), sum(&engine())), ("licenses/MIT.txt".to_owned(), sum(LICENSE))].into(),
    });
    Catalog::parse(&serde_json::to_vec(&c).unwrap()).unwrap()
}

fn with_engine(m: &mut Manifest) {
    m.executors = serde_json::from_value(json!([{"name": "engine", "path": "bin/engine"}])).unwrap();
}

fn put_engine(dir: &Path) {
    for (f, b) in [("bin/engine", &engine()[..]), ("licenses/MIT.txt", LICENSE)] {
        std::fs::create_dir_all(dir.join(f).parent().unwrap()).unwrap();
        std::fs::write(dir.join(f), b).unwrap();
        std::fs::set_permissions(dir.join(f), std::fs::Permissions::from_mode(0o644)).unwrap();
    }
}

/// Помощник: что распаковать, решает ссылка запроса.
const BY_URL: &str = r#"src=$n; case $req in *h/light*) src=light ;; esac
cp -r "$D/tree/$src" "$dir"
echo "done 0000000000000000000000000000000000000000000000000000000000000000 7 9"
"#;

/// Стоит `aa` версии `v`, в `<d>/tree` — содержимое обоих архивов новой.
async fn lx(v: &'static str, body: &str) -> Ix {
    let x = ix_of(light_catalog(), launch, |d| {
        tree(d, "aa", with_engine);
        put_engine(&d.join("tree/aa"));
        tree(d, "light", |m| {
            with_engine(m);
            m.name = name("aa");
        });
        tree(d, "bb", |_| {});
        let i = put_at(d, "aa", v, body, |m| {
            with_engine(m);
            m.version = v.into();
            m.contract = m.contract.filter(|_| v == crate::VERSION);
        });
        put_engine(&d.join("mods/aa").join(v));
        vec![Found::Ok(i)]
    })
    .await;
    x.fetch(BY_URL);
    x
}

impl Ix {
    /// Какие архивы качались.
    fn urls(&self) -> Vec<&'static str> {
        self.reqs().iter().map(|r| if r["source"]["url"] == "https://h/light" { "light" } else { "full" }).collect()
    }

    fn inode(&self, f: &str) -> u64 {
        std::fs::metadata(self.d.join("mods/aa/current").join(f)).unwrap().ino()
    }

    /// Новая версия целиком, и ничего кроме неё.
    fn whole(&self) {
        assert_eq!(self.link("aa").as_deref(), Some(crate::VERSION));
        assert_eq!(self.ls("mods/aa"), [crate::VERSION, "current"]);
        assert_eq!(self.ls("mods/aa/current"), ["awgm-mod", "bin", "licenses", "manifest.json"]);
        let dir = self.d.join("mods/aa/current");
        assert_eq!(std::fs::read(dir.join("bin/engine")).unwrap(), engine());
        assert_eq!(std::fs::read(dir.join("licenses/MIT.txt")).unwrap(), LICENSE);
        assert_eq!(std::fs::metadata(dir.join("bin/engine")).unwrap().permissions().mode() & 0o777, 0o755);
    }

    fn room(&self, n: u64) {
        std::fs::write(self.d.join("space"), n.to_string()).unwrap();
    }

    async fn size(&self, n: usize) -> Value {
        self.catalog().await["modules"][n]["size"].clone()
    }
}

// Мутации: качать всегда полный; копия вместо ссылки; `merge` не зовётся; размер и предел запроса — от
// полного архива → красный.
#[tokio::test]
async fn same_engine_is_linked_not_downloaded() {
    let mut x = lx("0.9", "exit 0").await;
    let before = (x.inode("bin/engine"), x.inode("licenses/MIT.txt"));
    assert_eq!((x.size(0).await, x.size(1).await), (json!(7), json!(7)));
    assert_eq!(x.install("aa").await, None);
    x.whole();
    assert_eq!((x.inode("bin/engine"), x.inode("licenses/MIT.txt")), before);
    let r = &x.reqs()[0];
    assert_eq!((x.urls(), &r["size"], &r["sha256"], &r["maxArchive"], &r["maxUnpacked"]), (vec!["light"], &json!(7), &json!("1".repeat(64)), &json!(7), &json!(9)));
    // Ставить больше нечего, но переустановка скачала бы столько же.
    assert_eq!(x.size(0).await, 7);
    x.fin().await;
}

// «Переустановить» чинит движок: его сумма сверяется. Мутации: суммы не сверять; размер не сверять — в панели 7;
// `fetch_light` отдаёт отказ вместо полного архива; за ссылкой идти → красный.
#[tokio::test]
async fn anything_else_takes_the_full_archive() {
    type Case = (&'static str, fn(&Path), &'static str, u64, &'static [&'static str]);
    let cases: [Case; 8] = [
        ("другая сумма", |d| {
            let mut b = engine();
            *b.last_mut().unwrap() ^= 1;
            std::fs::write(d.join("bin/engine"), b).unwrap();
        }, "", 7, &["full"]),
        ("другой размер", |d| std::fs::write(d.join("bin/engine"), "x").unwrap(), "", FULL, &["full"]),
        ("файла нет", |d| std::fs::remove_file(d.join("licenses/MIT.txt")).unwrap(), "", FULL, &["full"]),
        ("ссылка", |d| {
            std::fs::rename(d.join("bin/engine"), d.join("away")).unwrap();
            std::os::unix::fs::symlink("../away", d.join("bin/engine")).unwrap();
        }, "", FULL, &["full"]),
        ("сумма архива", |_| {}, "[ $src = light ] && exit 11", 7, &["light", "full"]),
        ("негодный архив", |_| {}, "[ $src = light ] && exit 12", 7, &["light", "full"]),
        ("чужая версия", |_| {}, "[ $src = light ] && sed -i 's/\"version\":\"[^\"]*\"/\"version\":\"0.0.1\"/' \"$dir/manifest.json\"", 7, &["light", "full"]),
        ("движок и в архиве", |_| {}, "[ $src = light ] && cp -r \"$D/tree/aa/bin\" \"$dir/bin\"", 7, &["light", "full"]),
    ];
    for (what, spoil, sh, size, urls) in cases {
        let mut x = lx(crate::VERSION, "exit 0").await;
        spoil(&x.d.join("mods/aa").join(crate::VERSION));
        x.fetch(&BY_URL.replace("echo", &format!("{sh}\necho")));
        let before = std::fs::symlink_metadata(x.d.join("mods/aa/current/bin/engine")).unwrap().ino();
        assert_eq!(x.size(0).await, size, "{what}");
        assert_eq!(x.install("aa").await, None, "{what}");
        assert_eq!(x.urls(), urls, "{what}");
        x.whole();
        assert_ne!(x.inode("bin/engine"), before, "{what}");
        x.fin().await;
    }
}

// Мутации: обрыв облегчённого ведёт к полному; `gather` переносит файлы вместо ссылок → красный.
#[tokio::test]
async fn cut_download_leaves_the_old_version_working() {
    let mut x = lx(crate::VERSION, RUN).await;
    let pid = x.running_holder("aa").await;
    let (dir, before) = (format!("mods/aa/{}", crate::VERSION), x.inode("bin/engine"));
    let files = x.ls(&dir);
    x.fetch(r#"ls -A "$D/mods/aa/.reuse" >> "$D/log"; : > "${dir%.new}.archive.1111111111111111.part"; exit 10"#);
    assert_eq!(x.install("aa").await.map(|e| e.code), Some(Code::DownloadFailed));
    assert_eq!((x.log(), x.urls()), (vec!["bin".to_owned(), "licenses".into()], vec!["light"]));
    assert_eq!((x.m.pid("aa"), alive(pid), x.ls(&dir), x.inode("bin/engine")), (Some(pid), true, files, before));
    // Недокачанное остаётся, собранное из ссылок — нет.
    assert_eq!(x.ls("mods/aa"), [".archive.1111111111111111.part", crate::VERSION, "current"]);
    x.fetch(&format!("rm \"${{dir%.new}}\".archive.*.part\n{BY_URL}"));
    assert_eq!(x.install("aa").await, None);
    x.whole();
    assert_eq!((x.urls(), x.inode("bin/engine"), alive(pid)), (vec!["light", "light"], before, false));
    x.fin().await;
}

// Мутации: место считать по полному архиву → срез; срез и при хватающем; отказ называет полный
// размер; после среза качать облегчённый → красный.
#[tokio::test]
async fn space_is_counted_by_what_is_downloaded() {
    const SEEN: &str = "{ [ -e \"$D/mods/aa/0.9/bin/engine\" ] && echo whole || echo cut; } >> \"$D/log\"\n";
    let need = 16 + disk::SPACE_RESERVE;
    let full = FULL + 9 + reused() + disk::SPACE_RESERVE;

    // Полному рядом со стоящей версией места нет, облегчённому — хватает.
    let mut x = lx("0.9", "exit 0").await;
    x.room(need);
    x.fetch(&format!("{SEEN}{BY_URL}"));
    assert_eq!(x.install("aa").await, None);
    assert_eq!((x.urls(), x.log()), (vec!["light"], vec!["whole".to_owned()]));
    x.whole();
    x.fin().await;

    // Прежняя версия так велика, что со срезом встаёт и полный, а облегчённому рядом с ней места нет.
    let mut x = lx("0.9", "exit 0").await;
    std::fs::write(x.d.join("mods/aa/0.9/extra"), [0; 5000]).unwrap();
    let freed = disk::freed(&x.d.join("mods/aa/0.9"), false);
    assert!(full - freed < need, "срез должен помогать: {full} {freed} {need}");
    x.room(full - freed - 1);
    assert_eq!(x.size(0).await, FULL);
    assert_eq!(x.inst.install("aa").await, Err(Refused::NoSpace { need, have: full - freed - 1 }));
    x.room(full - freed);
    x.fetch(&format!("{SEEN}{BY_URL}"));
    assert_eq!(x.install("aa").await, None);
    assert_eq!((x.urls(), x.log()), (vec!["full"], vec!["cut".to_owned()]));
    x.whole();
    x.fin().await;
}

// Набор считает тот же размер, что показан в каталоге. Мутация: наибольший архив — по полному → красный.
#[tokio::test]
async fn set_counts_the_light_archive() {
    let x = lx("0.9", "exit 0").await;
    let freed = disk::freed(&x.d.join("mods/aa/0.9"), false);
    // `aa` обновляется ради `bb`: распаковано оба, освободилась прежняя `aa`.
    let need = 7 + (9 + reused()) + BB + disk::SPACE_RESERVE;
    let have = need - 1 - freed;
    assert!(have >= 16 + disk::SPACE_RESERVE);
    x.room(have);
    let (s, v) = x.apply(&["bb"], &[]).await;
    assert_eq!((s, &v["details"]), (409, &json!({"need": need, "have": need - 1})), "{v}");
    x.fin().await;
}
