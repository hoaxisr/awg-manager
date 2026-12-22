//! Распаковка `.tar.zst` модуля. Архив — недоверенные данные: любой отказ ради безопасности
//! наступает до записи на диск, ни один путь не выходит за `dir`.

use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use ruzstd::decoding::StreamingDecoder;

use crate::module::{Fail, io_fail};

/// Окно zstd: память декодера растёт с ним, а кадр задаёт его сам.
pub(crate) const ZSTD_WINDOW_MAX: u64 = 8 << 20;
pub(crate) const ENTRIES_MAX: usize = 4096;

fn bad(why: impl std::fmt::Display) -> Fail {
    Fail::Archive(why.to_string())
}

fn read_fail(e: io::Error) -> Fail {
    bad(format!("архив не разобран: {e}"))
}

/// `.tar.zst` → `dir` (каталога быть не должно, родитель есть). Возврат — распаковано байт.
/// `on(распаковано, max_unpacked)`; его ошибка (обрыв stdout) прекращает распаковку.
/// Отказ после создания `dir` удаляет его; уже существовавший `dir` не трогается.
pub(crate) fn unpack(archive: &Path, dir: &Path, max_unpacked: u64, on: &mut dyn FnMut(u64, u64) -> io::Result<()>) -> Result<u64, Fail> {
    let f = File::open(archive).map_err(|e| io_fail("архив", e))?;
    match fs::create_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Err(Fail::Other(format!("каталог {} уже есть", dir.display()))),
        Err(e) => return Err(io_fail("каталог распаковки", e)),
    }
    let r = fs::set_permissions(dir, Permissions::from_mode(0o755)).map_err(|e| io_fail("каталог распаковки", e)).and_then(|()| extract(f, dir, max_unpacked, on));
    if r.is_err() {
        let _ = fs::remove_dir_all(dir);
    }
    r
}

fn extract(f: File, dir: &Path, max: u64, on: &mut dyn FnMut(u64, u64) -> io::Result<()>) -> Result<u64, Fail> {
    let src = BufReader::new(f);
    let zst = StreamingDecoder::new_with_max_window_size(src, ZSTD_WINDOW_MAX).map_err(|e| bad(format!("не zstd: {e}")))?;
    let mut ar = tar::Archive::new(zst);
    let mut made = vec![dir.to_path_buf()];
    let (mut count, mut sum) = (0usize, 0u64);
    let mut buf = vec![0u8; 64 << 10];
    for e in ar.entries().map_err(read_fail)?.raw(true) {
        let mut e = e.map_err(read_fail)?;
        count += 1;
        if count > ENTRIES_MAX {
            return Err(bad(format!("записей в архиве больше {ENTRIES_MAX}")));
        }
        // Тип и путь — до чтения тела: в заголовке `L`/`x` размер может быть любым.
        let t = e.header().entry_type();
        if !t.is_file() && !t.is_dir() {
            return Err(bad(format!("запись типа '{}' не допускается", char::from(t.as_byte()).escape_default())));
        }
        let raw = e.header().path_bytes().into_owned();
        let rel = rel_path(&raw)?;
        let size = e.header().size().map_err(read_fail)?;
        if t.is_dir() {
            // Запись корня (`./`): путь пуст, создавать нечего.
            mkdirs(dir, &rel, &mut made)?;
            continue;
        }
        if rel.as_os_str().is_empty() || raw.ends_with(b"/") {
            return Err(bad(format!("файл без имени: {:?}", String::from_utf8_lossy(&raw))));
        }
        sum = sum.checked_add(size).filter(|s| *s <= max).ok_or_else(|| bad(format!("распакованное больше предела {max}")))?;
        if let Some(parent) = rel.parent() {
            mkdirs(dir, parent, &mut made)?;
        }
        let path = dir.join(&rel);
        let mut out = OpenOptions::new().write(true).create_new(true).mode(0o644).open(&path).map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists { bad(format!("повтор пути {:?}", String::from_utf8_lossy(&raw))) } else { io_fail("файл модуля", e) }
        })?;
        // Права — явно, мимо umask и мимо архива.
        out.set_permissions(Permissions::from_mode(0o644)).map_err(|e| io_fail("файл модуля", e))?;
        let mut left = size;
        while left > 0 {
            let want = left.min(buf.len() as u64) as usize;
            let k = e.read(&mut buf[..want]).map_err(read_fail)?;
            if k == 0 {
                return Err(bad("архив оборван посреди файла"));
            }
            out.write_all(&buf[..k]).map_err(|e| io_fail("файл модуля", e))?;
            left -= k as u64;
            on(sum - left, max).map_err(|e| io_fail("stdout", e))?;
        }
        out.sync_all().map_err(|e| io_fail("файл модуля", e))?;
    }
    // Каталоги снизу вверх (создавались родитель раньше потомка), затем родитель `dir`.
    for d in made.iter().rev() {
        File::open(d).and_then(|f| f.sync_all()).map_err(|e| io_fail("каталог распаковки", e))?;
    }
    let parent = dir.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    File::open(parent).and_then(|f| f.sync_all()).map_err(|e| io_fail("каталог распаковки", e))?;
    on(sum, max).map_err(|e| io_fail("stdout", e))?;
    Ok(sum)
}

