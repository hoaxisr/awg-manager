//! The file of the choices of the selectors.

use super::*;

/// The choices of the selectors in the form shoes reads at a start (B34), its
/// `src/control/store.rs`: mode 0600, members by their `via.` names.
pub(super) fn write_choices(path: &Path, choices: &BTreeMap<String, TunnelId>) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if choices.is_empty() {
        return Ok(());
    }
    let selected: BTreeMap<&str, String> = choices
        .iter()
        .map(|(group, tunnel)| (group.as_str(), format!("{GROUP_PREFIX}{tunnel}")))
        .collect();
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
