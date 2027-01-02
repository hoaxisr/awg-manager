//! `--module <имя>=<каталог>` dev-сборки. Модуль подключён только под `feature = "dev"`.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;

use crate::module::{self, Installed, Source};

/// `--module <имя>=<каталог>` dev-сборки: модуль из распакованного каталога, без архива и
/// подписи. `run` — каталог сокетов под `--sys-root`: путь сокета проверяется заранее, а не
/// при запуске процесса модуля.
fn load_dev_module(spec: &str, run: &Path) -> Result<Installed, String> {
    let fail = |why: String| format!("--module {spec}: {why}");
    let (name, dir) = spec.split_once('=').ok_or_else(|| fail("нужно <имя>=<каталог>".to_owned()))?;
    let name: awgm_proto::name::ModuleName = name.parse().map_err(fail)?;
    // Канонический путь: `bin` проверяется и запускается один и тот же (относительный `bin`
    // без каталога `Command` искал бы в PATH), `AWGM_MODULE_DIR` не зависит от cwd.
    let dir = std::fs::canonicalize(dir).map_err(|e| fail(format!("каталог {dir:?}: {e}")))?;
    let mf = dir.join("manifest.json");
    let bytes = std::fs::read(&mf).map_err(|e| fail(format!("{}: {e}", mf.display())))?;
    let manifest = awgm_proto::manifest::Manifest::parse(&bytes).map_err(|e| fail(format!("{}: {e}", mf.display())))?;
    if manifest.name != name {
        return Err(fail(format!("в {} имя {}, а не {name}", mf.display(), manifest.name)));
    }
    let bin = dir.join(&manifest.bin);
    let meta = std::fs::metadata(&bin).map_err(|e| fail(format!("{}: {e}", bin.display())))?;
    if !meta.is_file() || meta.permissions().mode() & 0o111 == 0 {
        return Err(fail(format!("{} — не исполняемый файл", bin.display())));
    }
    awgm_proto::check_sock_len(&module::sock_path(run, &name)).map_err(fail)?;
    Ok(Installed { manifest: Arc::new(manifest), dir, source: Source::Flag, bare: false, shell_pages: false })
}

