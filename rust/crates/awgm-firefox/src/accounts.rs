//! Хранилище учётных записей исполнителя Firefox VPN в эфемерном каталоге состояния (`0700`/`0600`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::fxa::OAuthTokens;
use crate::guardian::{ProxyUsage, now_unix};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountStatus {
    Ready,
    QuotaReserved,
    Exhausted,
    ReauthRequired,
    Disabled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountMeta {
    pub id: String,
    pub email: String,
    pub uid: String,
    pub enabled: bool,
    pub status: AccountStatus,
    pub last_usage: Option<ProxyUsage>,
    pub last_error: String,
    pub updated_at_unix: i64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct AccountCredentials {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_unix: i64,
}

impl Drop for AccountCredentials {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StoreState {
    active_id: String,
    order: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AccountSummary {
    pub id: String,
    pub email: String,
    pub enabled: bool,
    pub active: bool,
    pub status: AccountStatus,
    pub usage: Option<ProxyUsage>,
    pub last_error: String,
}

pub struct AccountStore {
    data_dir: PathBuf,
    quota_threshold_pct: u8,
    state: StoreState,
    accounts: Vec<AccountMeta>,
}

impl AccountStore {
    pub fn load(data_dir: PathBuf, quota_threshold_pct: u8) -> Result<Self> {
        std::fs::create_dir_all(data_dir.join("accounts"))
            .with_context(|| format!("create accounts dir under {}", data_dir.display()))?;

        let state_path = data_dir.join("state.json");
        let state: StoreState = if state_path.exists() {
            let bytes = std::fs::read(&state_path).context("read state.json")?;
            serde_json::from_slice(&bytes).unwrap_or_default()
        } else {
            StoreState::default()
        };

        let mut loaded = Vec::new();
        let acc_root = data_dir.join("accounts");
        if let Ok(entries) = std::fs::read_dir(&acc_root) {
            for entry in entries.flatten() {
                if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                    continue;
                }
                let dir_name = entry.file_name().to_string_lossy().to_string();
                let meta_path = entry.path().join("account.json");
                if let Ok(bytes) = std::fs::read(&meta_path)
                    && let Ok(meta) = serde_json::from_slice::<AccountMeta>(&bytes)
                {
                    let clean_id = sanitize_id(&meta.id);
                    if clean_id.is_empty() || clean_id != meta.id || clean_id != dir_name {
                        continue;
                    }
                    loaded.push(meta);
                }
            }
        }

        let mut ordered = Vec::with_capacity(loaded.len());
        for id in &state.order {
            if let Some(pos) = loaded.iter().position(|a| &a.id == id) {
                ordered.push(loaded.remove(pos));
            }
        }
        loaded.sort_by(|a, b| a.id.cmp(&b.id));
        ordered.extend(loaded);

        let mut store = Self {
            data_dir,
            quota_threshold_pct,
            state,
            accounts: ordered,
        };
        store.sync_order();
        Ok(store)
    }

    pub fn active_id(&self) -> &str {
        &self.state.active_id
    }

    pub fn summaries(&self) -> Vec<AccountSummary> {
        self.accounts
            .iter()
            .map(|a| AccountSummary {
                id: a.id.clone(),
                email: a.email.clone(),
                enabled: a.enabled,
                active: a.id == self.state.active_id,
                status: a.status,
                usage: a.last_usage.clone(),
                last_error: a.last_error.clone(),
            })
            .collect()
    }

    pub fn upsert_account(
        &mut self,
        email: &str,
        uid: &str,
        tokens: &OAuthTokens,
    ) -> Result<AccountMeta> {
        let now = now_unix();
        let id = if !uid.trim().is_empty() {
            sanitize_id(uid)
        } else {
            sanitize_id(email)
        };
        if id.is_empty() {
            bail!("cannot derive valid account id");
        }

        let creds = AccountCredentials {
            access_token: tokens.access_token.clone(),
            refresh_token: tokens.refresh_token.clone(),
            expires_at_unix: if tokens.expires_in > 0 {
                now + tokens.expires_in
            } else {
                now + 3600
            },
        };
        self.write_credentials(&id, &creds)?;

        let meta = if let Some(existing) = self.accounts.iter_mut().find(|a| a.id == id) {
            existing.email = email.to_string();
            existing.uid = uid.to_string();
            existing.enabled = true;
            existing.status = AccountStatus::Ready;
            existing.last_error.clear();
            existing.updated_at_unix = now;
            existing.clone()
        } else {
            let m = AccountMeta {
                id: id.clone(),
                email: email.to_string(),
                uid: uid.to_string(),
                enabled: true,
                status: AccountStatus::Ready,
                last_usage: None,
                last_error: String::new(),
                updated_at_unix: now,
            };
            self.accounts.push(m.clone());
            m
        };

        self.write_meta(&meta)?;
        if self.state.active_id.is_empty() {
            self.state.active_id = id;
        }
        self.sync_order();
        self.save_state()?;
        Ok(meta)
    }

    #[cfg(test)]
    pub fn remove_account(&mut self, id: &str) -> Result<bool> {
        let Some(pos) = self.accounts.iter().position(|a| a.id == id) else {
            return Ok(false);
        };
        self.accounts.remove(pos);
        let dir = self.account_dir(id);
        let _ = std::fs::remove_dir_all(&dir);
        if self.state.active_id == id {
            self.state.active_id.clear();
        }
        self.sync_order();
        self.save_state()?;
        Ok(true)
    }

    #[cfg(test)]
    pub fn set_active(&mut self, id: &str) -> Result<()> {
        let now = now_unix();
        let acc = self
            .accounts
            .iter()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow::anyhow!("account '{id}' not found"))?;
        if !acc.enabled {
            bail!("cannot activate disabled account '{id}'");
        }
        if matches!(
            acc.status,
            AccountStatus::Exhausted | AccountStatus::ReauthRequired
        ) {
            bail!("cannot activate account '{id}' in status {:?}", acc.status);
        }
        if acc.status == AccountStatus::QuotaReserved && self.has_other_ready_account(id, now) {
            bail!("cannot activate account '{id}' at quota reserve threshold");
        }
        self.state.active_id = id.to_string();
        self.save_state()
    }

    pub fn is_account_usable(&self, id: &str) -> bool {
        self.accounts.iter().any(|a| {
            a.id == id
                && a.enabled
                && matches!(
                    a.status,
                    AccountStatus::Ready | AccountStatus::QuotaReserved
                )
        })
    }

    pub fn has_usable_account(&self, now: i64) -> bool {
        self.accounts.iter().any(|a| {
            if !a.enabled {
                return false;
            }
            match a.status {
                AccountStatus::Ready | AccountStatus::QuotaReserved => true,
                AccountStatus::Exhausted => a
                    .last_usage
                    .as_ref()
                    .is_some_and(|u| u.reset_at_unix > 0 && now >= u.reset_at_unix),
                AccountStatus::ReauthRequired | AccountStatus::Disabled => false,
            }
        })
    }

    #[cfg(test)]
    pub fn has_other_ready_account(&self, current_id: &str, now: i64) -> bool {
        self.accounts.iter().any(|a| {
            if !a.enabled || a.id == current_id {
                return false;
            }
            if a.status == AccountStatus::Ready {
                return true;
            }
            matches!(
                a.status,
                AccountStatus::Exhausted | AccountStatus::QuotaReserved
            ) && a
                .last_usage
                .as_ref()
                .is_some_and(|u| u.reset_at_unix > 0 && now >= u.reset_at_unix)
        })
    }

    pub fn load_credentials(&self, id: &str) -> Result<AccountCredentials> {
        let path = self.account_dir(id).join("credentials.json");
        let mut bytes =
            std::fs::read(&path).with_context(|| format!("read credentials for account '{id}'"))?;
        let parsed = serde_json::from_slice(&bytes)
            .with_context(|| format!("parse credentials for account '{id}'"));
        bytes.fill(0);
        parsed
    }

    pub fn update_credentials(&mut self, id: &str, tokens: &OAuthTokens) -> Result<()> {
        if !self.accounts.iter().any(|a| a.id == id) {
            bail!("account '{id}' not found");
        }
        let now = now_unix();
        let prev = self.load_credentials(id).ok();
        let refresh = if !tokens.refresh_token.is_empty() {
            tokens.refresh_token.clone()
        } else {
            prev.map(|p| p.refresh_token.clone()).unwrap_or_default()
        };
        let creds = AccountCredentials {
            access_token: tokens.access_token.clone(),
            refresh_token: refresh,
            expires_at_unix: if tokens.expires_in > 0 {
                now + tokens.expires_in
            } else {
                now + 3600
            },
        };
        self.write_credentials(id, &creds)
    }

    pub fn record_usage(&mut self, id: &str, mut usage: ProxyUsage) -> Result<AccountStatus> {
        let now = now_unix();
        let threshold = self.quota_threshold_pct;
        let acc = self
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow::anyhow!("account '{id}' not found"))?;
        let new_status = if !acc.enabled {
            AccountStatus::Disabled
        } else if usage.exhausted() {
            AccountStatus::Exhausted
        } else if usage.reaches_threshold(threshold) {
            AccountStatus::QuotaReserved
        } else {
            AccountStatus::Ready
        };
        if matches!(
            new_status,
            AccountStatus::Exhausted | AccountStatus::QuotaReserved
        ) && usage.reset_at_unix > 0
            && usage.reset_at_unix <= now
        {
            usage.reset_at_unix = now + 60;
        }
        acc.status = new_status;
        acc.last_usage = Some(usage);
        acc.last_error.clear();
        acc.updated_at_unix = now;
        let copy = acc.clone();
        self.write_meta(&copy)?;
        if new_status == AccountStatus::Exhausted && self.state.active_id == id {
            self.state.active_id.clear();
            let _ = self.save_state();
        }
        Ok(new_status)
    }

    pub fn mark_exhausted(&mut self, id: &str, usage: Option<ProxyUsage>, msg: &str) -> Result<()> {
        let now = now_unix();
        let acc = self
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow::anyhow!("account '{id}' not found"))?;
        acc.status = AccountStatus::Exhausted;
        match usage {
            Some(mut u) => {
                if u.reset_at_unix > 0 && u.reset_at_unix <= now {
                    u.reset_at_unix = now + 60;
                }
                acc.last_usage = Some(u);
            }
            None => {
                if let Some(prev) = acc.last_usage.as_mut() {
                    prev.remaining = 0;
                    if prev.reset_at_unix > 0 && prev.reset_at_unix <= now {
                        prev.reset_at_unix = now + 60;
                    }
                }
            }
        }
        acc.last_error = msg.to_string();
        acc.updated_at_unix = now;
        let copy = acc.clone();
        self.write_meta(&copy)?;
        if self.state.active_id == id {
            self.state.active_id.clear();
            let _ = self.save_state();
        }
        Ok(())
    }

    pub fn mark_reauth_required(&mut self, id: &str, msg: &str) -> Result<()> {
        let acc = self
            .accounts
            .iter_mut()
            .find(|a| a.id == id)
            .ok_or_else(|| anyhow::anyhow!("account '{id}' not found"))?;
        acc.status = AccountStatus::ReauthRequired;
        acc.last_error = msg.to_string();
        acc.updated_at_unix = now_unix();
        let copy = acc.clone();
        self.write_meta(&copy)?;
        if self.state.active_id == id {
            self.state.active_id.clear();
            let _ = self.save_state();
        }
        Ok(())
    }

    pub fn select_usable_account(&mut self, now: i64) -> Option<AccountMeta> {
        let mut recovered_ids = Vec::new();
        for acc in &mut self.accounts {
            if !acc.enabled {
                continue;
            }
            if matches!(
                acc.status,
                AccountStatus::Exhausted | AccountStatus::QuotaReserved
            ) && let Some(u) = &acc.last_usage
                && u.reset_at_unix > 0
                && now >= u.reset_at_unix
            {
                acc.status = AccountStatus::Ready;
                acc.last_error.clear();
                acc.updated_at_unix = now;
                recovered_ids.push(acc.clone());
            }
        }
        for m in recovered_ids {
            let _ = self.write_meta(&m);
        }

        if !self.state.active_id.is_empty()
            && let Some(cur) = self.accounts.iter().find(|a| {
                a.id == self.state.active_id && a.enabled && a.status == AccountStatus::Ready
            })
        {
            return Some(cur.clone());
        }

        if let Some(next_ready) = self
            .accounts
            .iter()
            .find(|a| a.enabled && a.status == AccountStatus::Ready)
            .cloned()
        {
            if self.state.active_id != next_ready.id {
                self.state.active_id = next_ready.id.clone();
                let _ = self.save_state();
            }
            return Some(next_ready);
        }

        if let Some(cur_res) = self.accounts.iter().find(|a| {
            a.id == self.state.active_id && a.enabled && a.status == AccountStatus::QuotaReserved
        }) {
            return Some(cur_res.clone());
        }

        if let Some(res) = self
            .accounts
            .iter()
            .find(|a| a.enabled && a.status == AccountStatus::QuotaReserved)
            .cloned()
        {
            if self.state.active_id != res.id {
                self.state.active_id = res.id.clone();
                let _ = self.save_state();
            }
            return Some(res);
        }

        None
    }

    fn account_dir(&self, id: &str) -> PathBuf {
        self.data_dir.join("accounts").join(id)
    }

    fn sync_order(&mut self) {
        self.state.order = self.accounts.iter().map(|a| a.id.clone()).collect();
    }

    fn save_state(&self) -> Result<()> {
        let path = self.data_dir.join("state.json");
        write_atomic(&path, &serde_json::to_vec_pretty(&self.state)?, false)
    }

    fn write_meta(&self, meta: &AccountMeta) -> Result<()> {
        let dir = self.account_dir(&meta.id);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("account.json");
        write_atomic(&path, &serde_json::to_vec_pretty(meta)?, false)
    }

    fn write_credentials(&self, id: &str, creds: &AccountCredentials) -> Result<()> {
        let dir = self.account_dir(id);
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("credentials.json");
        let mut bytes = serde_json::to_vec_pretty(creds)?;
        let res = write_atomic(&path, &bytes, true);
        bytes.fill(0);
        res
    }
}

