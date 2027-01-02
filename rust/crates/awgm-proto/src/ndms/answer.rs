//! Прочитан ли ответ RCI: отказ NDMS приходит и внутри ответа 200, и список с ним — «не прочитано», а не «пусто».
//! Сразу после сноса интерфейса `show/rc/ip/route` отдаёт `{"route":[],"status":[{"status":"error",…}]}` (KN-1810,
//! 5.02.C.2, 02.01.2027).

use serde_json::{Map, Value};

/// Обход всех объектов дерева на любой глубине.
pub fn walk(v: &Value, f: &mut impl FnMut(&Map<String, Value>)) {
    match v {
        Value::Object(o) => {
            f(o);
            o.values().for_each(|c| walk(c, f));
        }
        Value::Array(a) => a.iter().for_each(|c| walk(c, f)),
        _ => {}
    }
}

/// Отказ этого объекта: `status` — `"error"` (без учёта регистра), скаляром или элементом массива; значение — `message`.
fn refused(o: &Map<String, Value>) -> Option<String> {
    let error = |s: &Value| s.as_str().is_some_and(|s| s.eq_ignore_ascii_case("error"));
    let status = o.get("status")?;
    let is = error(status) || status.as_array().is_some_and(|a| a.iter().any(error));
    is.then(|| o.get("message").and_then(Value::as_str).unwrap_or_default().to_owned())
}

/// Сообщения всех отказов ответа, на любой глубине.
pub fn status_errors(resp: &Value) -> Vec<String> {
    let mut out = Vec::new();
    walk(resp, &mut |o| out.extend(refused(o)));
    out
}

/// Ответ-объект без отказа; `Err` — причина. Отказ внутри отдельной записи ответа не отменяет: такую судит тот, кто
/// её разбирает.
pub fn accepted(v: &Value) -> Result<&Value, String> {
    let Some(o) = v.as_object() else { return Ok(v) };
    let listed = || o.get("status")?.as_array()?.iter().filter_map(Value::as_object).find_map(refused);
    refused(o).or_else(listed).map_or(Ok(v), |why| Err(reason(why)))
}

/// Записи списка настроек: массив объектов, одна запись плоским объектом или `{}` — ни одной. `Err` — список не
/// прочитан: отказ на любой глубине или другая форма.
pub fn listed(v: &Value) -> Result<&[Value], String> {
    if let Some(why) = status_errors(v).into_iter().next() {
        return Err(reason(why));
    }
    match v {
        Value::Array(all) if all.iter().all(Value::is_object) => Ok(all),
        Value::Object(one) if one.is_empty() => Ok(&[]),
        Value::Object(one) if !one.values().any(|v| v.is_array() || v.is_object()) => Ok(std::slice::from_ref(v)),
        _ => Err(strange()),
    }
}

fn reason(why: String) -> String {
    if why.is_empty() { "отказ без причины".into() } else { why }
}

pub(super) fn strange() -> String {
    "незнакомая форма списка".to_owned()
}

#[cfg(test)]
mod tests {
    use awgm_devkit::unread;
    use serde_json::json;

    use super::*;

    // Дословно: batcher_nested_error_test.go, client_test.go (F532).
    #[test]
    fn rci_b1_nested_status_error_fails() {
        let sstp = json!({"show": {"rc": {"status": [{"status": "error", "code": "1179781", "message": "not found: \"show/rc/sstp-server\""}]}}});
        assert_eq!(status_errors(&sstp), [r#"not found: "show/rc/sstp-server""#]);
        let deep = json!({"show": {"rc": {"nosuch": {"status": [{"status": "error", "message": "not found: \"show/rc/nosuch/deeper\""}]}}}});
        assert_eq!(status_errors(&deep), [r#"not found: "show/rc/nosuch/deeper""#]);
        assert!(status_errors(&json!({"show": {"version": {"release": "5.02"}}})).is_empty());
    }

    #[test]
    fn rci_b1_status_array_error_fails() {
        let r = json!({"a":{"status":["message","ERROR"],"message":"boom"}});
        assert_eq!(status_errors(&r), vec!["boom"]);
        let r = json!([{"status":[{"status":"error","message":"one"},{"status":"message","message":"x"}]}]);
        assert_eq!(status_errors(&r), vec!["one"]);
    }

    #[test]
    fn rci_b1_status_case_insensitive() {
        assert_eq!(status_errors(&json!({"status":"Error","message":"m"})), vec!["m"]);
        assert_eq!(status_errors(&json!({"status":"ERROR","message":"n"})), vec!["n"]);
    }

    #[test]
    fn rci_b1_message_status_is_not_error() {
        let r = json!({"interface":{"status":[{"status":"message","code":"6553601","message":"\"Wireguard1\" interface created."}]}});
        assert!(status_errors(&r).is_empty());
    }

    // Формы — стенд 29.12 и 02.01, объекты — 2.x. Мутации: отказ не смотрят — целиком или только у записи; `{}` — запись;
    // одна запись — не список; объект со списком внутри или список не из объектов принят → красный.
    #[test]
    fn a_list_is_read_or_refused() {
        let two = json!([{"host": "192.0.2.7"}, {"default": true}]);
        assert_eq!(listed(&two), Ok(two.as_array().unwrap().as_slice()));
        let one = json!({"prefix": "2001:db8::/32"});
        assert_eq!(listed(&one), Ok(std::slice::from_ref(&one)));
        assert_eq!((listed(&json!([])), listed(&json!({}))), (Ok(&[][..]), Ok(&[][..])));
        let why = || Err("unable to resolve interface names.".to_owned());
        assert_eq!((listed(&unread()), listed(&json!([{"host": "192.0.2.7"}, unread()]))), (why(), why()));
        assert_eq!(listed(&json!({"status": "error"})), Err("отказ без причины".into()));
        for odd in [json!(null), json!("x"), json!(["x"]), json!({"route": []}), json!({"video": {"interface": "ISP"}})] {
            assert_eq!(listed(&odd), Err(strange()), "{odd}");
        }
    }

    // Мутации: отказ скаляром или в массиве не смотрят; вложенный отказ одной записи отменяет ответ → красный.
    #[test]
    fn an_object_is_read_or_refused() {
        assert_eq!(accepted(&unread()), Err("unable to resolve interface names.".into()));
        assert_eq!(accepted(&json!({"status": "error", "message": "no"})), Err("no".into()));
        for fine in [json!({"Policy0": unread()}), json!({"status": [{"status": "message", "message": "ok"}]}), json!([])] {
            assert_eq!(accepted(&fine), Ok(&fine));
        }
    }
}
