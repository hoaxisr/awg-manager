//! Компактный каталог: в `tools/list` — несколько частых инструментов и четыре служебных,
//! остальные вызываются по имени через `call_*`. Схемы всех инструментов заняли бы у модели
//! десятки тысяч токенов до первого вопроса.
//!
//! Инструментов вызова три, а не один: клиент решает, спрашивать ли пользователя, по
//! аннотациям того инструмента, который видит.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use rmcp::model::{CallToolResult, ContentBlock, JsonObject, Tool, ToolAnnotations};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const DESCRIBE: &str = "describe_tool";
const CALL_READ: &str = "call_read_tool";
const CALL_CHANGE: &str = "call_change_tool";
const CALL_SENSITIVE: &str = "call_sensitive_tool";
/// Начало имени стороннего модуля (`MODULES.md` §0).
const THIRD_PARTY: &str = "x-";
/// Больше имён за раз вернули бы в ответе тот самый полный каталог.
const DESCRIBE_MAX: usize = 8;

/// Добавка к инструкциям сервера (B34): без неё модель решит, что инструментов дюжина.
pub const INSTRUCTIONS: &str = "Only the most used tools are listed directly. Every other tool is named in the \
    descriptions of call_read_tool, call_change_tool and call_sensitive_tool and runs through the one that names it; \
    describe_tool returns a tool's description and arguments first.";

/// Через какой `call_*` идёт инструмент.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    Read,
    Change,
    Sensitive,
}

impl Tier {
    const ALL: [Tier; 3] = [Tier::Read, Tier::Change, Tier::Sensitive];

    fn tool(self) -> &'static str {
        match self {
            Tier::Read => CALL_READ,
            Tier::Change => CALL_CHANGE,
            Tier::Sensitive => CALL_SENSITIVE,
        }
    }
}

impl fmt::Display for Tier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.tool())
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    /// Чей инструмент: `core` или имя модуля.
    pub owner: String,
    pub tool: Tool,
    /// Ничего не меняет, но отдаёт приватные ключи или пароли.
    pub credentials: bool,
}

impl Entry {
    fn reads(&self) -> bool {
        self.tool.annotations.as_ref().and_then(|a| a.read_only_hint) == Some(true)
    }

    /// Нет аннотации — худший случай (B27): так же понимает её отсутствие сам протокол.
    pub fn tier(&self) -> Tier {
        let destroys = self.tool.annotations.as_ref().and_then(|a| a.destructive_hint) != Some(false);
        match (self.credentials, self.reads(), destroys) {
            (true, _, _) => Tier::Sensitive,
            (false, true, _) => Tier::Read,
            (false, false, true) => Tier::Sensitive,
            (false, false, false) => Tier::Change,
        }
    }
}

/// Что делать с `tools/call`.
#[derive(Debug)]
pub enum Route<'a> {
    /// Ответ `describe_tool`.
    Answer(String),
    /// Отказ — результат с `isError`, а не ошибка протокола: модель читает причину.
    /// `tool` — настоящий инструмент для журнала (B10, B32); `None` — до него не дошло.
    Refused { tool: Option<&'a str>, why: String },
    Run { entry: &'a Entry, arguments: JsonObject },
}

impl Route<'_> {
    /// Ответ, который модуль собирает сам; `None` — инструмент надо запустить. Конструкторы `rmcp`
    /// ставят `resultType` (B38), отказ — результат с `isError` (B23).
    pub fn result(&self) -> Option<CallToolResult> {
        match self {
            Route::Answer(text) => Some(CallToolResult::success(vec![ContentBlock::text(text)])),
            Route::Refused { why, .. } => Some(CallToolResult::error(vec![ContentBlock::text(why)])),
            Route::Run { .. } => None,
        }
    }
}