pub(crate) fn sanitize_id(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect()
}

static TMP_COUNTER: AtomicUsize = AtomicUsize::new(0);

fn write_atomic(path: &Path, data: &[u8], secret: bool) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| anyhow::anyhow!("path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(
        ".{}.tmp.{}.{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id(),
        seq
    ));

    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mode = if secret { 0o600 } else { 0o644 };
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(mode)
            .open(&tmp)?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    #[cfg(not(unix))]
    {
        let _ = secret;
        std::fs::write(&tmp, data)?;
    }

    std::fs::rename(&tmp, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "awgm-firefox-acc-{tag}-{}-{}",
            std::process::id(),
            now_unix()
        ));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn dummy_tokens(tok: &str) -> OAuthTokens {
        OAuthTokens {
            access_token: tok.into(),
            refresh_token: format!("ref-{tok}"),
            expires_in: 3600,
            scope: "profile".into(),
            token_type: "bearer".into(),
        }
    }

    #[test]
    fn failover_switches_at_threshold_and_falls_back_to_last_reserved() {
        let dir = temp_dir("failover");
        let mut store = AccountStore::load(dir.clone(), 95).unwrap();
        store
            .upsert_account("a@example.com", "accA", &dummy_tokens("tA"))
            .unwrap();
        store
            .upsert_account("b@example.com", "accB", &dummy_tokens("tB"))
            .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join("accounts/accA/credentials.json"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600, "credentials.json must be 0600");
        }

        let base = now_unix();
        assert_eq!(store.select_usable_account(base).unwrap().id, "accA");

        store
            .record_usage(
                "accA",
                ProxyUsage {
                    unlimited: false,
                    limit: 1000,
                    remaining: 50,
                    reset_at_unix: base + 5000,
                },
            )
            .unwrap();
        assert_eq!(store.select_usable_account(base).unwrap().id, "accB");
        assert_eq!(store.active_id(), "accB");

        store
            .mark_exhausted(
                "accB",
                Some(ProxyUsage {
                    unlimited: false,
                    limit: 1000,
                    remaining: 0,
                    reset_at_unix: base + 2000,
                }),
                "429",
            )
            .unwrap();
        assert_eq!(store.select_usable_account(base).unwrap().id, "accA");
        assert_eq!(store.select_usable_account(base + 2500).unwrap().id, "accB");
        assert!(store.set_active("accA").is_err());

        assert!(store.remove_account("accA").unwrap());
        assert!(
            store
                .update_credentials("accA", &dummy_tokens("ghost"))
                .is_err()
        );
        assert!(!dir.join("accounts/accA/credentials.json").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
