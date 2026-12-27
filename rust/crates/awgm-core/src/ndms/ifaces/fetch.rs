//! Полёт за списком: сам список и имена ядра от резолвера NDMS.

use serde_json::{Value, json};
use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};
use tokio::time::Instant;

use super::parse::parse_list;
use super::Listed;
use crate::ndms::transport::{Rci, RciError};

/// Полный список. Чтения по имени нет (F546: `show/interface/X` стоит как весь список).
pub(super) const LIST: &str = "show/interface/";

/// Полный список и имена ядра для id, о которых резолвер ещё не спрашивали (B17). id,
/// снятый хуком, пока шёл список, не спрашивается: записи уже нет, вопрос — E в журнале
/// роутера. Хук, пришедший после POST резолвера, не ловится — окно сужено, не закрыто.
pub(super) async fn fetch(rci: &Rci, known: HashSet<String>, gone: &Mutex<HashSet<String>>) -> Result<Listed, RciError> {
    let at = Instant::now();
    let map = parse_list(&rci.get(LIST).await?, at)?;
    let gone = gone.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let todo: Vec<&String> = map.keys().filter(|id| !known.contains(*id) && !gone.contains(*id)).collect();
    let names = resolve(rci, &todo).await;
    Ok(Listed { at, map, names })
}

/// Резолвер имён ядра (форма Go `query/interfaces.go:832-857`): один id — одиночная команда,
/// больше — один POST массивом (по одному — 22 запроса, ~0,6 с на стенде). Имя в теле POST,
/// не в URI: `/` в id NDMS принял бы за разделитель пути (B4). Сбой транспорта или ответ
/// не той формы — `None`, не запоминается ничего.
async fn resolve(rci: &Rci, todo: &[&String]) -> Option<Vec<(String, Option<String>)>> {
    let cmd = |id: &str| json!({"show": {"interface": {"system-name": {"name": id}}}});
    let post = |body: Value| async move {
        rci.post(&body).await.map_err(|e| crate::log::warn(format_args!("резолвер имён ядра: {e} — спросит следующий список"))).ok()
    };
    let replies = match todo {
        [] => return Some(Vec::new()),
        [id] => vec![post(cmd(id)).await?],
        _ => {
            let body = Value::Array(todo.iter().map(|id| cmd(id)).collect());
            match post(body).await? {
                Value::Array(a) if a.len() == todo.len() => a,
                _ => return None,
            }
        }
    };
    Some(todo.iter().zip(replies).map(|(id, r)| ((*id).clone(), candidate(id, &r))).collect())
}

/// Ответ резолвера: `.show.interface."system-name"` строкой или `{"result": ...}`.
fn candidate(id: &str, reply: &Value) -> Option<String> {
    let v = &reply["show"]["interface"]["system-name"];
    let name = v.as_str().or_else(|| v.get("result").and_then(Value::as_str))?;
    valid_kernel_name(id, name).map(str::to_owned)
}

/// Имя ядра годно, если непусто, не равно id, ≤ 15 символов (IFNAMSIZ-1) и из
/// `[a-z0-9._-]` с буквой первой. Одна проверка для резолвера и для хука (B17).
pub(crate) fn valid_kernel_name<'a>(id: &str, name: &'a str) -> Option<&'a str> {
    let b = name.as_bytes();
    let ok = name != id
        && (1..=15).contains(&b.len())
        && b[0].is_ascii_lowercase()
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(c));
    ok.then_some(name)
}