/// Относительный путь записи: ведущий `./` отброшен, остальное — обычные имена. Пусто — корень.
fn rel_path(raw: &[u8]) -> Result<PathBuf, Fail> {
    let mut out = PathBuf::new();
    for (i, c) in Path::new(OsStr::from_bytes(raw)).components().enumerate() {
        match c {
            Component::CurDir if i == 0 => {}
            Component::Normal(n) => out.push(n),
            _ => return Err(bad(format!("недопустимый путь в архиве: {:?}", String::from_utf8_lossy(raw)))),
        }
    }
    Ok(out)
}

/// Создаёт недостающие каталоги `rel` под `dir` (0755). Существующий не каталог — отказ:
/// родителем записи не может быть уже созданный файл.
fn mkdirs(dir: &Path, rel: &Path, made: &mut Vec<PathBuf>) -> Result<(), Fail> {
    let mut p = dir.to_path_buf();
    for c in rel.components() {
        p.push(c);
        match fs::create_dir(&p) {
            Ok(()) => {
                fs::set_permissions(&p, Permissions::from_mode(0o755)).map_err(|e| io_fail("каталог модуля", e))?;
                made.push(p.clone());
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                if !fs::symlink_metadata(&p).map_err(|e| io_fail("каталог модуля", e))?.is_dir() {
                    return Err(bad(format!("путь {:?} уже занят файлом", p.strip_prefix(dir).unwrap_or(&p))));
                }
            }
            Err(e) => return Err(io_fail("каталог модуля", e)),
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::fetch::tests::Tmp;
    use std::os::unix::fs::MetadataExt;

    /// Запись для тестового tar: заголовок собирается байтами, `Builder` `..` и `/abs` не запишет.
    pub(crate) struct Ent<'a> {
        pub name: &'a str,
        pub kind: u8,
        pub mode: u32,
        pub data: &'a [u8],
        pub link: &'a str,
    }

    pub(crate) fn file<'a>(name: &'a str, data: &'a [u8]) -> Ent<'a> {
        Ent { name, kind: b'0', mode: 0o600, data, link: "" }
    }

    fn header(e: &Ent, size: u64) -> tar::Header {
        let mut h = tar::Header::new_gnu();
        let n = e.name.len();
        h.as_old_mut().name[..n].copy_from_slice(e.name.as_bytes());
        h.as_old_mut().linkname[..e.link.len()].copy_from_slice(e.link.as_bytes());
        h.set_mode(e.mode);
        h.set_size(size);
        h.set_entry_type(tar::EntryType::new(e.kind));
        h.set_cksum();
        h
    }

    pub(crate) fn tar_bytes(es: &[Ent]) -> Vec<u8> {
        let mut out = Vec::new();
        for e in es {
            out.extend_from_slice(header(e, e.data.len() as u64).as_bytes());
            out.extend_from_slice(e.data);
            out.resize(out.len().div_ceil(512) * 512, 0);
        }
        out.resize(out.len() + 1024, 0);
        out
    }

    /// Системный `zstd`: нет — тест падает с этим текстом.
    pub(crate) fn zst(tag: &str, tar: &[u8]) -> Vec<u8> {
        let src = Tmp::new(&format!("zst-{tag}"));
        std::fs::write(&src.0, tar).unwrap();
        let o = std::process::Command::new("zstd").args(["-q", "-c", "-f"]).arg(&src.0).output().expect("нужен системный zstd (в PATH)");
        assert!(o.status.success(), "zstd: {:?}", o.status);
        o.stdout
    }

    pub(crate) fn archive(tag: &str, es: &[Ent]) -> Vec<u8> {
        zst(tag, &tar_bytes(es))
    }

    /// Несжимаемые байты (xorshift).
    pub(crate) fn rnd(n: usize, seed: u64) -> Vec<u8> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 24) as u8
            })
            .collect()
    }

    /// Каталог-песочница: `out` — куда распаковывать, рядом `a.tar.zst`; всё, что ляжет мимо `out`, видно.
    struct Box_ {
        root: Tmp,
    }

    impl Box_ {
        fn new(tag: &str, archive: &[u8]) -> Self {
            let root = Tmp::new(&format!("unpack-{tag}"));
            std::fs::create_dir(&root.0).unwrap();
            std::fs::write(root.0.join("a.tar.zst"), archive).unwrap();
            Box_ { root }
        }
        fn out(&self) -> PathBuf {
            self.root.0.join("out")
        }
        fn unpack(&self, max: u64) -> Result<u64, Fail> {
            unpack(&self.root.0.join("a.tar.zst"), &self.out(), max, &mut |_, _| Ok(()))
        }
        /// Отказ: `Archive`/12, `out` нет, снаружи ничего не появилось.
        fn refused(&self, max: u64) -> String {
            let e = self.unpack(max).unwrap_err();
            assert!(matches!(e, Fail::Archive(_)), "{e:?}");
            assert_eq!(e.code(), 12);
            assert!(!self.out().exists(), "dir остался");
            let mut seen: Vec<_> = std::fs::read_dir(&self.root.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            seen.sort();
            assert_eq!(seen, ["a.tar.zst"], "вне dir появилось лишнее");
            e.to_string()
        }
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().mode() & 0o7777
    }

    #[test]
    fn unpack_tree_modes_and_bytes() {
        let big = rnd(100_000, 7);
        let a = archive(
            "tree",
            &[
                Ent { name: "./", kind: b'5', mode: 0o700, data: b"", link: "" },
                Ent { name: "./manifest.json", kind: b'0', mode: 0o600, data: b"{}", link: "" },
                Ent { name: "bin/x", kind: b'0', mode: 0o777, data: b"#!x", link: "" },
                Ent { name: "ui/", kind: b'5', mode: 0o700, data: b"", link: "" },
                Ent { name: "ui/a/b.js", kind: b'0', mode: 0o400, data: &big, link: "" },
            ],
        );
        let b = Box_::new("tree", &a);
        // Права — явно, а не по umask процесса.
        // SAFETY: umask — системный вызов без указателей.
        let old = unsafe { libc::umask(0o077) };
        let r = b.unpack(1 << 30);
        // SAFETY: то же.
        unsafe { libc::umask(old) };
        assert_eq!(r.unwrap(), 2 + 3 + big.len() as u64);
        let o = b.out();
        assert_eq!(std::fs::read(o.join("manifest.json")).unwrap(), b"{}");
        assert_eq!(std::fs::read(o.join("bin/x")).unwrap(), b"#!x");
        assert_eq!(std::fs::read(o.join("ui/a/b.js")).unwrap(), big);
        for f in ["manifest.json", "bin/x", "ui/a/b.js"] {
            assert_eq!(mode(&o.join(f)), 0o644, "{f}");
        }
        for d in ["", "bin", "ui", "ui/a"] {
            assert_eq!(mode(&o.join(d)), 0o755, "{d:?}");
        }
        let mut names: Vec<_> = std::fs::read_dir(&o).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["bin", "manifest.json", "ui"], "запись корня `./` не должна давать вложенный каталог");
    }

    #[test]
    fn unpack_refuses_dotdot() {
        for (tag, name) in [("dd1", "../evil"), ("dd2", "a/../../evil")] {
            let b = Box_::new(tag, &archive(tag, &[file(name, b"x")]));
            let t = b.refused(1 << 30);
            assert!(t.contains("путь"), "{t}");
        }
    }

    #[test]
    fn unpack_refuses_absolute() {
        let b = Box_::new("abs", &archive("abs", &[file("/awgm-fetch-test-abs", b"x")]));
        b.refused(1 << 30);
        assert!(!Path::new("/awgm-fetch-test-abs").exists());
    }

    #[test]
    fn unpack_refuses_links_and_fifo() {
        for (tag, kind, link) in [("sym", b'2', "/etc/passwd"), ("hard", b'1', "manifest"), ("fifo", b'6', "")] {
            let b = Box_::new(tag, &archive(tag, &[Ent { name: "evil", kind, mode: 0o777, data: b"", link }]));
            let t = b.refused(1 << 30);
            assert!(t.contains(&format!("'{}'", kind as char)), "{t}");
        }
    }

    #[test]
    fn unpack_refuses_repeated_path() {
        let b = Box_::new("dup", &archive("dup", &[file("a", b"1"), file("./a", b"2")]));
        let t = b.refused(1 << 30);
        assert!(t.contains("повтор"), "{t}");
    }

    #[test]
    fn unpack_refuses_file_as_parent() {
        // Родитель записи — уже созданный файл: каталог на его месте не создаётся и наружу не выходит.
        for (tag, es) in [
            ("par1", vec![file("a", b"x"), file("a/b", b"y")]),
            ("par2", vec![file("a", b"x"), Ent { name: "a/", kind: b'5', mode: 0o755, data: b"", link: "" }]),
        ] {
            let b = Box_::new(tag, &archive(tag, &es));
            let t = b.refused(1 << 30);
            assert!(t.contains("занят"), "{t}");
        }
    }

    #[test]
    fn unpack_refuses_too_many_entries() {
        let mk = |n: usize| {
            let names: Vec<String> = (0..n).map(|i| format!("f{i}")).collect();
            tar_bytes(&names.iter().map(|n| file(n, b"")).collect::<Vec<_>>())
        };
        let ok = Box_::new("n4096", &zst("n4096", &mk(ENTRIES_MAX)));
        assert_eq!(ok.unpack(1 << 30).unwrap(), 0);
        assert_eq!(std::fs::read_dir(ok.out()).unwrap().count(), ENTRIES_MAX);
        let b = Box_::new("n4097", &zst("n4097", &mk(ENTRIES_MAX + 1)));
        let t = b.refused(1 << 30);
        assert!(t.contains("4096"), "{t}");
    }

    #[test]
    fn unpack_refuses_sum_over_limit_by_one_byte() {
        let a = archive("sum", &[file("a", &[1; 10]), file("b", &[2; 5])]);
        let ok = Box_::new("sum-ok", &a);
        assert_eq!(ok.unpack(15).unwrap(), 15);
        let b = Box_::new("sum-over", &a);
        let t = b.refused(14);
        assert!(t.contains("предел"), "{t}");
    }

    #[test]
    fn unpack_refuses_huge_longname() {
        // Тело `L`/`x` не читается: заголовок с размером 1 ГиБ и без тела.
        for (tag, kind) in [("lname", b'L'), ("pax", b'x')] {
            let e = Ent { name: "././@LongLink", kind, mode: 0o644, data: b"", link: "" };
            let a = zst(tag, header(&e, 1 << 30).as_bytes());
            let b = Box_::new(tag, &a);
            let t = b.refused(1 << 30);
            assert!(t.contains(&format!("'{}'", kind as char)), "{t}");
        }
    }

    #[test]
    fn unpack_window_capped() {
        // Кадр: магия, дескриптор 0x00, окно 0x70 = 16 МиБ, один сырой последний блок из байта.
        let frame = [0x28, 0xB5, 0x2F, 0xFD, 0x00, 0x70, 0x09, 0x00, 0x00, 0x00];
        let b = Box_::new("win", &frame);
        let t = b.refused(1 << 30);
        assert!(t.contains("window"), "{t}");
    }

    #[test]
    fn unpack_truncated_and_garbage() {
        let a = archive("trunc", &[file("big", &rnd(200_000, 3)), file("b", b"x")]);
        // Короткое тело внутри целого кадра zstd: обрыв виден только tar.
        let t = tar_bytes(&[file("big", &rnd(100_000, 4))]);
        let cases: [(&str, Vec<u8>); 4] = [("cut", a[..a.len() / 2].to_vec()), ("junk", rnd(1024, 9)), ("empty", Vec::new()), ("tarcut", zst("tarcut", &t[..512 + 1000]))];
        for (tag, bytes) in cases {
            Box_::new(tag, &bytes).refused(1 << 30);
        }
    }

    #[test]
    fn unpack_existing_dir_is_left_alone() {
        for (tag, a) in [("ex-ok", archive("ex-ok", &[file("a", b"x")])), ("ex-bad", archive("ex-bad", &[file("../evil", b"x")]))] {
            let b = Box_::new(tag, &a);
            std::fs::create_dir(b.out()).unwrap();
            std::fs::write(b.out().join("keep"), "mine").unwrap();
            let e = b.unpack(1 << 30).unwrap_err();
            assert!(matches!(e, Fail::Other(_)), "{tag}: {e:?}");
            assert_eq!(std::fs::read(b.out().join("keep")).unwrap(), b"mine", "{tag}");
            assert_eq!(std::fs::read_dir(b.out()).unwrap().count(), 1, "{tag}");
        }
    }

    #[test]
    fn unpack_stdout_failure_stops_and_cleans() {
        let b = Box_::new("stdout", &archive("stdout", &[file("a", b"x"), file("b", b"y")]));
        let mut calls = 0;
        let e = unpack(&b.root.0.join("a.tar.zst"), &b.out(), 1 << 30, &mut |_, _| {
            calls += 1;
            Err(io::Error::from(io::ErrorKind::BrokenPipe))
        })
        .unwrap_err();
        assert_eq!(e.code(), 1, "{e:?}");
        assert!(e.to_string().starts_with("stdout:"), "{e}");
        assert_eq!(calls, 1);
        assert!(!b.out().exists());
    }
}
