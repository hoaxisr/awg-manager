//! Проверки распакованного архива перед раскладкой.

use super::*;

/// Чем не годится распакованное (`accept`).
#[derive(Debug)]
pub struct Unfit {
    pub code: Code,
    pub why: String,
    /// Имя и название из манифеста, если прочитаны.
    pub name: Option<ModuleName>,
    pub title: Option<L10n>,
}

/// Распакованный каталог годен (B8). `name` — какой модуль каталога ждали; `None` — сторонний: имя
/// `x-…` (Q14). Блокирующее.
pub fn accept(dir: &Path, name: Option<&ModuleName>, arch: &str) -> Result<Manifest, Unfit> {
    let mf = dir.join("manifest.json");
    let bad = |e: &dyn std::fmt::Display| Unfit { code: Code::BadArchive, why: format!("{}: {e}", mf.display()), name: None, title: None };
    let read = |code, why, m: Manifest| Unfit { code, why, name: Some(m.name), title: Some(m.title) };
    let mut b = Vec::new();
    std::fs::File::open(&mf).and_then(|f| f.take(MANIFEST_MAX + 1).read_to_end(&mut b)).map_err(|e| bad(&e))?;
    if b.len() as u64 > MANIFEST_MAX {
        return Err(bad(&format_args!("больше {MANIFEST_MAX} байт")));
    }
    let m = Manifest::parse(&b).map_err(|e| match (Foreign::read(&b, crate::VERSION).filter(|f| name.map_or(f.name.is_third_party(), |n| *n == f.name)), &e) {
        (Some(f), _) => Unfit { code: Code::VersionMismatch, why: misfit_text(&f.why), name: Some(f.name), title: None },
        // В тексте serde — имена полей из архива как есть.
        (None, ManifestError::Json(s)) => bad(&s.escape_debug()),
        (None, e) => bad(e),
    })?;
    match name {
        Some(n) if *n != m.name => return Err(bad(&format_args!("имя {}", m.name))),
        None if !m.name.is_third_party() => {
            let why = bad(&format_args!("имя {}, а у стороннего компонента — x-…", m.name)).why;
            return Err(read(Code::BadArchive, why, m));
        }
        _ => {}
    }
    if let Some(why) = m.misfit(crate::VERSION) {
        return Err(read(Code::VersionMismatch, misfit_text(&why), m));
    }
    // Подтверждать нечего: такой модуль не запустится.
    if name.is_none() && m.requires.kmod {
        return Err(read(Code::BadArchive, NO_KMOD.to_owned(), m));
    }
    match check_files(dir, &m, arch) {
        Ok(()) => Ok(m),
        Err(why) => Err(read(Code::BadArchive, why, m)),
    }
}

/// Своего `origin.json` нет (П17), `bin` и исполнители — непустые ELF под `arch`; им ставится 0755.
/// На запись бинари не открываются: их предстоит запустить (R006).
fn check_files(dir: &Path, m: &Manifest, arch: &str) -> Result<(), String> {
    let fail = |p: &Path, e: &dyn std::fmt::Display| format!("{}: {e}", p.display());
    let origin = dir.join(ORIGIN);
    if std::fs::symlink_metadata(&origin).is_ok() {
        return Err(fail(&origin, &"файла с этим именем в архиве быть не должно"));
    }
    for bin in std::iter::once(&m.bin).chain(m.executors.iter().map(|e| &e.path)) {
        let p = dir.join(bin);
        let meta = std::fs::symlink_metadata(&p).map_err(|e| fail(&p, &e))?;
        let bad = || fail(&p, &format_args!("не исполняемый файл {arch} ({} байт)", meta.len()));
        if !meta.is_file() {
            return Err(bad());
        }
        let check = || {
            let mut f = std::fs::File::open(&p)?;
            let mut h = Vec::new();
            (&mut f).take(20).read_to_end(&mut h)?;
            if !is_elf(&h, arch) {
                return Ok(false);
            }
            f.set_permissions(std::fs::Permissions::from_mode(0o755))?;
            f.sync_all()?;
            Ok(true)
        };
        if !check().map_err(|e: io::Error| fail(&p, &e))? {
            return Err(bad());
        }
    }
    Ok(())
}

/// Начало файла — заголовок ELF под `arch`: магия, разрядность, порядок байт, `e_machine`.
pub(super) fn is_elf(h: &[u8], arch: &str) -> bool {
    let (class, data, machine) = match arch {
        "mipsel" => (1, 1, 8u16.to_le_bytes()),
        "mips" => (1, 2, 8u16.to_be_bytes()),
        "aarch64" => (2, 1, 183u16.to_le_bytes()),
        "x86_64" => (2, 1, 62u16.to_le_bytes()),
        _ => return false,
    };
    h.len() == 20 && h.starts_with(&[0x7f, b'E', b'L', b'F', class, data]) && h[18..] == machine
}
