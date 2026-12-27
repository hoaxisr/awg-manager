use super::*;
use crate::testkit::Tmp;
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
    // Длинное имя — ustar: хвост в `name` (до 100 байт), остальное в `prefix`.
    let (mut h, prefix, name) = if e.name.len() > 100 {
        let i = e.name.bytes().enumerate().find(|(i, b)| *b == b'/' && e.name.len() - i - 1 <= 100).expect("делится по `/`").0;
        (tar::Header::new_ustar(), &e.name[..i], &e.name[i + 1..])
    } else {
        (tar::Header::new_gnu(), "", e.name)
    };
    if !prefix.is_empty() {
        h.as_ustar_mut().unwrap().prefix[..prefix.len()].copy_from_slice(prefix.as_bytes());
    }
    let n = name.len();
    h.as_old_mut().name[..n].copy_from_slice(name.as_bytes());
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

#[test]
fn unpack_refuses_implicit_dirs_over_limit() {
    // 60 записей по одному файлу в цепочке из ~75 неявных каталогов: записей мало, создаётся ~4500.
    let chain = "a/".repeat(74);
    let names: Vec<String> = (0..60).map(|i| format!("d{i:02}/{chain}f")).collect();
    let a = archive("implicit", &names.iter().map(|n| file(n, b"")).collect::<Vec<_>>());
    assert!(a.len() < 2000, "{}", a.len());
    let b = Box_::new("implicit", &a);
    let t = b.refused(1 << 30);
    assert!(t.contains("файлов и каталогов"), "{t}");
}

#[test]
fn unpack_refuses_dir_with_body() {
    // Размер каталога в заголовке — произвольный и tar его прокручивает; тело есть, предел суммы 10 Б.
    let body = vec![0u8; 100_000];
    let b = Box_::new("dirbody", &archive("dirbody", &[Ent { name: "d/", kind: b'5', mode: 0o755, data: &body, link: "" }]));
    let t = b.refused(10);
    assert!(t.contains("каталога"), "{t}");
}

#[test]
fn unpack_reason_is_one_line() {
    // Ошибка tar несёт имя записи: перевод строки и ESC в нём не должны попасть в stderr как есть.
    let e = file("a\nb\x1b[31mc", b"x");
    let mut h = header(&e, 1);
    h.as_old_mut().size = *b"zzzzzzzzzzz\0";
    h.set_cksum();
    let mut t = h.as_bytes().to_vec();
    t.resize(2048, 0);
    let b = Box_::new("oneline", &zst("oneline", &t));
    let r = b.refused(1 << 30);
    assert!(!r.contains('\n') && !r.contains('\x1b'), "{r:?}");
    assert!(r.contains("\\n") && r.contains("\\u{1b}"), "{r}");
}

#[test]
fn unpack_requires_tar_end() {
    let full = tar_bytes(&[file("a", b"1"), file("b", b"2")]);
    let n = full.len();
    let mut bad_second = full[..n - 1024].to_vec();
    bad_second.extend_from_slice(&[0; 512]);
    bad_second.extend_from_slice(header(&file("c", b""), 0).as_bytes());
    // Поток кончается ровно на границе записи; после одного нулевого блока; второй блок не нулевой.
    let cases = [("noend", full[..n - 1024].to_vec()), ("oneblock", full[..n - 512].to_vec()), ("badsecond", bad_second)];
    for (tag, t) in cases {
        let b = Box_::new(tag, &zst(tag, &t));
        let r = b.refused(1 << 30);
        assert!(r.contains("нулевых блоков"), "{tag}: {r}");
    }
    // Два кадра zstd, граница между записями: второй кадр до tar не доходит.
    let mut two = zst("fr1", &full[..512 + 512]);
    two.extend(zst("fr2", &full[1024..]));
    Box_::new("twoframes", &two).refused(1 << 30);
    // Контроль: целый архив принимается.
    assert_eq!(Box_::new("whole", &zst("whole", &full)).unpack(1 << 30).unwrap(), 2);
}

#[test]
fn unpack_read_error_is_not_bad_archive() {
    // Каталог вместо файла: чтение даёт EISDIR от ОС — сбой носителя, а не «плохой архив».
    let root = Tmp::new("unpack-eisdir");
    std::fs::create_dir(&root.0).unwrap();
    let e = unpack(&root.0, &root.0.join("out"), 1 << 30, &mut |_, _| Ok(())).unwrap_err();
    assert!(matches!(e, Fail::Other(_)), "{e:?}");
    assert_eq!(e.code(), 1);
    assert!(!root.0.join("out").exists());
}

/// Сначала ошибки ОС по порядку, затем байты.
struct Flaky(Vec<i32>, io::Cursor<Vec<u8>>);

impl Read for Flaky {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.0.is_empty() { self.1.read(buf) } else { Err(io::Error::from_raw_os_error(self.0.remove(0))) }
    }
}

// Мутация: запоминать и `EINTR` → код 1 вместо 12, красный.
#[test]
fn unpack_eintr_does_not_hide_bad_archive() {
    let b = Box_::new("eintr", b"");
    let mut cut = archive("eintr", &[file("a", &rnd(100_000, 5))]);
    cut.truncate(50_000);
    let f = Flaky(vec![libc::EINTR], io::Cursor::new(cut));
    let e = extract(f, &b.root.0, 1 << 30, &mut |_, _| Ok(())).unwrap_err();
    assert_eq!(e.code(), 12, "{e:?}");
}

// Мутация: запоминать последнюю → `ENOSPC`, красный.
#[test]
fn unpack_probe_keeps_first_os_error() {
    let code = Rc::new(Cell::new(None));
    let mut p = Probe(Flaky(vec![libc::EINTR, libc::EIO, libc::ENOSPC], io::Cursor::default()), code.clone());
    for _ in 0..3 {
        p.read(&mut [0]).unwrap_err();
    }
    assert_eq!(code.get(), Some(libc::EIO));
}
