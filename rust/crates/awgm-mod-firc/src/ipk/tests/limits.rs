//! Пределы объёма, числа заголовков и расширений tar.

use super::*;

// B34: control больше 1 MiB читается только в пределах лимита; Version в начале доступна.
#[test]
fn b34_caps_control_reading_at_one_mebibyte() {
    let mut control = b"Version: 0.9.2-1\n".to_vec();
    control.resize(MEMBER_LIMIT as usize + 64 * 1024, b'x');
    let file = TempFile::with_bytes("big-control.ipk", &ipk("control", &control));
    assert_eq!(
        version_from_ipk(&file.path).expect("версия читается"),
        "0.9.2-1"
    );
}

// B34: Version после первого мегабайта не читается — предел сохраняется.
#[test]
fn b34_does_not_scan_control_past_limit() {
    let mut control = vec![b'x'; MEMBER_LIMIT as usize + 1];
    control.extend_from_slice(b"\nVersion: 0.9.2-1\n");
    let file = TempFile::with_bytes("late-version.ipk", &ipk("control", &control));
    assert!(matches!(
        version_from_ipk(&file.path).expect_err("нужна ошибка"),
        IpkError::MissingVersion { .. }
    ));
}

// B34: control ровно на пределе 1 MiB читается целиком, включая Version в конце.
#[test]
fn b34_accepts_control_exactly_at_member_limit() {
    let tail = b"Version: 3.0-1\n";
    let mut control = vec![b'\n'; MEMBER_LIMIT as usize - tail.len()];
    control.extend_from_slice(tail);
    assert_eq!(control.len() as u64, MEMBER_LIMIT);
    let file = TempFile::with_bytes("exact-control.ipk", &ipk("control", &control));
    assert_eq!(
        version_from_ipk(&file.path).expect("предельный control читается"),
        "3.0-1"
    );
}

// B34: точный предел распаковки допустим, лишний байт — ошибка.
#[test]
fn b34_bounded_reader_enforces_exact_limit() {
    let mut exact = BoundedReader::new(Cursor::new(vec![b'x'; 16]), 16);
    let mut data = Vec::new();
    exact
        .read_to_end(&mut data)
        .expect("точный предел читается");
    assert_eq!(data.len(), 16);
    assert_eq!(0, exact.read(&mut [0u8; 1]).expect("поток закончился"));

    let mut over = BoundedReader::new(Cursor::new(vec![b'x'; 17]), 16);
    let mut data = Vec::new();
    let error = over.read_to_end(&mut data).expect_err("лишний байт");
    assert!(error.to_string().contains("предел"), "{error}");
    assert_eq!(data.len(), 16);
}

// B34: чрезмерное расширение внешнего архива до control.tar.gz ограничено пределом.
#[test]
fn b34_rejects_outer_oversized_expansion_before_control() {
    let control_tgz = tar_gz(&[("control", b"Version: 9.9.9\n")]);
    let package = tar_gz_with_builder(|builder| {
        let huge = OUTER_DECOMPRESSED_LIMIT + 1024;
        let mut data_header = header(huge, EntryType::Regular);
        builder
            .append_data(&mut data_header, "./data.tar.gz", io::repeat(0).take(huge))
            .expect("большой член tar пишется потоково");
        let mut control_header = header(control_tgz.len() as u64, EntryType::Regular);
        builder
            .append_data(
                &mut control_header,
                "./control.tar.gz",
                control_tgz.as_slice(),
            )
            .expect("control.tar.gz добавляется");
    });
    let file = TempFile::with_bytes("outer-large.ipk", &package);
    let error = version_from_ipk(&file.path).expect_err("нужен отказ лимита");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. }
            if message.contains("control.tar.gz") && message.contains("предел")),
        "{error}"
    );
}

// B34, B31: файл в пределах загрузки не упирается в предел распакованного, даже если
// распаковывается в больший объём.
#[test]
fn b34_accepts_any_package_the_download_limit_allows() {
    let control_tgz = tar_gz(&[("control", b"Version: 9.9.9\n")]);
    // Несжимаемое почти на весь файл и мегабайт сжимаемого.
    let mut x = 1u64;
    let mut data: Vec<u8> = std::iter::repeat_with(|| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()
    })
    .take(MAX_IPK as usize / 8 - 16 * 1024)
    .flatten()
    .collect();
    data.resize(data.len() + (1 << 20), 0);
    let package = tar_gz(&[("./data.tar.gz", &data), ("./control.tar.gz", &control_tgz)]);
    let len = package.len() as u64;
    assert!(len <= MAX_IPK && len > MAX_IPK - (256 << 10) && data.len() as u64 > MAX_IPK, "{len}");
    let file = TempFile::with_bytes("limit.ipk", &package);
    assert_eq!(version_from_ipk(&file.path).unwrap(), "9.9.9");
}

