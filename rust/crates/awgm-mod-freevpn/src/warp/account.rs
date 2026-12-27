//! Учётная запись WARP: поля, хранение и публичный вид.

use super::*;

/// Происхождение токена WARP: официальный Cloudflare API, пользовательский relay
/// или неизвестное происхождение (fail closed: токен не отправляется по сети).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TokenOrigin {
    Official,
    CustomRelay(String),
    #[default]
    Unknown,
}

impl TokenOrigin {
    pub fn allows_remote_call(&self) -> bool {
        !matches!(self, Self::Unknown)
    }

    pub fn is_official(&self) -> bool {
        matches!(self, Self::Official)
    }

    pub fn to_public(&self) -> PublicTokenOrigin {
        match self {
            Self::Official => PublicTokenOrigin::Official,
            Self::CustomRelay(_) => PublicTokenOrigin::Relay,
            Self::Unknown => PublicTokenOrigin::Unknown,
        }
    }
}

/// Публичный признак происхождения токена без URL relay и секретов.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PublicTokenOrigin {
    Official,
    Relay,
    #[default]
    Unknown,
}

/// Внутренняя запись аккаунта WARP с секретами (хранится только в `AWGM_DATA_FILE`).
#[derive(Clone, PartialEq, Eq)]
pub struct WarpAccount {
    pub id: String,
    pub token: String,
    pub private_key: String,
    pub public_key: String,
    pub peer_public_key: String,
    pub address_v4: String,
    pub address_v6: String,
    pub client_id: String,
    pub account_type: String,
    pub warp_plus: bool,
    pub license_unverified: bool,
    pub has_token: bool,
    pub imported: bool,
    pub license: String,
    pub created_at_unix: i64,
    pub token_origin: TokenOrigin,
}

impl WarpAccount {
    pub fn can_retire_remotely(&self) -> bool {
        self.has_token
            && !self.id.is_empty()
            && !self.token.is_empty()
            && self.token_origin.allows_remote_call()
    }

    /// Публичная карточка аккаунта без секретных полей (компилятор гарантирует отсутствие секретов).
    pub fn to_public(&self) -> PublicWarpAccount {
        PublicWarpAccount {
            id: self.id.clone(),
            public_key: self.public_key.clone(),
            peer_public_key: self.peer_public_key.clone(),
            address_v4: self.address_v4.clone(),
            address_v6: self.address_v6.clone(),
            client_id: self.client_id.clone(),
            account_type: self.account_type.clone(),
            warp_plus: self.warp_plus,
            license_unverified: self.license_unverified,
            has_token: self.has_token,
            imported: self.imported,
            created_at_unix: self.created_at_unix,
            token_origin: self.token_origin.to_public(),
        }
    }
}