pub struct Catalogue {
    entries: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DescribeIn {
    names: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallIn {
    name: String,
    /// Нет поля или `null` — инструмент без аргументов.
    #[serde(default)]
    arguments: Option<JsonObject>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Described<'a> {
    name: &'a str,
    call_with: &'static str,
    description: &'a str,
    input_schema: &'a JsonObject,
}

fn object(v: Value) -> JsonObject {
    match v {
        Value::Object(m) => m,
        _ => unreachable!("схема задана литералом-объектом"),
    }
}

impl Catalogue {
    /// Второе значение — имена, не принятые в каталог (B35): для строки `W` в журнале.
    pub fn new(entries: impl IntoIterator<Item = Entry>) -> (Self, Vec<String>) {
        let mut map = BTreeMap::new();
        let mut refused = BTreeSet::new();
        for e in entries {
            // B39: аннотациям стороннего модуля верить нельзя, а по ним решается область ключа.
            if e.owner.starts_with(THIRD_PARTY) {
                continue;
            }
            let name = e.tool.name.to_string();
            let meta = [DESCRIBE, CALL_READ, CALL_CHANGE, CALL_SENSITIVE].contains(&name.as_str());
            if meta || refused.contains(&name) || map.remove(&name).is_some() {
                refused.insert(name);
            } else {
                map.insert(name, e);
            }
        }
        (Self { entries: map }, refused.into_iter().collect())
    }

    /// Ответ `tools/list` (B25): `core` в заданном порядке, затем служебные. Имени из `core`
    /// в каталоге может не быть — его модуль не установлен.
    pub fn listed(&self, core: &[&str]) -> Vec<Tool> {
        let mut out: Vec<Tool> = core
            .iter()
            .filter_map(|n| self.entries.get(*n))
            .map(|e| {
                let mut t = e.tool.clone();
                // Больше половины объёма каталога; модели хватает описания.
                t.output_schema = None;
                t
            })
            .collect();
        out.push(
            Tool::new(
                DESCRIBE,
                format!(
                    "Description and arguments of tools that are not listed directly. Their names are in the descriptions \
                     of {CALL_READ}, {CALL_CHANGE} and {CALL_SENSITIVE}. Ask for several names in one call."
                ),
                object(json!({
                    "type": "object",
                    "properties": {"names": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": DESCRIBE_MAX}},
                    "required": ["names"],
                    "additionalProperties": false
                })),
            )
            .with_annotations(ToolAnnotations::new().read_only(true).destructive(false).open_world(false)),
        );
        out.extend(Tier::ALL.map(|t| self.call_tool(t)));
        out
    }

    fn call_tool(&self, tier: Tier) -> Tool {
        let what = match tier {
            Tier::Read => "Run a tool that changes nothing on the router.",
            Tier::Change => "Run a tool that changes the router's configuration or state in a reversible way.",
            Tier::Sensitive => {
                "Run a tool that destroys data the tools cannot restore, or one that returns credentials such as private \
                 keys. Call it only when the user asked for exactly that."
            }
        };
        let names: Vec<&str> = self.entries.iter().filter(|(_, e)| e.tier() == tier).map(|(n, _)| n.as_str()).collect();
        Tool::new(
            tier.tool(),
            format!("{what} Get its arguments from {DESCRIBE} first. Tools: {}", names.join(" ")),
            object(json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "name of the tool to run, from this tool's list"},
                    "arguments": {"type": "object", "description": "the tool's own arguments; omit when it takes none"}
                },
                "required": ["name"],
                "additionalProperties": false
            })),
        )
        .with_annotations(
            ToolAnnotations::new().read_only(tier == Tier::Read).destructive(tier == Tier::Sensitive).open_world(false),
        )
    }

    /// Разбирает `tools/call`. `None` — такого инструмента нет (ошибка протокола). Область
    /// ключа проверяется у настоящего инструмента, каким бы путём к нему ни пришли (B32).
    pub fn route(&self, name: &str, arguments: JsonObject, read_only_key: bool) -> Option<Route<'_>> {
        let (entry, arguments) = if name == DESCRIBE {
            return Some(self.describe(arguments));
        } else if let Some(via) = Tier::ALL.into_iter().find(|t| t.tool() == name) {
            match self.unwrap_call(via, arguments) {
                Ok(r) => r,
                Err((tool, why)) => return Some(Route::Refused { tool, why }),
            }
        } else {
            (self.entries.get(name)?, arguments)
        };
        Some(match refusal(entry, read_only_key) {
            Some(why) => Route::Refused { tool: Some(&entry.tool.name), why },
            None => Route::Run { entry, arguments },
        })
    }

    /// Ошибка — настоящий инструмент, если он известен, и причина отказа.
    fn unwrap_call(&self, via: Tier, arguments: JsonObject) -> Result<(&Entry, JsonObject), (Option<&str>, String)> {
        // Текст serde в отказ не идёт: он цитирует присланное, а там бывает конфигурация с ключом.
        let CallIn { name, arguments } = serde_json::from_value(Value::Object(arguments)).map_err(|_| {
            let why = format!(
                "{via} needs \"name\" (a tool from its list) and, when the tool takes any, \"arguments\" (a JSON object, not \
                 a string), and nothing else. Nothing was run."
            );
            (None, why)
        })?;
        let Some(entry) = self.entries.get(&name) else {
            let why = format!(
                "There is no tool {name:?}. The names are in the descriptions of {CALL_READ}, {CALL_CHANGE} and \
                 {CALL_SENSITIVE}. Nothing was run."
            );
            return Err((None, why));
        };
        // Точное совпадение в обе стороны: пользователь одобрял именно то, что показал клиент.
        let tier = entry.tier();
        if tier != via {
            return Err((Some(&entry.tool.name), format!("Tool {name:?} runs through {tier}, not {via}. Nothing was run.")));
        }
        Ok((entry, arguments.unwrap_or_default()))
    }

    fn describe(&self, arguments: JsonObject) -> Route<'_> {
        let names = match serde_json::from_value(Value::Object(arguments)) {
            Ok(DescribeIn { names }) if !names.is_empty() => names,
            _ => {
                let why = format!(
                    "{DESCRIBE} needs \"names\": a list of tool names from the descriptions of {CALL_READ}, {CALL_CHANGE} \
                     and {CALL_SENSITIVE}."
                );
                return Route::Refused { tool: None, why };
            }
        };
        if names.len() > DESCRIBE_MAX {
            let why = format!("{DESCRIBE} takes at most {DESCRIBE_MAX} names per call, got {}.", names.len());
            return Route::Refused { tool: None, why };
        }
        let (mut tools, mut unknown) = (Vec::new(), Vec::new());
        for n in &names {
            match self.entries.get_key_value(n) {
                Some((name, e)) => tools.push(Described {
                    name,
                    call_with: e.tier().tool(),
                    description: e.tool.description.as_deref().unwrap_or_default(),
                    input_schema: &e.tool.input_schema,
                }),
                None => unknown.push(n),
            }
        }
        Route::Answer(json!({ "tools": tools, "unknown": unknown }).to_string())
    }
}

