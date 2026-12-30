use serde_json::json;

use super::*;

fn conf(params: serde_json::Value) -> Result<String, &'static str> {
    render(&serde_json::from_value(params).unwrap(), 13255, "203.0.113.5:51820".parse().unwrap())
}

/// До заданных параметров — одно и то же.
const HEAD: &str = "[main]\nsource-if = 127.0.0.1\nsource-lport = 13255\ntarget = 203.0.113.5:51820\nverbose = INFO\nthreads = 2\n";

// B41, B42. Мутации: `obfuscate-bytes` выше `masking`; другой `threads`; незаданное пишется; `in-timeout` без
// умолчания или 0 за незаданный → красный.
#[test]
fn phobos_b42_config_has_only_the_given_params_in_order() {
    assert_eq!(conf(json!({"key": "а#б = в"})).unwrap(), format!("{HEAD}key = а#б = в\nin-timeout = 12\n"));
    let all = json!({"key": "к", "masking": "MEDIA", "idleTimeout": 300, "inTimeout": 0, "maxDummy": 45,
        "obfuscateBytes": 0, "mediaPt": 96, "mediaSsrc": 4294967295u32, "mediaClock": 90});
    let want = "key = к\nmasking = MEDIA\nidle-timeout = 300\nin-timeout = 0\nmax-dummy = 45\nobfuscate-bytes = 0\n\
        media-pt = 96\nmedia-ssrc = 4294967295\nmedia-clock = 90\n";
    assert_eq!(conf(all).unwrap(), format!("{HEAD}{want}"));
}

// B43. Мутация: не сверять ключ → строка из ключа стала бы параметром движка: красный.
#[test]
fn phobos_b43_key_cannot_bring_a_line_of_its_own() {
    for key in ["к\nstatic-bindings = 1", "к\r", "", " к"] {
        let refused = conf(json!({"key": key})).unwrap_err();
        assert!(!refused.contains("static"), "{refused}");
    }
}
