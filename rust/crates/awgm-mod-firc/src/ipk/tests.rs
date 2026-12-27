use super::*;
use crate::test_ipk::{header, ipk, tar_gz};
use awgm_devkit::TmpDir;
use flate2::Compression;
use flate2::write::GzEncoder;
use tar::Builder;

mod limits;
mod version;

struct TempFile {
    _dir: TmpDir,
    path: PathBuf,
}

impl TempFile {
    fn with_bytes(name: &str, bytes: &[u8]) -> Self {
        let dir = TmpDir::new("ipk");
        let path = dir.file(name, bytes);
        Self { _dir: dir, path }
    }
}

fn tar_gz_with_builder(build: impl FnOnce(&mut Builder<GzEncoder<Vec<u8>>>)) -> Vec<u8> {
    let mut builder = Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
    build(&mut builder);
    let encoder = builder.into_inner().expect("tar закрывается");
    encoder.finish().expect("gzip закрывается")
}
