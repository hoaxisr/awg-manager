//! What the user sets up, and why a model is refused.

use awgm_proto::fail::Fail;

use super::*;
use crate::config::{GROUP_PREFIX, PROXY_PREFIX};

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
    /// Where shoes keeps copies of the rule lists (B56): a path, one relative
    /// to the directory of the data file, or `null`, the default, for none.
    #[serde(default)]
    pub rule_cache_dir: Option<String>,
    #[serde(default)]
    pub policy: PolicyModel,
}

/// Whether the router may choose the interface in an access policy (B99).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PolicyModel {
    pub enabled: bool,
    /// Where goes what no rule matches. Kept while `enabled` is off, and used only
    /// while it is on.
    pub rest: TargetModel,
}

impl Default for PolicyModel {
    fn default() -> PolicyModel {
        PolicyModel { enabled: false, rest: TargetModel::Direct }
    }
}

impl PolicyModel {
    /// Where shoes sends what no rule matches (B15).
    pub(super) fn target(&self) -> &TargetModel {
        if self.enabled { &self.rest } else { &TargetModel::Direct }
    }
}

/// A place of a model that names something, written as the API has it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Rule(usize),
    /// [`PolicyModel::rest`].
    Rest,
    Group(usize),
    RuleSet(usize),
}

impl std::fmt::Display for Place {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Place::Rule(index) => write!(f, "rules[{index}].target"),
            Place::Rest => f.write_str("policy.rest"),
            Place::Group(index) => write!(f, "groups[{index}].members"),
            Place::RuleSet(index) => write!(f, "ruleSets[{index}].via"),
        }
    }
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
            rule_cache_dir: None,
            policy: PolicyModel::default(),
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

impl Pools {
    /// The ranges in use, as they are written.
    pub(crate) fn written(&self) -> Vec<String> {
        let ranges = [&self.ipv4_range].into_iter().chain(&self.ipv6_range);
        ranges.filter(|_| self.enabled).cloned().collect()
    }

