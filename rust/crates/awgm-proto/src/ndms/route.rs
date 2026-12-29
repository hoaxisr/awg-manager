//! Маршруты: разбор `show/ip/route`.

use serde_json::Value;

/// Записи ответа `show/ip/route`: массив, у части прошивок — под `route`. `None` — другая форма.
pub fn entries(routes: &Value) -> Option<&Vec<Value>> {
    routes.as_array().or_else(|| routes.get("route").and_then(Value::as_array))
}

/// Интерфейс действующего маршрута по умолчанию.
pub fn default_iface(routes: &Value) -> Option<String> {
    let text = |e: &Value, key: &str| e[key].as_str().map(str::trim).unwrap_or_default().to_owned();
    let default = entries(routes)?.iter().filter(|e| matches!(text(e, "destination").as_str(), "0.0.0.0/0" | "default") && e["reject"] != true);
    default.map(|e| text(e, "interface")).find(|i| !i.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутации: `reject` не пропускается; запись без интерфейса принята; форма `route` не читается: красный.
    #[test]
    fn default_iface_b21_skips_rejecting_and_unnamed() {
        let routes = json!([
            {"destination": "0.0.0.0/0", "interface": "Bridge0", "reject": true},
            {"destination": "default", "interface": " "},
            {"destination": "10.0.0.0/8", "interface": "Wireguard0"},
            {"destination": "default", "interface": "PPPoE0"},
        ]);
        assert_eq!(default_iface(&routes).as_deref(), Some("PPPoE0"));
        assert_eq!(default_iface(&json!({"route": routes})).as_deref(), Some("PPPoE0"));
        assert_eq!(default_iface(&json!({})), None);
    }
}
