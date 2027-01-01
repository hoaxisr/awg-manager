use super::*;
use crate::testutil::TmpDir;
use std::os::unix::fs::symlink;

const SECRET: &str = "S3CRET";

fn decl(files: &[&str], dirs: &[&str]) -> BackupDecl {
    let dir = |p: &&str| BackupDir { path: (*p).into(), max_files: 2, max_bytes: 8 };
    BackupDecl { files: files.iter().map(|p| (*p).into()).collect(), dirs: dirs.iter().map(dir).collect(), lock: None }
}

/// Файл `path` архива с содержимым `text` и правами 0640.
fn data(path: &str, text: &str) -> FileEntry {
    FileEntry::Data { path: path.into(), mode: 0o640, data: text.into() }
}

fn absent(path: &str) -> FileEntry {
    FileEntry::Absent { path: path.into() }
}

/// Роутер теста: `/opt/etc/m` с `a` и каталогом `d`.
struct Rx(TmpDir);

const A: &str = "/opt/etc/m/a";
const B: &str = "/opt/etc/m/b";

fn rx() -> Rx {
    let x = Rx(TmpDir::new("files"));
    std::fs::create_dir_all(x.at("/opt/etc/m/d")).unwrap();
    x.put(A, "старое", 0o600);
    x
}

impl Rx {
    fn at(&self, p: &str) -> PathBuf {
        under(&self.0, p)
    }

