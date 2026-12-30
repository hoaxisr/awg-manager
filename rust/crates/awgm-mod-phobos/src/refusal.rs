//! Отказы импорта (B13–B36). Присланное в текст не попадает: в нём ключи (B25, B65).

use awgm_proto::fail::Fail;

pub fn config(field: &str, why: &str) -> Fail {
    Fail::module(400, "phobos.config_invalid", why).with_details(serde_json::json!({ "field": field }))
}

pub fn link(why: &str) -> Fail {
    Fail::module(400, "phobos.link_invalid", why)
}

pub fn socks5() -> Fail {
    Fail::module(400, "phobos.socks5_unsupported", "это конфигурация SOCKS5: поддерживается только PhobosWG в режиме WireGuard")
}
