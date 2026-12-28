//! `Subscription-Userinfo: upload=…; download=…; total=…; expire=…`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage {
    /// Bytes, both ways.
    pub used: u64,
    /// Bytes; none is unlimited.
    pub total: Option<u64>,
    /// Unix seconds; none does not expire.
    pub expire: Option<u64>,
}

/// None if the header says nothing about what is used.
pub fn parse_usage(header: &str) -> Option<Usage> {
    let field = |name: &str| {
        header.split(';').find_map(|pair| {
            let (key, value) = pair.split_once('=')?;
            key.trim().eq_ignore_ascii_case(name).then(|| value.trim().parse::<u64>().ok())?
        })
    };
    let (upload, download) = (field("upload"), field("download"));
    if upload.is_none() && download.is_none() {
        return None;
    }
    Some(Usage {
        used: upload.unwrap_or(0).saturating_add(download.unwrap_or(0)),
        // Zero is how panels write "no limit".
        total: field("total").filter(|n| *n > 0),
        expire: field("expire").filter(|n| *n > 0),
    })
}