// B34: чрезмерное расширение вложенного control.tar.gz ограничено пределом.
#[test]
fn b34_rejects_inner_oversized_expansion_before_control() {
    let control_tgz = tar_gz_with_builder(|builder| {
        let huge = INNER_DECOMPRESSED_LIMIT + 1024;
        let mut data_header = header(huge, EntryType::Regular);
        builder
            .append_data(&mut data_header, "junk", io::repeat(0).take(huge))
            .expect("большой член control пишется потоково");
        let control_body = b"Version: 9.9.9\n";
        let mut control_header = header(control_body.len() as u64, EntryType::Regular);
        builder
            .append_data(&mut control_header, "control", &control_body[..])
            .expect("control добавляется");
    });
    let package = tar_gz(&[("./control.tar.gz", &control_tgz)]);
    let file = TempFile::with_bytes("inner-large.ipk", &package);
    let error = version_from_ipk(&file.path).expect_err("нужен отказ лимита");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. }
            if message.contains("control") && message.contains("предел")),
        "{error}"
    );
}

// B34: предельное число tar-заголовков: ровно предел допустим, следующий — ошибка.
#[test]
fn b34_limits_tar_header_count() {
    let make_control_tgz = |fillers: usize| {
        tar_gz_with_builder(|builder| {
            for index in 0..fillers {
                let mut filler = header(0, EntryType::Regular);
                builder
                    .append_data(&mut filler, format!("f{index}"), &[][..])
                    .expect("пустой член tar добавляется");
            }
            let body = b"Version: 1.0-1\n";
            let mut control = header(body.len() as u64, EntryType::Regular);
            builder
                .append_data(&mut control, "control", &body[..])
                .expect("control добавляется");
        })
    };

    let at_limit = make_control_tgz(MAX_HEADERS - 1);
    let package = tar_gz(&[("./control.tar.gz", &at_limit)]);
    let file = TempFile::with_bytes("at-header-limit.ipk", &package);
    assert_eq!(
        version_from_ipk(&file.path).expect("предел заголовков достижим"),
        "1.0-1"
    );

    let over_limit = make_control_tgz(MAX_HEADERS);
    let package = tar_gz(&[("./control.tar.gz", &over_limit)]);
    let file = TempFile::with_bytes("over-header-limit.ipk", &package);
    let error = version_from_ipk(&file.path).expect_err("нужен отказ по заголовкам");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. }
            if message.contains("заголовков tar") && message.contains("control")),
        "{error}"
    );
}

// B34: расширенные заголовки ограничены; PAX path поддерживается, size — нет.
#[test]
fn b34_limits_extended_headers_and_supports_pax_path() {
    let pax_control = tar_gz_with_builder(|builder| {
        builder
            .append_pax_extensions([("path", b"./control".as_slice())])
            .expect("PAX path пишется");
        let body = b"Version: 2.0-1\n";
        let mut member = header(body.len() as u64, EntryType::Regular);
        builder
            .append_data(&mut member, "placeholder", &body[..])
            .expect("член с PAX path добавляется");
    });
    let package = tar_gz(&[("./control.tar.gz", &pax_control)]);
    let file = TempFile::with_bytes("pax-path.ipk", &package);
    assert_eq!(
        version_from_ipk(&file.path).expect("PAX path применяется"),
        "2.0-1"
    );

    let long_path = format!("./{}", "x".repeat(MAX_EXTENDED_HEADER as usize));
    let long_name = tar_gz_with_builder(|builder| {
        let mut skipped = header(0, EntryType::Regular);
        builder
            .append_data(&mut skipped, &long_path, &[][..])
            .expect("GNU longname пишется");
        let body = b"Version: 2.1-1\n";
        let mut control = header(body.len() as u64, EntryType::Regular);
        builder
            .append_data(&mut control, "control", &body[..])
            .expect("control после длинного имени");
    });
    let package = tar_gz(&[("./control.tar.gz", &long_name)]);
    let file = TempFile::with_bytes("gnu-longname.ipk", &package);
    let error = version_from_ipk(&file.path).expect_err("длинный longname ограничен");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. }
            if message.contains("расширенный заголовок tar") && message.contains("control")),
        "{error}"
    );

    let pax_size = tar_gz_with_builder(|builder| {
        builder
            .append_pax_extensions([("size", b"20".as_slice())])
            .expect("PAX size пишется");
        let body = b"Version: 2.2-1\n";
        let mut control = header(body.len() as u64, EntryType::Regular);
        builder
            .append_data(&mut control, "control", &body[..])
            .expect("член с PAX size добавляется");
    });
    let package = tar_gz(&[("./control.tar.gz", &pax_size)]);
    let file = TempFile::with_bytes("pax-size.ipk", &package);
    let error = version_from_ipk(&file.path).expect_err("PAX size отклоняется");
    assert!(
        matches!(error, IpkError::InvalidArchive { ref message, .. }
            if message.contains("PAX") && message.contains("control")),
        "{error}"
    );
}
