//! Закреплённая версия движка (B1): автор — Ground-Zerro, GPL-3.0; сами файлы не распространяем,
//! роутер качает их у автора.

/// Каталог движка вне каталогов модуля: их ядро стирает (`MODULES.md` §0). Снимается хуком.
pub const DIR: &str = "/opt/lib/awgm/phobos";

#[derive(Clone, Copy)]
pub struct Pin {
    pub version: &'static str,
    pub url: &'static str,
    pub size: u64,
    pub sha256: &'static str,
}

macro_rules! pin {
    ($arch:literal, $size:literal, $sha256:literal) => {
        Pin {
            version: "1.5.0",
            // Коммит тега 1.5.0, а не имя тега: тег можно переставить.
            url: concat!(
                "https://raw.githubusercontent.com/Ground-Zerro/Phobos/826075248530ba9ec056d3772e7b78cceb428fb0",
                "/src/phobos-obfuscator/bin/wg-obfuscator-",
                $arch
            ),
            size: $size,
            sha256: $sha256,
        }
    };
}

pub const MIPSEL: Pin = pin!("mipsel", 817220, "1c9b482f37692a16441f7eb33ac9abe18b18a443a8a6c293a37505c5e2402590");
pub const MIPS: Pin = pin!("mips", 817220, "679a222d53be389e0e085d6c634f520b5f74b7e2f2b185688d875fae78e6dece");
pub const AARCH64: Pin = pin!("aarch64", 764312, "3d90569efd9978d585013e4616e90c92b0792c4358ad3efc7bfea3b52a8b06fd");

/// Файл этого роутера. На машине разработчика движок не запускается — берётся mipsel.
pub const OWN: Pin = if cfg!(target_arch = "aarch64") {
    AARCH64
} else if cfg!(target_endian = "big") {
    MIPS
} else {
    MIPSEL
};
