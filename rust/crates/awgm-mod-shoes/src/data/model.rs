//! What the user sets up, and why a model is refused.

use super::*;

/// What the user sets up. `PUT model` replaces it whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Model {
    pub rules: Vec<RuleModel>,
    pub groups: Vec<GroupModel>,
    pub rule_sets: Vec<RuleSetModel>,
    pub rewrites: Vec<RewriteModel>,
    pub dns_servers: Vec<String>,
    pub fake_ip: Pools,
    /// "Suppress HTTPS" (Q15): every `HTTPS` and `SVCB` query is answered
    /// empty.
    #[serde(default)]
    pub suppress_https: bool,
    pub fallback: TargetModel,
    /// Where shoes keeps copies of the rule lists (B56): a path, one relative
    /// to the directory of the data file, or `null`, the default, for none.
    #[serde(default)]
    pub rule_cache_dir: Option<String>,
}

impl Default for Model {
    fn default() -> Model {
        Model {
            rules: Vec::new(),
            groups: Vec::new(),
            rule_sets: Vec::new(),
            rewrites: Vec::new(),
            // Encrypted: a provider can answer plain DNS itself, and a site it
            // blocks then does not open through a tunnel either. By address, so
            // that no name has to be looked up first. shoes takes the first
            // answer of the two.
            dns_servers: vec![
                "https://1.1.1.1/dns-query".to_owned(),
                "https://8.8.8.8/dns-query".to_owned(),
            ],
            fake_ip: Pools {
                enabled: true,
                ipv4_range: "198.18.0.0/15".to_owned(),
                ipv6_range: Some("fc00::/18".to_owned()),
            },
            suppress_https: false,
            fallback: TargetModel::Direct,
            rule_cache_dir: None,
        }
    }
}

