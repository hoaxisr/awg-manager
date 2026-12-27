//! Запись пакета и фид, из которого её качать.

use super::*;
use crate::command::OUTPUT_MAX;
use crate::pkgops::feed::MAX_LIST;

// B31, Q6: до установки — update, info и загрузка по одному разу; установка — только вторым
// шагом. Запрос загрузчику: HTTPS, сумма и размер из записи, предел.
#[test]
fn b31_two_steps_run_each_command_once() {
    for upgrade in [false, true] {
        let fx = Fx::new("steps");
        let ops = fx.ops();
        let action = if upgrade { Action::Upgrade } else { Action::Install };
        let ready = if upgrade {
            fx.install_control("0.9.1-1");
            ops.prepare_upgrade()
        } else {
            ops.prepare_install()
        };
        let ready = ready.unwrap();
        assert_eq!(fx.calls(), fx.whole()[..3]);
        assert_eq!(fx.left(), ["firc.ipk"]);
        let going = OpStatus { busy: true, action: Some(action), error: None };
        assert_eq!(fx.lock.status(), going);
        let (result, guard) = ready.install();
        result.unwrap();
        assert_eq!((fx.left(), fx.lock.status()), (vec![], going));
        drop(guard);
        assert_eq!(fx.calls(), fx.whole());
        assert_eq!(
            fx.requests(),
            [FileRequest {
                url: URL.into(),
                out: fx.ipk(),
                max: 8 << 20,
                sha256: Some(SHA.into()),
                size: Some(2244868),
                headers: BTreeMap::new(),
                interface: None,
                dns: None,
            }]
        );
        assert!(fx.left().is_empty());
        assert_eq!(fx.lock.status(), OpStatus::default());
    }
}

// B31, Q6: запись берётся после update; большой вывод info разбирается целиком.
#[test]
fn b31_record_is_read_after_update() {
    let fx = Fx::new("stale");
    let fresh = entry(VERSION, FILENAME, SHA, 5);
    fx.list("fresh", &fresh);
    fx.d.file("fresh-info", format!("{}{fresh}", OTHER.repeat(60)));
    assert!(OTHER.len() * 60 > OUTPUT_MAX);
    fx.publish(&entry("0.10.0-0", "firc_old.ipk", SHA, 5));
    fx.hook("update", "L=\"$D/root/opt/var/opkg-lists\"; mv \"$L/fresh\" \"$L/hoaxisr\"; mv \"$D/fresh-info\" \"$D/info\"");
    fx.install().unwrap();
    assert_eq!(fx.requests()[0].url, URL);
}

// B31: фид — тот, чей список содержит запись с тем же именем, версией, файлом и суммой;
// сжаты только списки `src/gz`.
#[test]
fn b31_feed_is_found_by_whole_record() {
    let ours = entry(VERSION, FILENAME, SHA, 2244868);
    for (name, near) in [
        ("package", ours.replace("Package: firc\n", "Package: tunvless\n")),
        ("version", ours.replace("Version: 0.10.0-1\n", "Version: 0.10.0-2\n")),
        ("file", ours.replace(FILENAME, "firc_other.ipk")),
        ("sum", ours.replace(SHA, &"0".repeat(64))),
        // Поля двух соседних записей не складываются в одну.
        ("split", ours.replace("Filename:", "\nFilename:")),
    ] {
        let fx = Fx::new(name);
        fx.list("entware", &format!("{near}{OTHER}"));
        fx.install().unwrap();
        assert_eq!(fx.requests()[0].url, URL, "{name}");
    }

    let fx = Fx::new("plain");
    fx.d.file("root/opt/etc/opkg/awg_manager.conf", "src hoaxisr http://repo.hoaxisr.ru/mipsel-k3.4/\n");
    fx.d.file("root/opt/var/opkg-lists/hoaxisr", ours.replace('\n', "\r\n").replace(SHA, &SHA.to_uppercase()));
    fx.install().unwrap();
    assert_eq!(fx.requests()[0].url, URL);
}

