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
    let nodes = data.chosen_nodes().map(|(id, key)| {
        let group = Member::Proxy(id.to_owned()).engine_name();
        let node = node_name(&group, key);
        (group, node)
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

impl Manager {
    /// A node chosen while shoes did not have it (no link of the uplink, the
    /// proxy off, a reload on the way) is told to it once it has it (B85): a
    /// running shoes goes by what it was told itself, not by the data file.
    pub(super) fn tell_nodes(&self, runs: &EngineConfig) {
        // Not while a choice is made: what is read here would be the old one.
        let _turn = self.block(self.selecting.lock());
        let data = self.store.get();
        let client = Client::new(&runs.controller);
        for (id, key) in data.chosen_nodes() {
            let has = |group: &ProxyGroup| {
                group.id == id && group.nodes.iter().any(|node| node.key == key)
            };
            if !runs.proxies.iter().any(has) {
                continue;
            }
            let group = Member::Proxy(id.to_owned()).engine_name();
            if let Err(e) = client.select(&group, &node_name(&group, key)) {
                log::warn(format_args!("the chosen node of {id} was not given to shoes: {e}"));
            }
        }
    }
}