/// Fake DNS.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Pools {
    pub enabled: bool,
    pub ipv4_range: String,
    pub ipv6_range: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum TargetModel {
    Direct,
    Block,
    Tunnel(TunnelId),
    Group(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleModel {
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub domain_suffixes: Vec<String>,
    #[serde(default)]
    pub ip_cidrs: Vec<String>,
    /// Tags of [`Model::rule_sets`].
    #[serde(default)]
    pub rule_sets: Vec<String>,
    #[serde(default)]
    pub quic: bool,
    pub target: TargetModel,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GroupKindModel {
    Selector,
    UrlTest,
    Fallback,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GroupModel {
    pub tag: String,
    /// The name the user reads; shoes gets the tag only.
    #[serde(
        default,
        deserialize_with = "trimmed",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<String>,
    /// The name of the icon the page shows; shoes is told nothing of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    pub kind: GroupKindModel,
    pub members: Vec<TunnelId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ListFormat {
    Srs,
    Json,
}

/// A remote rule list.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleSetModel {
    pub tag: String,
    /// As [`GroupModel::title`].
    #[serde(
        default,
        deserialize_with = "trimmed",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<String>,
    pub url: String,
    pub format: ListFormat,
    pub update_interval: Option<String>,
    /// The tunnel the list is downloaded through; `None` is direct.
    pub via: Option<TunnelId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RewriteModel {
    pub pattern: String,
    /// IP addresses.
    pub addresses: Vec<String>,
}

/// A title without the spaces around it.
fn trimmed<'de, D: Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    let title = Option::<String>::deserialize(from)?;
    Ok(title.map(|t| t.trim().to_owned()))
}

/// The name shoes gets for `set`, which is how it reports the list: the first
/// tag, in byte order, of the lists with this URL, because shoes refuses one
/// source with two names and a source is its URL whatever the format. A tag is
/// a valid name as it is.
pub(super) fn list_name<'a>(sets: &'a [RuleSetModel], set: &'a RuleSetModel) -> &'a str {
    sets.iter()
        .filter(|other| other.url == set.url)
        .map(|other| other.tag.as_str())
        .min()
        .unwrap_or(&set.tag)
}

/// Why a model cannot be used, and where in it.
#[derive(Debug, PartialEq)]
pub struct Invalid {
    pub field: Option<String>,
    pub message: String,
}

impl Invalid {
    pub(super) fn at(field: impl Into<String>, message: impl Into<String>) -> Invalid {
        Invalid {
            field: Some(field.into()),
            message: message.into(),
        }
    }
}

/// The title of `of`, a place in the model.
pub(super) fn check_title(title: Option<&str>, of: &str) -> Result<(), Invalid> {
    let valid = |t: &str| (1..=64).contains(&t.chars().count()) && !t.chars().any(char::is_control);
    if title.is_none_or(valid) {
        return Ok(());
    }
    Err(Invalid::at(
        format!("{of}.title"),
        "a title is 1-64 characters, none of them a control one",
    ))
}

/// The icon of `of`, a place in the model. Which icons there are, the page
/// knows: it shows a common one for a name it does not have.
pub(super) fn check_icon(icon: Option<&str>, of: &str) -> Result<(), Invalid> {
    let known = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-';
    if icon.is_none_or(|i| (1..=32).contains(&i.len()) && i.bytes().all(known)) {
        return Ok(());
    }
    Err(Invalid::at(
        format!("{of}.icon"),
        "an icon is 1-32 characters of a-z, 0-9 and -",
    ))
}

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{field}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl Model {
    /// Where shoes keeps the copies of the rule lists (B56); a relative path
    /// is inside the directory of the data file.
    pub fn cache_dir(&self, data_dir: &Path) -> Result<Option<PathBuf>, Invalid> {
        let Some(dir) = &self.rule_cache_dir else {
            return Ok(None);
        };
        let dir = Path::new(dir);
        let inside = dir.components().all(|c| matches!(c, Component::Normal(_)));
        if dir.is_absolute() {
            Ok(Some(dir.to_owned()))
        } else if inside && dir.components().next().is_some() {
            Ok(Some(data_dir.join(dir)))
        } else {
            Err(Invalid::at("ruleCacheDir", "not a directory path"))
        }
    }

    /// Every tunnel the model names, with the places that name it.
    pub fn named_tunnels(&self) -> Vec<(String, &TunnelId)> {
        let mut named = Vec::new();
        for (index, rule) in self.rules.iter().enumerate() {
            if let TargetModel::Tunnel(id) = &rule.target {
                named.push((format!("rules[{index}].target"), id));
            }
        }
        if let TargetModel::Tunnel(id) = &self.fallback {
            named.push(("fallback".to_owned(), id));
        }
        for (index, group) in self.groups.iter().enumerate() {
            let place = || format!("groups[{index}].members");
            named.extend(group.members.iter().map(|id| (place(), id)));
        }
        for (index, set) in self.rule_sets.iter().enumerate() {
            let via = set.via.iter();
            named.extend(via.map(|id| (format!("ruleSets[{index}].via"), id)));
        }
        named
    }

    /// Every tunnel the model names.
    pub fn tunnels(&self) -> BTreeSet<TunnelId> {
        let named = self.named_tunnels();
        named.into_iter().map(|(_, id)| id.clone()).collect()
    }

    /// The member each selector uses (B34): the one the user chose while the
    /// group has it, else the first, as shoes takes them.
    pub fn choices(&self, chosen: &BTreeMap<String, TunnelId>) -> BTreeMap<String, TunnelId> {
        let selectors = self
            .groups
            .iter()
            .filter(|group| group.kind == GroupKindModel::Selector);
        selectors
            .filter_map(|group| {
                let kept = chosen.get(&group.tag);
                let used = kept
                    .filter(|id| group.members.contains(id))
                    .or(group.members.first())?;
                Some((group.tag.clone(), used.clone()))
            })
            .collect()
    }

    /// Whether some rule sends what a list holds somewhere.
    pub fn routes_by_lists(&self) -> bool {
        self.rules
            .iter()
            .any(|r| r.target != TargetModel::Direct && !r.rule_sets.is_empty())
    }
}
