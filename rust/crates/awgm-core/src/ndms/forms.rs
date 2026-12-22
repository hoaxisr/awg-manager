//! Формы команд, которые шлёт фасад, пока интерфейс ещё не доказан своим (создание,
//! снос, импорт), и терпимые отказы (rci B9, B10). Формы своего интерфейса — только
//! `tunnel/own` (F517).

use serde_json::{Value, json};

pub(crate) fn create(n: &str) -> Value {
    json!({"interface": {n: {}}})
}

pub(crate) fn remove(n: &str) -> Value {
    json!({"interface": {n: {"no": true}}})
}

/// `name` пустое: имя записи выбирает NDMS (`created` в ответе), описание — имя файла.
pub(crate) fn import(conf_base64: &str, filename: &str) -> Value {
    json!({"interface": {"wireguard": {"import": conf_base64, "name": "", "filename": filename}}})
}

/// Описание чужого (модульного) интерфейса — без доказательства `OwnedIface`. Тело совпадает
/// с `tunnel/own/forms::set_description` намеренно: граница F517 (формы своего интерфейса —
/// только `tunnel/own`) держится видимостью, а модульная запись своей ядру не становится.
pub(crate) fn describe(n: &str, text: &str) -> Value {
    json!({"interface": {n: {"description": text}}})
}

/// Отказ NDMS на создание: номер класса за пределом прошивки (`index N is too large`) —
/// «нет свободного номера» (В3), следующий номер не пробуется.
pub fn index_too_large(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("is too large")
}

/// Снятие отсутствующей записи: `unable to find interface` (rci B9).
pub fn tolerate_missing_interface(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("unable to find interface")
}

/// Ложный отказ при снятии маршрута — маршрут снят (rci B10). Коды разные
/// (`0xcffd0198`, на 5.02.C.2 у маршрута по умолчанию — `0xcffd01af`), текст один.
/// Только для снятия маршрута (`default_route(no)` и т. п.); у команды добавления тот же
/// текст — настоящий отказ, терпеть его нельзя.
pub fn tolerate_file_exists(msg: &str) -> bool {
    msg.to_ascii_lowercase().contains("file exists")
}

/// Base64 RFC 4648, стандартный алфавит с `=`: одна функция не стоит крейта.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let b = [c[0], c.get(1).copied().unwrap_or(0), c.get(2).copied().unwrap_or(0)];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            out.push(if i <= c.len() { char::from(ABC[(n >> (18 - 6 * i) & 63) as usize]) } else { '=' });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rci_b10_tolerate_predicates() {
        assert!(tolerate_missing_interface("Unable to find interface \"Wireguard9\"."));
        assert!(tolerate_file_exists("system failed [0xcffd0198], got an error response: File exists."));
        // Стенд 5.02.C.2: снятие маршрута по умолчанию — другой код, тот же ложный текст.
        assert!(tolerate_file_exists("system failed [0xcffd01af], got an error response: file exists."));
        for p in [tolerate_missing_interface, tolerate_file_exists] {
            assert!(!p("no such command"));
        }
        assert!(!tolerate_missing_interface("file exists"));
        assert!(!tolerate_file_exists("unable to find interface"));
        assert!(index_too_large("Network::Interface::Repository: index 17 is TOO large."));
        assert!(!index_too_large("unable to find interface"));
    }

    #[test]
    fn rci_b10_base64_vectors() {
        // RFC 4648 §10.
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o, "{i:?}");
        }
        assert_eq!(base64(&[0xfb, 0xff, 0xfe]), "+//+");
    }
}