// B31: записи нет ни в одном списке — отказ без загрузки; непрочитанные списки — в тексте.
// Нечитаемый список не мешает, если запись нашлась в другом.
#[test]
fn b31_unlisted_record_is_refused_with_read_errors() {
    let refused = |fx: &Fx| {
        let e = fx.install().unwrap_err();
        assert!(matches!(e, PackageOpError::Refused(_)), "{e}");
        assert_eq!(fx.calls(), LOOKUP);
        e.to_string()
    };
    let fx = Fx::new("unlisted");
    fx.list("hoaxisr", OTHER);
    let e = refused(&fx);
    assert!(e.contains("0.10.0-1 нет в списках") && !e.contains("не прочитан"), "{e}");

    let fx = Fx::new("unread");
    fs::remove_file(fx.d.join("root/opt/var/opkg-lists/entware")).unwrap();
    // Список `src/gz` лежит несжатым.
    fx.d.file("root/opt/var/opkg-lists/hoaxisr", entry(VERSION, FILENAME, SHA, 2244868));
    let e = refused(&fx);
    assert!(e.contains("фида entware не прочитан: ") && e.contains("фида hoaxisr не прочитан: "), "{e}");

    let fx = Fx::new("no-feeds");
    fs::remove_dir_all(fx.d.join("root/opt/etc")).unwrap();
    refused(&fx);

    let fx = Fx::new("one-unread");
    fx.d.file("root/opt/var/opkg-lists/entware", "не gzip");
    fx.install().unwrap();
    assert_eq!(fx.requests()[0].url, URL);
}

// B31: у распакованного списка есть предел.
#[test]
fn b31_unpacked_list_is_bounded() {
    let fx = Fx::new("bomb");
    fx.d.file("root/opt/var/opkg-lists/hoaxisr", [gz(&vec![b' '; MAX_LIST as usize]), gz(entry(VERSION, FILENAME, SHA, 2244868).as_bytes())].concat());
    let e = fx.install().unwrap_err().to_string();
    assert!(e.contains("фида hoaxisr не прочитан: распакованный больше"), "{e}");
}

// B31: http:// фида — это https:// загрузки; прочие схемы — отказ до загрузки.
#[test]
fn b31_feed_scheme() {
    for (base, url) in [
        ("https://repo.hoaxisr.ru/mipsel-k3.4/", Some(URL)),
        ("http://repo.hoaxisr.ru/mipsel-k3.4", Some(URL)),
        ("ftp://repo.hoaxisr.ru/mipsel-k3.4", None),
        ("file:///opt/feed", None),
    ] {
        let fx = Fx::new("scheme");
        fx.d.file("root/opt/etc/opkg/awg_manager.conf", format!("src/gz hoaxisr {base}\n"));
        let r = fx.install();
        assert_eq!(fx.requests().first().map(|r| r.url.as_str()), url, "{base}");
        assert_eq!(r.is_ok(), url.is_some(), "{base}");
        if let Err(e) = r {
            assert!(e.to_string().contains("адрес фида hoaxisr — не http и не https"), "{e}");
        }
    }
}

// B31: каталог списков — из `lists_dir` в любом из двух видов, без него — умолчание opkg.
#[test]
fn b31_lists_dir_is_taken_from_config() {
    for (line, dir) in [
        ("lists_dir ext /opt/lists", "opt/lists"),
        ("option lists_dir /opt/lists", "opt/lists"),
        ("option overlay_root /opt/lists", "opt/var/opkg-lists"),
    ] {
        let fx = Fx::new("lists");
        fx.d.file("root/opt/etc/opkg.conf", format!("dest root /\n{line}\n"));
        let lists = fx.d.join("root/opt/var/opkg-lists");
        let to = fx.d.join("root").join(dir);
        fs::rename(&lists, fx.d.join("moved")).unwrap();
        fs::rename(fx.d.join("moved"), to).unwrap();
        assert_eq!(fx.install(), Ok(()), "{line}");
        assert_eq!(fx.requests()[0].url, URL, "{line}");
    }
}

// B31: из каталога opkg читаются только `*.conf` — как это делает opkg; байты не в UTF-8 в них
// не мешают.
#[test]
fn b31_only_conf_files_are_read_and_any_bytes_are_fine() {
    let fx = Fx::new("conf");
    fx.d.file("root/opt/etc/opkg/zz.conf.bak", "lists_dir ext /opt/nowhere\n");
    fx.d.file("root/opt/etc/opkg/awg_manager.conf", [b"# \xcf\xf0\xe8\xe2\xe5\xf2\n", OUR_CONF.as_bytes()].concat());
    fx.install().unwrap();
    assert_eq!(fx.requests()[0].url, URL);
}
