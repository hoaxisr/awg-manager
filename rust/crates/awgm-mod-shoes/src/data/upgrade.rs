//! The steps of the schema of the data file (`MODULES.md` §5).

use serde_json::{Map, Value, json};

/// 1 to 2: a member of a group and a choice were the id of a tunnel; now each
/// says whether it is a tunnel or a proxy.
pub(super) fn members(root: &mut Map<String, Value>) {
    fn tunnel(id: &mut Value) {
        if id.is_string() {
            *id = json!({ "tunnel": id.take() });
        }
    }
    let groups = root.get_mut("model").and_then(|model| model.get_mut("groups"));
    for group in groups.and_then(Value::as_array_mut).into_iter().flatten() {
        let members = group.get_mut("members").and_then(Value::as_array_mut);
        members.into_iter().flatten().for_each(tunnel);
    }
    let choices = root.get_mut("choices").and_then(Value::as_object_mut);
    choices.into_iter().flat_map(Map::values_mut).for_each(tunnel);
}

/// 2 to 3: the model no longer chooses where the rest goes: it goes direct.
pub(super) fn fallback(root: &mut Map<String, Value>) {
    if let Some(model) = root.get_mut("model").and_then(Value::as_object_mut) {
        model.remove("fallback");
    }
}
