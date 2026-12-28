//! The file of the choices of the selectors.

use super::*;

/// The choices of the selectors in the form shoes reads at a start (B34), its
/// `src/control/store.rs`: mode 0600, members by the names of their groups. A
/// proxy whose node the user chooses is such a selector (B71).
pub(super) fn write_choices(path: &Path, data: &Data) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let groups = data.choices.iter();
    let groups = groups.map(|(group, member)| (group.clone(), member.engine_name()));
    let manual = data.proxies.iter().filter(|proxy| proxy.pick == PickModel::Manual);
    let nodes = manual.filter_map(|proxy| {
        let group = Member::Proxy(proxy.id.clone()).engine_name();
        let node = format!("{group}.{}", proxy.chosen.as_ref()?);
        Some((group, node))
    });
    let selected: BTreeMap<String, String> = groups.chain(nodes).collect();
    if selected.is_empty() {
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(
        json!({ "version": 1, "selected": selected })
            .to_string()
            .as_bytes(),
    )
}
