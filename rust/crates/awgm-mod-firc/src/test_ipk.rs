//! Сборка ipk и его членов в тестах модуля.

use flate2::Compression;
use flate2::write::GzEncoder;
use tar::{Builder, EntryType, Header};

pub fn header(size: u64, kind: EntryType) -> Header {
    let mut header = Header::new_gnu();
    header.set_size(size);
    header.set_mode(0o644);
    header.set_mtime(0);
    header.set_entry_type(kind);
    header.set_cksum();
    header
}

pub fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let encoder = GzEncoder::new(Vec::new(), Compression::default());
    let mut builder = Builder::new(encoder);
    for (name, body) in entries {
        let mut header = header(body.len() as u64, EntryType::Regular);
        builder
            .append_data(&mut header, name, *body)
            .expect("член tar добавляется");
    }
    let encoder = builder.into_inner().expect("tar закрывается");
    encoder.finish().expect("gzip закрывается")
}

pub fn ipk(control_name: &str, control: &[u8]) -> Vec<u8> {
    let control_tgz = tar_gz(&[(control_name, control)]);
    tar_gz(&[
        ("debian-binary", b"2.0\n"),
        ("control.tar.gz", &control_tgz),
    ])
}