impl Serialize for WarpAccount {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let extra = usize::from(!matches!(self.token_origin, TokenOrigin::Unknown));
        let mut st = serializer.serialize_struct("WarpAccount", 15 + extra)?;
        st.serialize_field("id", &self.id)?;
        st.serialize_field("token", &self.token)?;
        st.serialize_field("privateKey", &self.private_key)?;
        st.serialize_field("publicKey", &self.public_key)?;
        st.serialize_field("peerPublicKey", &self.peer_public_key)?;
        st.serialize_field("addressV4", &self.address_v4)?;
        if !self.address_v6.is_empty() {
            st.serialize_field("addressV6", &self.address_v6)?;
        }
        if !self.client_id.is_empty() {
            st.serialize_field("clientId", &self.client_id)?;
        }
        if !self.account_type.is_empty() {
            st.serialize_field("accountType", &self.account_type)?;
        }
        st.serialize_field("warpPlus", &self.warp_plus)?;
        st.serialize_field("licenseUnverified", &self.license_unverified)?;
        st.serialize_field("hasToken", &self.has_token)?;
        st.serialize_field("imported", &self.imported)?;
        st.serialize_field("license", &self.license)?;
        st.serialize_field("createdAtUnix", &self.created_at_unix)?;
        match &self.token_origin {
            TokenOrigin::Official => st.serialize_field("tokenOrigin", "official")?,
            TokenOrigin::CustomRelay(base) => st.serialize_field("relayBase", base)?,
            TokenOrigin::Unknown => {}
        }
        st.end()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WarpAccountWire {
    id: String,
    #[serde(default)]
    token: String,
    private_key: String,
    public_key: String,
    peer_public_key: String,
    address_v4: String,
    #[serde(default)]
    address_v6: String,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    account_type: String,
    #[serde(default)]
    warp_plus: bool,
    #[serde(default)]
    license_unverified: bool,
    #[serde(default)]
    has_token: bool,
    #[serde(default)]
    imported: bool,
    #[serde(default)]
    license: String,
    #[serde(default)]
    created_at_unix: i64,
    #[serde(default)]
    relay_base: String,
    #[serde(default)]
    token_origin: Option<String>,
}

impl<'de> Deserialize<'de> for WarpAccount {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let wire = WarpAccountWire::deserialize(deserializer)?;
        let raw_relay = wire.relay_base.trim();
        let raw_origin = wire.token_origin.as_deref().map(str::trim);
        let token_origin = match (raw_origin, raw_relay.is_empty()) {
            (Some("official"), true) => TokenOrigin::Official,
            (Some("official"), false) => {
                return Err(serde::de::Error::custom(
                    "противоречивое происхождение токена: official вместе с relayBase",
                ));
            }
            (None | Some("relay"), false) => {
                let norm = normalize_relay_base_url(raw_relay)
                    .map_err(|_| serde::de::Error::custom("некорректный relayBase аккаунта WARP"))?;
                TokenOrigin::CustomRelay(norm)
            }
            (Some("relay"), true) => {
                return Err(serde::de::Error::custom(
                    "tokenOrigin=relay требует непустой relayBase",
                ));
            }
            (None | Some("unknown"), true) => TokenOrigin::Unknown,
            (Some("unknown"), false) => {
                return Err(serde::de::Error::custom(
                    "противоречивое происхождение токена: unknown вместе с relayBase",
                ));
            }
            (Some(other), _) => {
                return Err(serde::de::Error::custom(format!(
                    "неизвестное значение tokenOrigin: {other:?}"
                )));
            }
        };
        Ok(WarpAccount {
            id: wire.id,
            token: wire.token,
            private_key: wire.private_key,
            public_key: wire.public_key,
            peer_public_key: wire.peer_public_key,
            address_v4: wire.address_v4,
            address_v6: wire.address_v6,
            client_id: wire.client_id,
            account_type: wire.account_type,
            warp_plus: wire.warp_plus,
            license_unverified: wire.license_unverified,
            has_token: wire.has_token,
            imported: wire.imported,
            license: wire.license,
            created_at_unix: wire.created_at_unix,
            token_origin,
        })
    }
}

impl fmt::Debug for WarpAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WarpAccount")
            .field("id", &self.id)
            .field("token", &"<redacted>")
            .field("private_key", &"<redacted>")
            .field("public_key", &self.public_key)
            .field("peer_public_key", &self.peer_public_key)
            .field("address_v4", &self.address_v4)
            .field("address_v6", &self.address_v6)
            .field("client_id", &self.client_id)
            .field("account_type", &self.account_type)
            .field("warp_plus", &self.warp_plus)
            .field("license_unverified", &self.license_unverified)
            .field("has_token", &self.has_token)
            .field("imported", &self.imported)
            .field("license", &"<redacted>")
            .field("created_at_unix", &self.created_at_unix)
            .field("token_origin", &self.token_origin)
            .finish()
    }
}

impl Drop for WarpAccount {
    fn drop(&mut self) {
        self.token.zeroize();
        self.private_key.zeroize();
        self.license.zeroize();
    }
}

/// Публичная карточка аккаунта WARP для API (без секретов).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicWarpAccount {
    pub id: String,
    pub public_key: String,
    pub peer_public_key: String,
    pub address_v4: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address_v6: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub client_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub account_type: String,
    pub warp_plus: bool,
    #[serde(default)]
    pub license_unverified: bool,
    pub has_token: bool,
    #[serde(default)]
    pub imported: bool,
    #[serde(default)]
    pub created_at_unix: i64,
    #[serde(default)]
    pub token_origin: PublicTokenOrigin,
}

/// Индивидуальный аккаунт WARP, закреплённый за конкретным созданным туннелем (B16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelAccount {
    pub tunnel_mode: TargetMode,
    pub tunnel_id: String,
    pub account: WarpAccount,
}
