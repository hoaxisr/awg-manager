//! Версия из control и отказы на битом архиве.

use super::*;
use std::fs;
use std::io::Write;

// B34: TestOpkgDownload_Primary — версия читается из control.
#[test]
fn b34_reads_version_from_control() {
    let file = TempFile::with_bytes(
        "firc.ipk",
        &ipk("control", b"Package: firc\nVersion: 0.9.0-1\n"),
    );
    assert_eq!(
        version_from_ipk(&file.path).expect("версия читается"),
        "0.9.0-1"
    );
}

// B34: имя control может иметь префикс ./; CRLF и пробелы вокруг версии.
#[test]
fn b34_accepts_dot_slash_name_and_crlf() {
    let file = TempFile::with_bytes(
        "firc.ipk",
        &ipk("./control", b"Package: firc\r\nVersion:  0.9.1-2  \r\n"),
    );
    assert_eq!(
        version_from_ipk(&file.path).expect("версия читается"),
        "0.9.1-2"
    );
}

// B34: реальная раскладка Entware: data.tar.gz идёт до control.tar.gz.
#[test]
fn b34_reads_version_when_data_precedes_control() {
    let data_tgz = tar_gz(&[("./opt/bin/firc", &[b'x'; 64 * 1024])]);
    let control_tgz = tar_gz(&[
        ("conffiles", b"/etc/firc/firc.conf\n"),
        ("control", b"Package: firc\nVersion: 0.9.2-1\n"),
        ("postinst", b"#!/bin/sh\n"),
    ]);
    let package = tar_gz(&[
        ("./debian-binary", b"2.0\n"),
        ("./data.tar.gz", &data_tgz),
        ("./control.tar.gz", &control_tgz),
    ]);
    let file = TempFile::with_bytes("entware.ipk", &package);
    assert_eq!(
        version_from_ipk(&file.path).expect("версия читается"),
        "0.9.2-1"
    );
}

// B34: TestOpkgDownload_PrimaryNoVersion — без Version ошибка, файл не меняется.
#[test]
fn b34_rejects_control_without_version() {
    let file = TempFile::with_bytes("firc.ipk", &ipk("control", b"Package: firc\n"));
    let before = fs::read(&file.path).expect("ipk читается");
    let error = version_from_ipk(&file.path).expect_err("нужна ошибка");
    assert!(matches!(error, IpkError::MissingVersion { .. }), "{error}");
    assert_eq!(fs::read(&file.path).expect("ipk читается"), before);
}

// B34: пустая Version не принимается; ищется следующая непустая строка.
#[test]
fn b34_skips_empty_version_and_uses_next() {
    let file = TempFile::with_bytes(
        "firc.ipk",
        &ipk("control", b"Version:\nVersion:   \nVersion: 1.0-1\n"),
    );
    assert_eq!(
        version_from_ipk(&file.path).expect("версия читается"),
        "1.0-1"
    );
}

// B34: повреждённый IPK и отсутствие нужных членов — InvalidArchive.
#[test]
fn b34_reports_missing_members_and_broken_archives() {
    let missing_control_tgz =
        TempFile::with_bytes("no-member.ipk", &tar_gz(&[("debian-binary", b"2.0\n")]));
    let error = version_from_ipk(&missing_control_tgz.path).expect_err("нужна ошибка");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. } if message.contains("control.tar.gz")),
        "{error}"
    );

    let no_control = tar_gz(&[]);
    let missing_control = TempFile::with_bytes(
        "no-control.ipk",
        &tar_gz(&[("control.tar.gz", &no_control)]),
    );
    let error = version_from_ipk(&missing_control.path).expect_err("нужна ошибка");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. } if message.contains("control")),
        "{error}"
    );

    let broken = TempFile::with_bytes("broken.ipk", b"not a gzip archive");
    assert!(matches!(
        version_from_ipk(&broken.path).expect_err("нужна ошибка"),
        IpkError::InvalidArchive { .. }
    ));
}

// B34: ошибка открытия файла отделена от ошибки формата.
#[test]
fn b34_reports_io_error_for_missing_file() {
    let dir = TmpDir::new("ipk");
    let path = dir.join("missing.ipk");
    assert!(matches!(
        version_from_ipk(&path).expect_err("нужна ошибка"),
        IpkError::Io { .. }
    ));
}

// B34: обрезанный член tar и повреждённая контрольная сумма заголовка отклоняются.
#[test]
fn b34_rejects_truncated_member_and_bad_tar_header() {
    let mut truncated = header(100, EntryType::Regular);
    truncated.set_path("control").expect("короткое имя");
    truncated.set_cksum();
    let mut raw_tar = truncated.as_bytes().to_vec();
    raw_tar.extend_from_slice(&[b'x'; 10]);
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw_tar).expect("gzip пишется");
    let truncated_tgz = encoder.finish().expect("gzip закрывается");
    let package = tar_gz(&[("./control.tar.gz", &truncated_tgz)]);
    let file = TempFile::with_bytes("truncated.ipk", &package);
    let error = version_from_ipk(&file.path).expect_err("нужен отказ обрезки");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. }
            if message.contains("control") && message.contains("обрезана")),
        "{error}"
    );

    let mut bad_header = header(15, EntryType::Regular);
    bad_header.set_path("control").expect("короткое имя");
    bad_header.set_cksum();
    let mut bytes = bad_header.as_bytes().to_vec();
    bytes[0] = b'X';
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&bytes).expect("gzip пишется");
    let bad_tgz = encoder.finish().expect("gzip закрывается");
    let package = tar_gz(&[("./control.tar.gz", &bad_tgz)]);
    let file = TempFile::with_bytes("bad-header.ipk", &package);
    let error = version_from_ipk(&file.path).expect_err("нужен отказ контрольной суммы");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. }
            if message.contains("control")),
        "{error}"
    );
}

// B34: цель должна быть обычным файлом, а не каталогом/ссылкой с тем же именем.
#[test]
fn b34_rejects_non_regular_target_member() {
    let package = tar_gz_with_builder(|builder| {
        let mut directory = header(0, EntryType::Directory);
        builder
            .append_data(&mut directory, "control.tar.gz", &[][..])
            .expect("каталог с именем цели добавляется");
    });
    let file = TempFile::with_bytes("dir-target.ipk", &package);
    let error = version_from_ipk(&file.path).expect_err("каталог не член");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. }
            if message.contains("control.tar.gz") && message.contains("обычным файлом")),
        "{error}"
    );
}