    fn put(&self, p: &str, text: &str, mode: u32) {
        std::fs::write(self.at(p), text).unwrap();
        std::fs::set_permissions(self.at(p), std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn files(&self, d: &BackupDecl) -> Files {
        Files::hold(&self.0, d).unwrap_or_else(|e| panic!("{}", e.message))
    }

    /// Отказ — причиной пропуска.
    fn read(&self, d: &BackupDecl) -> Result<Vec<FileEntry>, Reason> {
        self.files(d).read().map_err(|e| if let Untaken::Skipped(why) = e { why } else { panic!("не пропуск") })
    }

    /// Всё под `/opt`: путь, права и содержимое.
    fn all(&self) -> Vec<String> {
        fn walk(d: &Path, root: &Path, to: &mut Vec<String>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let (p, m) = (e.path(), std::fs::symlink_metadata(e.path()).unwrap());
                let name = p.strip_prefix(root).unwrap_or(&p).display().to_string();
                if m.is_dir() {
                    walk(&p, root, to);
                } else if m.is_file() {
                    to.push(format!("{name} {:o} {}", m.permissions().mode() & 0o7777, std::fs::read_to_string(&p).unwrap()));
                } else {
                    to.push(format!("{name} не файл"));
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.at("/opt"), &self.at("/opt/etc"), &mut out);
        out.sort();
        out
    }
}

fn why<T>(r: Result<T, Reason>) -> (String, String) {
    let e = r.err().expect("отказ");
    assert!(!e.message.contains(SECRET), "{}", e.message);
    let path = e.details.map(|d| d["path"].as_str().unwrap().to_owned()).unwrap_or_default();
    (e.code, path)
}

fn is(code: &str, path: &str) -> (String, String) {
    (code.into(), path.into())
}

// Мутации: `File::open` без `O_NOFOLLOW` или `metadata` каталога по симлинку; без `O_NONBLOCK` → тест висит на FIFO;
// скрытые файлы пропущены; `.awgm-part` в копии; предел `>=` → красный.
#[test]
fn read_takes_only_regular_files() {
    let x = rx();
    let d = decl(&[A, B], &["/opt/etc/m/d", "/opt/etc/m/none"]);
    x.put("/opt/etc/m/d/.order", "12345678", 0o4755);
    x.put("/opt/etc/m/d/x", "", 0o600);
    x.put("/opt/etc/m/d/x.awgm-part", SECRET, 0o600);
    let of = |path: &str, mode, text: &str| FileEntry::Data { path: path.into(), mode, data: text.into() };
    let want = [of(A, 0o600, "старое"), absent(B), of("/opt/etc/m/d/.order", 0o755, "12345678"), of("/opt/etc/m/d/x", 0o600, "")];
    assert!(x.read(&d).unwrap_or_else(|e| panic!("{}", e.message)) == want);

    // Каталог из `dirs`: лишний, большой, не файл, негодное имя, симлинк вместо каталога.
    let n = "/opt/etc/m/d/z";
    x.put(n, "", 0o600);
    assert_eq!(why(x.read(&d)), is("too_many_files", "/opt/etc/m/d"));
    std::fs::remove_file(x.at("/opt/etc/m/d/x")).unwrap();
    x.put(n, "123456789", 0o600);
    assert_eq!(why(x.read(&d)), is("file_too_large", n));
    std::fs::remove_file(x.at(n)).unwrap();
    std::fs::create_dir(x.at(n)).unwrap();
    assert_eq!(why(x.read(&d)), is("not_regular_file", n));
    std::fs::rename(x.at(n), x.at("/opt/etc/m/d/z\n")).unwrap();
    assert_eq!(why(x.read(&d)).0, "unlisted_path");
    x.put("/opt/etc/m/secret", SECRET, 0o600);
    symlink(x.at("/opt/etc/m/d"), x.at("/opt/etc/m/none")).unwrap();
    std::fs::remove_dir(x.at("/opt/etc/m/d/z\n")).unwrap();
    assert_eq!(why(x.read(&d)), is("not_regular_file", "/opt/etc/m/none"));

    // Файл из `files`.
    symlink(x.at("/opt/etc/m/secret"), x.at(B)).unwrap();
    assert_eq!(why(x.read(&d)), is("not_regular_file", B));
    std::fs::remove_file(x.at(B)).unwrap();
    let _fifo = x.0.pipe("opt/etc/m/b");
    drop(_fifo);
    assert_eq!(why(x.read(&d)), is("not_regular_file", B));
    std::fs::remove_file(x.at(B)).unwrap();
    std::fs::write(x.at(B), vec![0; FILE_MAX as usize + 1]).unwrap();
    assert_eq!(why(x.read(&d)), is("file_too_large", B));
    std::fs::write(x.at(B), vec![0; FILE_MAX as usize]).unwrap();
    std::fs::remove_file(x.at("/opt/etc/m/none")).unwrap();
    assert!(x.read(&d).is_ok());
}

// Граница доверия. Мутации: снять любое из условий `fits`; считать `absent` файлом каталога; предел числа по всем
// каталогам вместе → красный.
#[test]
fn only_declared_paths_are_accepted() {
    let d = decl(&[A, B], &["/opt/d", "/opt/e"]);
    let ab = || vec![data(A, "1"), absent(B)];
    let with = |more: Vec<FileEntry>| ab().into_iter().chain(more).collect::<Vec<_>>();
    assert!(fits(&d, &ab()).is_ok());
    assert!(fits(&d, &with(vec![data("/opt/d/.x", "12345678"), data("/opt/d/y", ""), data("/opt/e/x", ""), data("/opt/e/y", "")])).is_ok());
    for (f, code, path) in [
        (vec![data(A, "1")], "unlisted_path", B),
        (with(vec![data("/opt/etc/passwd", SECRET)]), "unlisted_path", "/opt/etc/passwd"),
        (with(vec![data("/opt/d/../x", SECRET)]), "unlisted_path", "/opt/d/../x"),
        (with(vec![data("/opt/d/..", SECRET)]), "unlisted_path", "/opt/d/.."),
        (with(vec![data("/opt/d//x", SECRET)]), "unlisted_path", "/opt/d//x"),
        (with(vec![data("/opt/d/x/y", SECRET)]), "unlisted_path", "/opt/d/x/y"),
        (with(vec![data("/opt/d", SECRET)]), "unlisted_path", "/opt/d"),
        (with(vec![data("/opt/dd", SECRET)]), "unlisted_path", "/opt/dd"),
        (with(vec![data("/opt/d/a.awgm-part", SECRET)]), "unlisted_path", "/opt/d/a.awgm-part"),
        (with(vec![absent("/opt/d/x")]), "unlisted_path", "/opt/d/x"),
        (with(vec![data(A, "2")]), "unlisted_path", A),
        (with(vec![data("/opt/d/x", "123456789")]), "file_too_large", "/opt/d/x"),
        (with(vec![data("/opt/e/1", ""), data("/opt/e/2", ""), data("/opt/e/3", "")]), "too_many_files", "/opt/e"),
        (vec![data(A, &"x".repeat(FILE_MAX as usize + 1)), absent(B)], "file_too_large", A),
    ] {
        assert_eq!(why(fits(&d, &f)), is(code, path));
    }
    // Манифест без `backup`.
    assert_eq!(why(fits(&BackupDecl::default(), &ab())), is("unlisted_path", A));
    // Путь из архива в отказе обрезан.
    let long = format!("/opt/{}", "я".repeat(5000));
    assert_eq!(why(fits(&d, &[data(&long, "")])).1.chars().count(), 512);
}

// Мутации: права — свои, а не из архива; пропускать `absent`; не удалять лишнее в каталоге; `mark` после
// переименований или удалений → красный.
#[test]
fn write_makes_files_equal_to_the_archive() {
    let x = rx();
    x.put(B, "лишний", 0o600);
    x.put("/opt/etc/m/d/old", "лишний", 0o600);
    x.put("/opt/etc/m/d/new", "старое", 0o600);
    // Чужое рядом не трогается.
    x.put("/opt/etc/m/other", "чужой", 0o644);
    let d = decl(&[A, B, "/opt/etc/n/sub/c"], &["/opt/etc/m/d", "/opt/etc/m/e", "/opt/etc/m/f"]);
    let files = [data(A, "новое"), absent(B), data("/opt/etc/n/sub/c", "c"), data("/opt/etc/m/d/new", "n"), data("/opt/etc/m/e/.x", "x")];
    let before = x.all();
    let mark = || {
        let now: Vec<_> = x.all().into_iter().filter(|l| !l.contains(PART)).collect();
        assert_eq!(now, before);
        Ok(())
    };
    x.files(&d).write(&files, mark).unwrap_or_else(|e| panic!("{}", e.message));
    assert_eq!(x.all(), ["m/a 640 новое", "m/d/new 640 n", "m/e/.x 640 x", "m/other 644 чужой", "n/sub/c 640 c"]);
    let mode = |p: &str| std::fs::metadata(x.at(p)).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode("/opt/etc/n"), mode("/opt/etc/m/e"), x.at("/opt/etc/m/f").exists()), (0o755, 0o755, false));
}

// До отметки не изменено ничего, временных файлов нет. Мутации: переименовывать сразу после записи каждого; не стирать
// временные; звать `mark` первым; создавать каталог вне `/opt/etc` или каталог из `dirs` без родителя; не смотреть, что
// лежит на месте → красный.
#[test]
fn refusal_before_the_mark_changes_nothing() {
    let x = rx();
    x.put("/opt/file", "", 0o600);
    x.put("/opt/etc/m/secret", SECRET, 0o600);
    symlink(x.at("/opt/etc/m/secret"), x.at("/opt/etc/m/link")).unwrap();
    symlink(x.at("/opt/etc/m/d"), x.at("/opt/etc/m/dlink")).unwrap();
    std::fs::create_dir(x.at("/opt/etc/m/d/sub")).unwrap();
    let before = x.all();
    for (files, dirs, more, code) in [
        (vec![A, "/opt/file/b"], vec![], vec![data("/opt/file/b", "1")], "write_failed"),
        (vec![A, "/opt/new/b"], vec![], vec![data("/opt/new/b", "1")], "write_failed"),
        (vec![A], vec!["/opt/etc/no/d"], vec![data("/opt/etc/no/d/x", "1")], "write_failed"),
        (vec![A, "/opt/etc/m/link"], vec![], vec![data("/opt/etc/m/link", "1")], "not_regular_file"),
        (vec![A, "/opt/etc/m/link"], vec![], vec![absent("/opt/etc/m/link")], "not_regular_file"),
        (vec![A, "/opt/etc/m/d"], vec![], vec![data("/opt/etc/m/d", "1")], "not_regular_file"),
        (vec![A], vec!["/opt/etc/m/d"], vec![], "not_regular_file"),
        (vec![A], vec!["/opt/etc/m/dlink"], vec![data("/opt/etc/m/dlink/x", "1")], "not_regular_file"),
        (vec![A], vec![], vec![data("/opt/etc/passwd", "1")], "unlisted_path"),
    ] {
        let all: Vec<_> = std::iter::once(data(A, "новое")).chain(more).collect();
        let r = x.files(&decl(&files, &dirs)).write(&all, || panic!("{files:?} {dirs:?}: отметка поставлена"));
        assert_eq!((why(r).0.as_str(), x.all()), (code, before.clone()), "{files:?} {dirs:?}");
        assert!(!x.at("/opt/new").exists() && !x.at("/opt/etc/no").exists());
    }
    // Отметка не поставлена.
    let r = x.files(&decl(&[A], &[])).write(&[data(A, "новое")], || Err("нет места".into()));
    assert_eq!((why(r), x.all()), (is("write_failed", ""), before));
}

// Мутация: отказ переименования или удаления — `write_failed` либо успех → красный.
#[test]
fn refusal_after_the_mark_is_interrupted() {
    for last in [data(B, "новое"), absent(B)] {
        let x = rx();
        x.put(B, "старое", 0o600);
        let mark = || {
            std::fs::remove_file(x.at(B)).unwrap();
            std::fs::create_dir_all(x.at("/opt/etc/m/b/sub")).unwrap();
            Ok(())
        };
        let r = x.files(&decl(&[A, B], &[])).write(&[data(A, "новое"), last], mark);
        assert_eq!((why(r), x.all()), (is("interrupted", ""), vec!["m/a 640 новое".to_owned()]));
    }
}

// Мутации: идти в каталог по симлинку; стирать и настоящие файлы → красный.
#[test]
fn sweep_removes_only_part_files() {
    let x = rx();
    for p in ["/opt/etc/m/a.awgm-part", "/opt/etc/m/d/x.awgm-part", "/opt/etc/m/d/x", "/opt/etc/m/other.awgm-part"] {
        x.put(p, "", 0o600);
    }
    std::fs::create_dir(x.at("/opt/etc/m/real")).unwrap();
    x.put("/opt/etc/m/real/y.awgm-part", "", 0o600);
    symlink(x.at("/opt/etc/m/real"), x.at("/opt/etc/m/dlink")).unwrap();
    sweep(&x.0, &decl(&[A, B], &["/opt/etc/m/d", "/opt/etc/m/dlink", "/opt/etc/m/none"]));
    assert_eq!(x.all(), ["m/a 600 старое", "m/d/x 600 ", "m/dlink не файл", "m/other.awgm-part 600 ", "m/real/y.awgm-part 600 "]);
}

// Мутации: чужой замок — успех или общий отказ; замок не держится, пока есть `Files` → красный.
#[test]
fn files_need_the_lock() {
    let x = rx();
    let d = BackupDecl { lock: Some("/tmp/m/m.lock".into()), ..decl(&[A], &[]) };
    let first = x.files(&d);
    let e = Files::hold(&x.0, &d).err().unwrap();
    assert_eq!((e.code.as_str(), e.message.as_str()), ("lock_busy", "/tmp/m/m.lock занят другим процессом"));
    drop(first);
    x.files(&d);
}
