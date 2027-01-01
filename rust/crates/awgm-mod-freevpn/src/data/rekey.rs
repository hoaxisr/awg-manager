//! Новый ключ туннеля: чья регистрация стоит в ядре, а чью снимать (B68).

use super::*;
use crate::warp::{TargetMode, should_carry_license};

impl ModuleData {
    /// Туннель `id` сейчас получит ключ `account`: из черновика `pendingCreate` он переходит к туннелю.
    /// Прежняя регистрация остаётся его, пока ядро не покажет новый ключ ([`Self::settle_key`]).
    pub fn begin_rekey(&mut self, id: &str, account: WarpAccount) {
        self.pending_create = None;
        if let Some(prev) = self.pending_rekeys.insert(id.to_owned(), account) {
            self.push_pending_retire(prev);
        }
    }

    /// Открытый ключ туннеля в ядре — `key`: из двух регистраций та, чей он, остаётся туннелю, другая
    /// уходит в `pending_retire`. Ключа ядро не назвало — решать рано. `true` — там новая запись.
    pub fn settle_key(&mut self, mode: TargetMode, id: &str, key: &str) -> bool {
        let key = key.trim();
        if key.is_empty() {
            return false;
        }
        let Some(fresh) = self.pending_rekeys.remove(id) else {
            return false;
        };
        if fresh.public_key.trim() != key {
            return self.push_pending_retire(fresh);
        }
        let old = self.set_tunnel_account(mode, id, fresh.clone());
        // Туннель работал ключом основного слота: слот с негодным ключом ни искать, ни подключать не годится.
        // Остаётся, только если его WARP+ не перенёсся: другого места у ключа лицензии нет.
        let slot = self.account.as_ref().zip(old.as_ref()).is_some_and(|(slot, old)| {
            slot.public_key.trim() == old.public_key.trim()
                && !(should_carry_license(Some(slot)) && fresh.license.trim().is_empty())
        });
        if slot {
            self.account = Some(fresh);
            self.pending_key = None;
        }
        old.is_some_and(|old| self.push_pending_retire(old))
    }

    /// Регистрация туннеля; ответ — прежняя. `mode` — только для файла: запись ищется по `id`, вид туннель меняет.
    pub fn set_tunnel_account(&mut self, mode: TargetMode, id: &str, account: WarpAccount) -> Option<WarpAccount> {
        let mine = |ta: &TunnelAccount| ta.tunnel_id == id;
        let old = self.tunnel_accounts.iter().position(mine).map(|n| self.tunnel_accounts.remove(n).account);
        self.tunnel_accounts.push(TunnelAccount { tunnel_mode: mode, tunnel_id: id.to_owned(), account });
        old
    }

    /// Серверы, которые у туннеля уже умирали: сменённые и поставленные автоподменой, но не заработавшие.
    pub fn dead_servers(&self, id: &str) -> BTreeSet<String> {
        let records = self.swaps.get(id).into_iter().flat_map(|log| &log.items);
        records
            .flat_map(|r| {
                let failed = (r.verdict == Some(Verdict::NotWorking)).then_some(&r.new_endpoint);
                [Some(&r.old_endpoint), failed]
            })
            .flatten()
            .cloned()
            .collect()
    }
}