/// Отказ ключу «только чтение» (B21, B22) — до запуска, поэтому «ничего не изменено» верно.
fn refusal(e: &Entry, read_only_key: bool) -> Option<String> {
    let name = &e.tool.name;
    if !read_only_key || e.tier() == Tier::Read {
        return None;
    }
    Some(if e.credentials {
        format!(
            "Tool {name:?} returns credentials (private keys, passwords), and this MCP key is read-only. Nothing was changed. \
             Ask the user for a full-access key, or have them export the configuration from the web interface."
        )
    } else {
        format!(
            "Tool {name:?} changes the router, and this MCP key is read-only. Nothing was changed. Ask the user for a \
             full-access key, or make the change in the web interface."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &'static str, ann: Option<ToolAnnotations>, credentials: bool) -> Entry {
        let schema = object(json!({"type": "object", "properties": {name: {"type": "string"}}}));
        let mut tool = Tool::new(name, format!("does {name}"), schema.clone());
        tool.output_schema = Some(schema.into());
        tool.annotations = ann;
        Entry { owner: "core".to_owned(), tool, credentials }
    }

    fn read() -> Option<ToolAnnotations> {
        Some(ToolAnnotations::new().read_only(true))
    }

    fn cat() -> Catalogue {
        let write = |d| Some(ToolAnnotations::new().read_only(false).destructive(d));
        Catalogue::new([
            entry("list_tunnels", read(), false),
            entry("get_tunnel", read(), false),
            entry("control_tunnel", write(false), false),
            entry("remove_route", write(true), false),
            entry("export_config", read(), true),
            entry("bare", None, false),
            entry("half", Some(ToolAnnotations::new().read_only(false)), false),
        ])
        .0
    }

    fn args(v: Value) -> JsonObject {
        object(v)
    }

    fn refused(r: Option<Route>) -> String {
        refused_tool(r).1
    }

    fn refused_tool(r: Option<Route>) -> (Option<String>, String) {
        match r {
            Some(Route::Refused { tool, why }) => (tool.map(str::to_owned), why),
            r => panic!("не отказ: {r:?}"),
        }
    }

    fn ran(r: Option<Route>) -> (String, JsonObject) {
        match r {
            Some(Route::Run { entry, arguments }) => (entry.tool.name.to_string(), arguments),
            r => panic!("не запуск: {r:?}"),
        }
    }

    #[test]
    fn b25_lists_core_in_order_then_meta() {
        let l = cat().listed(&["get_tunnel", "not_installed", "list_tunnels"]);
        let names: Vec<_> = l.iter().map(|t| t.name.as_ref()).collect();
        assert_eq!(names, ["get_tunnel", "list_tunnels", DESCRIBE, CALL_READ, CALL_CHANGE, CALL_SENSITIVE]);
        assert!(l.iter().all(|t| t.output_schema.is_none()));
        assert_eq!(l[0].description.as_deref(), Some("does get_tunnel"));
        assert!(l[2..].iter().all(|t| t.annotations.as_ref().and_then(|a| a.open_world_hint) == Some(false)));
        let hints: Vec<_> = l[2..]
            .iter()
            .map(|t| t.annotations.as_ref().map(|a| (a.read_only_hint, a.destructive_hint)).unwrap())
            .collect();
        let (yes, no) = (Some(true), Some(false));
        assert_eq!(hints, [(yes, no), (yes, no), (no, no), (no, yes)]);
    }

    // B26, B27: каждый инструмент — ровно под одним `call_*`, по алфавиту.
    // Мутация: отсутствие аннотации → Change, или credentials без Sensitive → красный.
    #[test]
    fn b26_b27_index_by_tier() {
        let l = cat().listed(&[]);
        let index = |i: usize| l[i].description.as_deref().unwrap().rsplit_once("Tools: ").unwrap().1.to_owned();
        assert_eq!(index(1), "get_tunnel list_tunnels");
        assert_eq!(index(2), "control_tunnel");
        assert_eq!(index(3), "bare export_config half remove_route");
    }

    #[test]
    fn b28_describe_returns_schema_and_tier() {
        let c = cat();
        let Some(Route::Answer(text)) = c.route(DESCRIBE, args(json!({"names": ["export_config", "nope"]})), true) else {
            panic!("нет ответа");
        };
        let v: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            v,
            json!({"tools": [{"name": "export_config", "callWith": CALL_SENSITIVE, "description": "does export_config",
                "inputSchema": {"type": "object", "properties": {"export_config": {"type": "string"}}}}],
                "unknown": ["nope"]})
        );
        for bad in [json!({}), json!({"names": []}), json!({"names": "x"}), json!({"names": ["bare"], "x": 1})] {
            assert!(refused(c.route(DESCRIBE, args(bad), false)).contains("names"));
        }
        assert!(matches!(c.route(DESCRIBE, args(json!({"names": vec!["bare"; DESCRIBE_MAX]})), false), Some(Route::Answer(_))));
        assert!(refused(c.route(DESCRIBE, args(json!({"names": vec!["bare"; DESCRIBE_MAX + 1]})), false)).contains("at most 8"));
    }

    // B29. Мутация: пропускать более строгий уровень (`call_sensitive_tool` для чтения) → красный.
    #[test]
    fn b29_only_the_exact_tier_runs() {
        let c = cat();
        for (tool, right) in [("get_tunnel", Tier::Read), ("control_tunnel", Tier::Change), ("remove_route", Tier::Sensitive)] {
            for via in Tier::ALL {
                let r = c.route(via.tool(), args(json!({"name": tool, "arguments": {"id": 1}})), false);
                if via == right {
                    assert_eq!(ran(r), (tool.to_owned(), args(json!({"id": 1}))));
                } else {
                    let (named, why) = refused_tool(r);
                    assert_eq!(named.as_deref(), Some(tool));
                    assert!(why.contains(right.tool()) && why.contains("Nothing was run"), "{why}");
                }
            }
        }
    }

    #[test]
    fn b30_bad_proxy_requests_are_refused() {
        let c = cat();
        for bad in [
            json!({}),
            json!({"name": 1}),
            json!({"name": "get_tunnel", "arguments": [1]}),
            json!({"name": "get_tunnel", "arguments": "{}"}),
            json!({"name": "get_tunnel", "args": {}}),
            json!({"name": "nope"}),
            // Служебный через служебный — не инструмент каталога.
            json!({"name": CALL_READ}),
        ] {
            assert!(refused(c.route(CALL_READ, args(bad.clone()), false)).contains("Nothing was run"), "{bad}");
        }
        for none in [json!({"name": "get_tunnel"}), json!({"name": "get_tunnel", "arguments": null})] {
            assert_eq!(ran(c.route(CALL_READ, args(none), false)), ("get_tunnel".to_owned(), JsonObject::new()));
        }
    }

    // B30. Мутация: добавить в отказ текст ошибки serde → красный.
    #[test]
    fn b30_refusal_does_not_quote_the_request() {
        let c = cat();
        for bad in [
            json!({"name": "remove_route", "arguments": "PrivateKey = SECRET"}),
            json!({"name": "remove_route", "SECRET": 1}),
            json!({"name": ["SECRET"]}),
        ] {
            let why = refused(c.route(CALL_SENSITIVE, args(bad), false));
            assert!(!why.contains("SECRET"), "{why}");
        }
    }

    #[test]
    fn b31_unlisted_tool_runs_by_its_own_name() {
        let c = cat();
        assert_eq!(ran(c.route("remove_route", args(json!({"id": 1})), false)), ("remove_route".to_owned(), args(json!({"id": 1}))));
        assert!(c.route("nope", JsonObject::new(), false).is_none());
    }

    // B21, B22, B32. Мутация: проверять область по имени `call_*` → красный.
    #[test]
    fn b21_b22_b32_read_only_key_only_reads() {
        let c = cat();
        for (tool, e) in &c.entries {
            let direct = c.route(tool, JsonObject::new(), true);
            let proxied = c.route(e.tier().tool(), args(json!({"name": tool})), true);
            for r in [direct, proxied] {
                if ["list_tunnels", "get_tunnel"].contains(&tool.as_str()) {
                    assert_eq!(ran(r).0, *tool);
                } else {
                    let (named, why) = refused_tool(r);
                    assert_eq!(named.as_ref(), Some(tool));
                    assert!(why.contains("read-only") && why.contains("Nothing was changed"), "{why}");
                    assert_eq!(why.contains("credentials"), tool == "export_config", "{why}");
                }
            }
        }
    }

    // B23, B38. Мутации: отказ без `isError`, ответ без `resultType`, свой ответ вместо запуска → красный.
    #[test]
    fn b23_b38_own_answers_carry_result_type() {
        let c = cat();
        let wire = |name: &str, a: Value, read_only| {
            c.route(name, args(a), read_only).unwrap().result().map(|r| serde_json::to_value(r).unwrap())
        };
        let text = |r: &Value| r["content"][0]["text"].as_str().unwrap().to_owned();
        let described = wire(DESCRIBE, json!({"names": ["bare"]}), false).unwrap();
        assert_eq!((&described["resultType"], &described["isError"]), (&json!("complete"), &json!(false)));
        assert!(text(&described).contains("does bare"));
        for (via, inner) in [(CALL_CHANGE, "control_tunnel"), (CALL_SENSITIVE, "export_config"), (CALL_READ, "nope")] {
            let refused = wire(via, json!({"name": inner}), true).unwrap();
            assert_eq!((&refused["resultType"], &refused["isError"]), (&json!("complete"), &json!(true)), "{inner}");
            assert!(text(&refused).contains("Nothing was"), "{inner}");
        }
        assert_eq!(wire("get_tunnel", json!({}), true), None);
    }

    #[test]
    fn b34_instructions_name_every_meta_tool() {
        for n in [DESCRIBE, CALL_READ, CALL_CHANGE, CALL_SENSITIVE] {
            assert!(INSTRUCTIONS.contains(n), "{n}");
        }
    }

    // B35. Мутации: отказывать всему каталогу, оставлять первое или последнее из одноимённых,
    // забыть служебное имя в списке → красный.
    #[test]
    fn b35_clashing_name_is_dropped_alone() {
        let e = |n| entry(n, read(), false);
        let (c, refused) = Catalogue::new([e("dup"), e("ok"), e("dup")]);
        assert_eq!(refused, ["dup"]);
        assert_eq!(c.entries.keys().collect::<Vec<_>>(), ["ok"]);
        assert!(c.route("dup", JsonObject::new(), false).is_none());
        // Третий одноимённый не возвращается в освободившееся место.
        let (c, refused) = Catalogue::new([e("dup"), e("dup"), e("dup")]);
        assert_eq!((c.entries.len(), refused), (0, vec!["dup".to_owned()]));
        for meta in [DESCRIBE, CALL_READ, CALL_CHANGE, CALL_SENSITIVE] {
            let (c, refused) = Catalogue::new([e(meta), e("ok")]);
            assert_eq!(refused, [meta]);
            assert_eq!(c.entries.keys().collect::<Vec<_>>(), ["ok"], "{meta}");
        }
    }

    // B39. Мутация: не смотреть на владельца или отсеивать после проверки имён → красный.
    #[test]
    fn b39_third_party_tools_are_not_taken() {
        let of = |owner: &str, name| Entry { owner: owner.to_owned(), ..entry(name, read(), false) };
        let (c, refused) = Catalogue::new([of("core", "get_logs"), of("x-foo", "get_logs"), of("x-foo", "own"), of("xray", "list_xray")]);
        assert!(refused.is_empty(), "{refused:?}");
        assert_eq!(c.entries.keys().collect::<Vec<_>>(), ["get_logs", "list_xray"]);
        assert_eq!(c.entries["get_logs"].owner, "core");
    }
}