/// Все `--module`: одно имя дважды — отказ (у двух модулей был бы один сокет).
pub(crate) fn dev_modules(specs: &[&str], run: &Path) -> Result<Vec<Installed>, String> {
    let mut out: Vec<Installed> = Vec::new();
    for spec in specs {
        let i = load_dev_module(spec, run)?;
        if out.iter().any(|o| o.manifest.name == i.manifest.name) {
            return Err(format!("--module {spec}: модуль {} задан дважды", i.manifest.name));
        }
        out.push(i);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_serve;

    /// Каталог модуля для `--module`: манифест с именем `name`, `bin` с правами `mode`.
    #[cfg(feature = "dev")]
    fn dev_dir(t: &Path, dir: &str, name: &str, mode: u32) -> String {
        let d = t.join(dir);
        std::fs::create_dir_all(&d).unwrap();
        let mut m = crate::grant::manifest(&[]);
        m.name = name.parse().unwrap();
        std::fs::write(d.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        let bin = d.join(&m.bin);
        std::fs::write(&bin, b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(mode)).unwrap();
        d.display().to_string()
    }

    // Каждая проверка `--module` отказывает с понятным текстом; сокет — ровно на границе
    // `sun_path`; каталог — канонический. Мутации: без проверки имени, `manifest.name`,
    // `is_file`, бита x; `>` вместо `>=` у длины сокета; без `canonicalize` → красный.
    #[cfg(feature = "dev")]
    #[test]
    fn dev_module_spec_checked() {
        let t = crate::testutil::TmpDir::new("devmod");
        let run = t.join("run");
        let ok = dev_dir(&t, "ok", "hello", 0o755);
        let err = |spec: &str, run: &Path| load_dev_module(spec, run).err().unwrap_or_else(|| panic!("{spec}: принят"));
        let e = err(&ok, &run);
        assert!(e.contains("<имя>=<каталог>"), "{e}");
        let e = err(&format!("Hello={ok}"), &run);
        assert!(e.contains("имя компонента \"Hello\""), "{e}");
        let none = t.join("none");
        let e = err(&format!("hello={}", none.display()), &run);
        assert!(e.contains(&format!("каталог {:?}", none.display().to_string())), "{e}");
        let empty = t.join("empty");
        std::fs::create_dir(&empty).unwrap();
        let e = err(&format!("hello={}", empty.display()), &run);
        assert!(e.contains(&empty.join("manifest.json").display().to_string()), "{e}");
        let e = err(&format!("other={ok}"), &run);
        assert!(e.contains("имя hello, а не other"), "{e}");
        let noexec = dev_dir(&t, "noexec", "hello", 0o644);
        let e = err(&format!("hello={noexec}"), &run);
        assert!(e.contains("не исполняемый"), "{e}");
        let bindir = dev_dir(&t, "bindir", "hello", 0o755);
        let bin = Path::new(&bindir).join("awgm-mod-hello");
        std::fs::remove_file(&bin).unwrap();
        std::fs::create_dir(&bin).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = err(&format!("hello={bindir}"), &run);
        assert!(e.contains("не исполняемый"), "{e}");
        // Пустой каталог — не cwd: отказ, а не `./manifest.json` и `bin` из PATH.
        let e = err("hello=", &run);
        assert!(e.contains("каталог \"\""), "{e}");
        let nobin = dev_dir(&t, "nobin", "hello", 0o755);
        let bin = Path::new(&nobin).join("awgm-mod-hello");
        std::fs::remove_file(&bin).unwrap();
        let e = err(&format!("hello={nobin}"), &run);
        assert!(e.contains(&bin.display().to_string()), "{e}");
        // `<run>/mod-hello.sock`: 108 байт — отказ с длиной, 107 — годен.
        let at = |len: usize| t.join("r".repeat(len - t.as_os_str().len() - "/".len() - "/mod-hello.sock".len()));
        let e = err(&format!("hello={ok}"), &at(108));
        assert!(e.contains("108 байт"), "{e}");
        load_dev_module(&format!("hello={ok}"), &at(107)).unwrap();
        let canon = std::fs::canonicalize(&ok).unwrap();
        let i = load_dev_module(&format!("hello={ok}"), &run).unwrap();
        assert_eq!((i.manifest.name.as_str(), &i.dir), ("hello", &canon));
        // Относительный каталог (от cwd теста) становится абсолютным.
        let up = "../".repeat(std::env::current_dir().unwrap().components().count() - 1);
        let rel = format!("{up}{}", canon.strip_prefix("/").unwrap().display());
        assert!(Path::new(&rel).is_relative());
        let i = load_dev_module(&format!("hello={rel}"), &run).unwrap();
        assert_eq!(i.dir, canon);
    }

    // `--module` повторяется: два флага — два модуля по порядку; одно имя дважды — отказ.
    // Мутации: `parse_serve` с одним `--module`; без проверки повтора → красный.
    #[cfg(feature = "dev")]
    #[test]
    fn dev_module_flag_repeats() {
        let t = crate::testutil::TmpDir::new("devmods");
        let run = t.join("run");
        let (a, b) = (format!("hello={}", dev_dir(&t, "a", "hello", 0o755)), format!("other={}", dev_dir(&t, "b", "other", 0o755)));
        let args = parse_serve(&["--listen", "127.0.0.1:0", "--module", &a, "--module", &b]).unwrap();
        let names: Vec<String> = dev_modules(&args.modules, &run).unwrap().iter().map(|i| i.manifest.name.to_string()).collect();
        assert_eq!(names, ["hello", "other"]);
        let args = parse_serve(&["--module", &a, "--listen", "127.0.0.1:0", "--module", &a]).unwrap();
        let e = dev_modules(&args.modules, &run).expect_err("повтор принят");
        assert!(e.contains("hello") && e.contains("дважды"), "{e}");
    }
}
