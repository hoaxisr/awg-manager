//! Создание, импорт и удаление интерфейса с подтверждением хуком.

use super::*;

impl Ndms {
    /// Замок «создание в полёте» (В3) — один на все создания интерфейсов: kernel-туннель,
    /// импорт nativewg, модуль. Свежий список и выбор номера — под ним. Под `ListHold` не
    /// брать; под ним не звать то, что ждёт приёмник хуков вызывающего (контракт `create`).
    pub async fn creation_flight(&self) -> Flight {
        Flight { _guard: self.flight.clone().lock_owned().await }
    }

    /// См. `Ifaces::hold_lists`: пока жив `ListHold`, не звать `create`/`import_wireguard`/
    /// `snapshot`/`confirm` — они ждут список, который удержание не даёт начать (взаимоблокировка).
    pub async fn hold_lists(&self) -> ListHold {
        self.ifaces.hold_lists().await
    }

    /// Создание записи `name` (rci B6): фраза в ответе → хук `ifcreated` (имя ядра) не
    /// дольше `CREATE_CONFIRM` → иначе один полный список; не подтвердилась — снос.
    ///
    /// Не звать из задачи, читающей приёмник хуков: подтверждение ждёт хук, который насос
    /// отдаст только через этот приёмник. Не отменять после POST (не класть в `select!`):
    /// брошенный вызов оставит созданную запись без подтверждения и без сноса.
    /// То же — у `import_wireguard`.
    pub async fn create(&self, name: &str, _flight: &Flight) -> Result<Created, CreateError> {
        let hooks = self.post_create(name).await?;
        match self.confirmed(name, hooks).await {
            Some(kernel) => Ok(Created { id: name.to_owned(), kernel }),
            None => Err(self.remove_unconfirmed(name).await),
        }
    }

    /// POST создания и фраза в ответе; приёмник `ifcreated` записи — для `confirmed`.
    pub(super) async fn post_create(&self, name: &str) -> Result<mpsc::UnboundedReceiver<Hook>, CreateError> {
        // До POST: хук может прийти раньше ответа.
        let hooks = self.watch_created(Some(name), None);
        let resp = match self.write(&forms::create(name), tolerate_none).await {
            Ok(r) => r,
            Err(WriteError::Status { failures, .. }) if failures.iter().any(|m| forms::index_too_large(m)) => {
                return Err(CreateError::NoFreeIndex);
            }
            Err(e) => return Err(CreateError::Write(e)),
        };
        if !write::created(&resp, name) {
            return Err(CreateError::NotCreated { messages: write::messages(&resp) });
        }
        Ok(hooks)
    }

    /// Импорт `.conf` (rci B7): имя записи выбирает NDMS (`created` ответа), дальше — как
    /// `create`. В журнал — только путь: в теле приватный ключ. `own` — имя, которое может
    /// дать импорт (ADR-0010: разбор имён — у `tunnel::link`): чужой тип в полёте импорта
    /// своим не засчитывается.
    pub async fn import_wireguard(&self, conf: &[u8], filename: &str, own: OwnName, _flight: &Flight) -> Result<Created, CreateError> {
        let hooks = self.watch_created(None, Some(own));
        let body = forms::import(&awgm_proto::keys::base64(conf), filename);
        let resp = self
            .send(&body, tolerate_none, "ndms: POST interface.wireguard.import".to_owned(), true)
            .await
            .map_err(CreateError::Write)?;
        let imp = &resp["interface"]["wireguard"]["import"];
        let name = imp["created"].as_str().unwrap_or_default();
        if name.is_empty() {
            return Err(CreateError::NotCreated { messages: write::messages(&resp) });
        }
        if let Some(other) = imp["intersects"].as_str().filter(|s| !s.is_empty()) {
            crate::log::warn(format_args!("ndms: импорт {name} пересекается с {other}"));
        }
        match self.confirmed(name, hooks).await {
            Some(kernel) => Ok(Created { id: name.to_owned(), kernel }),
            None => Err(self.remove_unconfirmed(name).await),
        }
    }

    /// Снос записи (rci B9). `hold` — удержание сохранения, взятое вызывающим после последней
    /// проверки, которая может отказать без команд; ссылка доказывает, что оно живо.
    pub async fn remove(&self, name: &str, _hold: &RemovalHold) -> Result<Removed, WriteError> {
        let r = self.write(&forms::remove(name), forms::tolerate_missing_interface).await?;
        // Терпимый отказ — единственный `status: error`, доходящий сюда как `Ok`.
        Ok(if write::status_errors(&r).is_empty() { Removed::Gone } else { Removed::AlreadyAbsent })
    }

    /// `ifcreated` записи `id` пришёл в полёте импорта (см. `Watch::imported`).
    pub fn imported(&self, id: &str) -> bool {
        self.watchers.lock().unwrap_or_else(PoisonError::into_inner).imported.contains(id)
    }

    fn watch_created(&self, id: Option<&str>, own: Option<OwnName>) -> mpsc::UnboundedReceiver<Hook> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut w = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
        w.list.retain(|(_, _, tx)| !tx.is_closed());
        w.list.push((id.map(str::to_owned), own, tx));
        rx
    }

    /// Подтверждение созданной записи: хук `ifcreated` (имя ядра) не дольше `CREATE_CONFIRM`,
    /// иначе один полный список, без повторов; `None` — не подтверждена.
    pub(super) async fn confirmed(&self, name: &str, mut hooks: mpsc::UnboundedReceiver<Hook>) -> Option<String> {
        let hooked = tokio::time::timeout(CREATE_CONFIRM, async {
            while let Some(h) = hooks.recv().await {
                if h.id == name
                    && let Some(k) = ifaces::valid_kernel_name(name, &h.system_name)
                {
                    return Some(k.to_owned());
                }
            }
            None
        })
        .await;
        if let Ok(Some(kernel)) = hooked {
            return Some(kernel);
        }
        // Отказ списка — тоже «не подтверждено».
        match self.ifaces.confirm(name).await {
            Ok(Some(i)) => self.ifaces.kernel_name(&i),
            Ok(None) => None,
            Err(e) => {
                crate::log::warn(format_args!("ndms: подтверждение {name}: {e}"));
                None
            }
        }
    }

    /// Снос неподтверждённой записи ядра: создана нами (фраза), оставить её висеть хуже, чем
    /// снести.
    async fn remove_unconfirmed(&self, name: &str) -> CreateError {
        let hold = self.saver.hold_for_removal().await;
        let removed = match self.remove(name, &hold).await {
            Ok(_) => true,
            // Отказ NDMS уже в журнале (`warn_rejected`).
            Err(WriteError::Status { .. } | WriteError::Batch { .. }) => false,
            Err(e) => {
                crate::log::warn(format_args!("ndms: снос неподтверждённой {name}: {}", write::escape(&e.to_string())));
                false
            }
        };
        CreateError::Unconfirmed { id: name.to_owned(), removed }
    }
}