    /// The ranges in use.
    pub(crate) fn ranges(&self) -> Vec<Net> {
        let ranges = self.ipv6_range.iter().chain([&self.ipv4_range]);
        ranges.filter(|_| self.enabled).filter_map(|range| Net::parse(range)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub enum TargetModel {
    Direct,
    Block,
    Tunnel(TunnelId),
    /// A connection the user made in the router (B89).
    Iface(IfaceId),
    Group(String),
    /// The id of one of [`Data::proxies`].
    Proxy(String),
}

impl TargetModel {
    pub(crate) fn member(&self) -> Option<Member> {
        match self {
            TargetModel::Tunnel(id) => Some(Member::Tunnel(id.clone())),
            TargetModel::Iface(id) => Some(Member::Iface(id.clone())),
            TargetModel::Proxy(id) => Some(Member::Proxy(id.clone())),
            TargetModel::Direct | TargetModel::Block | TargetModel::Group(_) => None,
        }
    }
}

/// What a group holds and a selector chooses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Member {
    Tunnel(TunnelId),
    /// As [`TargetModel::Iface`].
    Iface(IfaceId),
    /// As [`TargetModel::Proxy`].
    Proxy(String),
}

impl Member {
    /// The group of shoes that stands for it (B14, P8).
    pub fn engine_name(&self) -> String {
        match self {
            Member::Tunnel(_) | Member::Iface(_) => format!("{GROUP_PREFIX}{self}"),
            Member::Proxy(id) => format!("{PROXY_PREFIX}{id}"),
        }
    }

    /// The device it stands for; a proxy is none.
    pub fn exit(&self) -> Option<Exit> {
        match self {
            Member::Tunnel(id) => Some(Exit::Tunnel(id.clone())),
            Member::Iface(id) => Some(Exit::Iface(id.clone())),
            Member::Proxy(_) => None,
        }
    }
}

impl From<Exit> for Member {
    fn from(exit: Exit) -> Member {
        match exit {
            Exit::Tunnel(id) => Member::Tunnel(id),
            Exit::Iface(id) => Member::Iface(id),
        }
    }
}

impl std::fmt::Display for Member {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Member::Tunnel(id) => id.fmt(f),
            Member::Iface(id) => f.write_str(&id.tag()),
            Member::Proxy(id) => f.write_str(id),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuleModel {
    /// The name the user reads; shoes is told nothing of it. Blank is none.
    #[serde(
        default,
        deserialize_with = "named",
        skip_serializing_if = "Option::is_none"
    )]
    pub title: Option<String>,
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
    /// The sites of the component «Автосписок» ([`Data::autolist`]); one rule can
    /// have it (B107).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub autolist: bool,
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
    /// In the user's order, of all kinds together.
    pub members: Vec<Member>,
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
    /// What the list is downloaded through; `None` is direct.
    pub via: Option<Exit>,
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

/// [`trimmed`], where a blank title is none.
fn named<'de, D: Deserializer<'de>>(from: D) -> Result<Option<String>, D::Error> {
    Ok(trimmed(from)?.filter(|title| !title.is_empty()))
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
    pub(crate) fn at(field: impl Into<String>, message: impl Into<String>) -> Invalid {
        Invalid {
            field: Some(field.into()),
            message: message.into(),
        }
    }

    /// The answer of the API, with the place in `details.field`.
    pub fn fail(self, code: &str) -> Fail {
        let fail = Fail::module(400, code, self.to_string());
        match self.field {
            Some(field) => fail.at_field(field),
            None => fail,
        }
    }
}

/// The title at `field`.
pub(super) fn check_title(title: Option<&str>, field: impl Into<String>) -> Result<(), Invalid> {
    let valid = |t: &str| (1..=64).contains(&t.chars().count()) && !t.chars().any(char::is_control);
    if title.is_none_or(valid) {
        return Ok(());
    }
    Err(Invalid::at(
        field,
        "a title is 1-64 characters, none of them a control one",
    ))
}

/// The icon at `field`. Which icons there are, the page knows: it shows a common
/// one for a name it does not have.
pub(super) fn check_icon(icon: Option<&str>, field: impl Into<String>) -> Result<(), Invalid> {
    let known = |b: u8| b.is_ascii_alphanumeric() || b"._+&!-".contains(&b);
    if icon.is_none_or(|i| (1..=64).contains(&i.len()) && i.bytes().all(known)) {
        return Ok(());
    }
    Err(Invalid::at(
        field,
        "an icon is 1-64 characters of A-Z, a-z, 0-9 and . _ + & ! -",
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

    /// Every tunnel, connection of the router and proxy the model names, with the
    /// places that name it.
    pub fn named(&self) -> Vec<(Place, Member)> {
        let mut named = Vec::new();
        let rules = self.rules.iter().enumerate();
        let rules = rules.map(|(index, rule)| (Place::Rule(index), &rule.target));
        for (place, target) in rules.chain([(Place::Rest, &self.policy.rest)]) {
            named.extend(target.member().map(|member| (place, member)));
        }
        for (index, group) in self.groups.iter().enumerate() {
            named.extend(group.members.iter().map(|member| (Place::Group(index), member.clone())));
        }
        for (index, set) in self.rule_sets.iter().enumerate() {
            named.extend(set.via.iter().map(|exit| (Place::RuleSet(index), exit.clone().into())));
        }
        named
    }

    /// Every tunnel and connection of the router the model names, those a switched
    /// off `policy` keeps for later too.
    pub fn named_exits(&self) -> BTreeSet<Exit> {
        self.named().into_iter().filter_map(|(_, member)| member.exit()).collect()
    }

    /// Those of [`Self::named_exits`] shoes is told of.
    pub fn exits(&self) -> BTreeSet<Exit> {
        let used = |place| place != Place::Rest || self.policy.enabled;
        let named = self.named().into_iter().filter(|(place, _)| used(*place));
        named.filter_map(|(_, member)| member.exit()).collect()
    }

    /// The member each selector uses (B34): the one the user chose while the
    /// group has it, else the first, as shoes takes them.
    pub fn choices(&self, chosen: &BTreeMap<String, Member>) -> BTreeMap<String, Member> {
        let selectors = self
            .groups
            .iter()
            .filter(|group| group.kind == GroupKindModel::Selector);
        selectors
            .filter_map(|group| {
                let kept = chosen.get(&group.tag);
                let used = kept
                    .filter(|member| group.members.contains(member))
                    .or(group.members.first())?;
                Some((group.tag.clone(), used.clone()))
            })
            .collect()
    }

    /// What the user calls the group `tag`: its title, else the tag.
    pub fn group_title(&self, tag: &str) -> Option<&str> {
        let group = self.groups.iter().find(|group| group.tag == tag)?;
        Some(group.title.as_ref().unwrap_or(&group.tag))
    }

    /// Whether some rule sends what a list holds somewhere.
    pub fn routes_by_lists(&self) -> bool {
        self.rules
            .iter()
            .any(|r| r.target != TargetModel::Direct && !r.rule_sets.is_empty())
    }
}
