//! Ссылка `phobos://<base64url(conf)>#<имя>` (B13–B15) и имя туннеля.

use awgm_proto::fail::Fail;
use awgm_proto::uri::percent_decode;
use base64::Engine;
use base64::alphabet::URL_SAFE;
use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};

use crate::refusal;

/// Предел ссылки (B13).
pub const LINK_MAX: usize = 96 * 1024;
/// Имя по умолчанию (B15).
pub const DEFAULT_NAME: &str = "PhobosWG";
/// Предел имени в байтах — тот же, что у ядра.
const NAME_MAX: usize = 256;

const BASE64URL: GeneralPurpose =
    GeneralPurpose::new(&URL_SAFE, GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent));

/// Тело после схемы; `None` — это не ссылка `phobos://`.
pub fn payload(text: &str) -> Option<&str> {
    let text = text.trim();
    let (scheme, rest) = text.split_at_checked("phobos://".len())?;
    scheme.eq_ignore_ascii_case("phobos://").then_some(rest)
}

/// Тело ссылки без схемы → текст `.conf` и имя из `#…`.
pub fn decode(rest: &str) -> Result<(String, Option<String>), Fail> {
    let (body, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let bytes = BASE64URL.decode(body).ok().filter(|b| !b.is_empty());
    let bytes = bytes.ok_or_else(|| refusal::link("ссылка phobos:// повреждена или неизвестной версии"))?;
    let text = String::from_utf8(bytes).map_err(|_| refusal::config("text", "в ссылке не UTF-8"))?;
    let name = clean(&percent_decode(fragment)).filter(|n| n != "none");
    Ok((text, name))
}

/// Имя без управляющих символов и не длиннее предела; пустое — `None`.
pub fn clean(name: &str) -> Option<String> {
    let mut name: String = name.chars().filter(|c| !c.is_control()).collect();
    name.truncate(name.floor_char_boundary(NAME_MAX));
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}
