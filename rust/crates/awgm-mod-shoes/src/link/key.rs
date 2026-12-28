//! What a node is known by where its choice and its switch are kept.

/// A node is its name within its source (P49): a server that changes its
/// address or its keys stays the same node. 12 hex digits.
pub fn node_key(source: &str, name: &str) -> String {
    let mut hash = blake3::Hasher::new();
    // The length keeps `a` + `bc` apart from `ab` + `c`.
    hash.update(&(source.len() as u64).to_le_bytes()).update(source.as_bytes()).update(name.as_bytes());
    hash.finalize().to_hex()[..12].to_string()
}
