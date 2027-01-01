//! Записи модулей в NDMS: создание под меткой, снятие, запись и чтение.

use super::*;

/// Ручки NDMS модулей (MODULES.md §1 «NDMS»): право — `Granted`, проверки payload'а — до
/// отправки (`guest`).
impl Ndms {
    /// `POST /ndms/write`: один cmd — одиночный POST (объект), несколько — батч (массив).
    /// Отказ терпим, если в его тексте есть подстрока из `tolerate` (без учёта регистра);
    /// ответ терпим, только если терпим каждый отказ, — иначе в `Rejected` все отказы, и
    /// терпимые: их команда тоже не применилась.
    pub async fn write_guest(&self, _g: &Granted<NdmsWrite>, module: &ModuleName, cmds: &[Value], tolerate: &[String]) -> Result<Vec<Value>, GuestError> {
        if cmds.is_empty() {
            return Err(GuestError::Invalid("cmds: пусто".to_owned()));
        }
        // Пустая подстрока терпела бы любой отказ.
        if tolerate.iter().any(String::is_empty) {
            return Err(GuestError::Invalid("tolerate: пустая строка".to_owned()));
        }
        if let Some(why) = guest::refuse(cmds) {
            return Err(GuestError::Invalid(why));
        }
        self.own_only(module, &guest::interfaces_addressed(cmds)).await?;
        let tolerate: Vec<String> = tolerate.iter().map(|t| t.to_lowercase()).collect();
        let tol = |m: &str| {
            let m = m.to_lowercase();
            tolerate.iter().any(|t| m.contains(t.as_str()))
        };
        crate::log::info(format_args!("[{module}] {}", write::post_line(cmds)));
        let _changed = self.changed().map_err(guest_write)?;
        let r = match cmds {
            [one] => post_checked(&self.rci, one, tolerate_none).await.map(|v| vec![v]),
            _ => post_batch_checked(&self.rci, cmds, tolerate_none).await,
        };
        // Терпимость модуля — после отказов NDMS (тексты уже без ключей): терпимый ответ
        // целиком — `Ok`, без W в журнале.
        let r = match r {
            Err(WriteError::Status { failures, response }) if failures.iter().all(|m| tol(m)) => Ok(vec![response]),
            Err(WriteError::Batch { failures, results }) if failures.iter().all(|(_, m)| tol(m)) => Ok(results),
            r => r,
        };
        warn_rejected(r).map_err(guest_write)
    }

    /// `POST /ndms/interfaces`: младший свободный номер класса по свежему списку под замком
    /// создания (В3), создание, метка модуля (П8: не легла — созданное сносится). `taken` —
    /// id, занятые `link`/`creating` туннелей ядра (считает вызывающий по снимку хранилища).
    /// Номер нигде не сохраняется: следующий выбор увидит запись в списке.
    pub async fn create_guest(
        &self,
        _g: &Granted<NdmsWrite>,
        module: &ModuleName,
        class: IfaceClass,
        own: &OwnId,
        description: &str,
        taken: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<Created, GuestError> {
        let label = guest_label(description, module, own)?;
        let _flight = self.creation_flight().await;
        // Одна единица «в полёте» на всё создание — POST, подтверждение, метка (ревью I2):
        // остановка ждёт её конца, и закрытие приёма не оставит запись без метки.
        let _unit = self.changed().map_err(guest_write)?;
        let n = Ndms { held: true, ..self.clone() };
        let listed = n.ifaces.confirm_all().await.map_err(guest_rci)?;
        // Повтор после обрыва: созданный прошлым запросом интерфейс модуль узнаёт из отказа,
        // а не получает второй с той же меткой.
        if let Some(i) = listed.values().find(|i| n.owner(i).is_some_and(|(m, o)| m == *module && o == *own)) {
            return Err(GuestError::Exists(i.id.clone()));
        }
        // Принятой под этим `ownId` записи на роутере больше нет: новый интерфейс — свой, с меткой.
        n.forget_own(module, own).await?;
        let devs = crate::sys::netdev::names(&self.sysfs).map_err(|e| GuestError::Internal(format!("{}: {e}", self.sysfs.display())))?;
        let id = link::guest_free(class, &listed, taken, &|d| devs.iter().any(|x| x == d));
        let hooks = n.post_create(&id).await.map_err(|e| match e {
            CreateError::Write(e) => guest_write(e),
            CreateError::NotCreated { messages } => GuestError::Rejected(messages.into_iter().map(|m| (0, m)).collect()),
            CreateError::NoFreeIndex => GuestError::Unavailable(e.to_string()),
            // `post_create` подтверждения не ждёт.
            e @ CreateError::Unconfirmed { .. } => GuestError::Internal(e.to_string()),
        })?;
        // Не подтвердилась — снос (ревью, minor 5): запись создана нами (фраза), без метки
        // модуль её не снимет; отсутствующая терпится.
        let Some(kernel) = n.confirmed(&id, hooks).await else {
            n.discard_guest(module, &id).await;
            return Err(GuestError::Timeout);
        };
        if let Err(e) = n.write(&forms::describe(&id, &label), tolerate_none).await {
            n.discard_guest(module, &id).await;
            return Err(guest_write(e));
        }
        Ok(Created { id, kernel })
    }

    /// `PUT /ndms/interfaces/{id}/description`: новый текст и прежняя метка; принятый остаётся без неё, а у
    /// встроенного сервера описание не меняется. Замок тот же, что у снятия: запись описания в снятый интерфейс
    /// создала бы его заново.
    pub async fn describe_guest(&self, _g: &Granted<NdmsWrite>, module: &ModuleName, id: &str, description: &str) -> Result<(), GuestError> {
        let _flight = self.creation_flight().await;
        let map = self.ifaces.confirm_all().await.map_err(guest_rci)?;
        let own = self.own_on(&map, module, id)?;
        let stands = map.get(id).map(|i| i.description.as_str()).unwrap_or_default();
        let label = match stands {
            BUILTIN_SERVER => return Err(GuestError::Taken(format!("{id} — встроенный сервер Keenetic: его описание не меняется"))),
            _ if owner_of(stands).is_some() => guest_label(description, module, &own)?,
            _ => described_plain(description).map_err(GuestError::Invalid)?,
        };
        self.write(&forms::describe(id, &label), tolerate_none).await.map(drop).map_err(guest_write)
    }

    /// `ownId` своего интерфейса ([`Ndms::owner`]) по свежей карте: нет интерфейса — `Unknown`, чужой —
    /// `NotOwned`.
    pub(crate) async fn own_id(&self, module: &ModuleName, id: &str) -> Result<OwnId, GuestError> {
        self.own_on(&self.ifaces.confirm_all().await.map_err(guest_rci)?, module, id)
    }

    /// То же по уже прочитанной карте.
    pub(crate) fn own_on(&self, map: &ifaces::Map, module: &ModuleName, id: &str) -> Result<OwnId, GuestError> {
        let i = map.get(id).ok_or_else(|| GuestError::Unknown(format!("интерфейса {id:?} нет")))?;
        self.owner(i).filter(|(m, _)| m == module).map(|(_, own)| own).ok_or(GuestError::NotOwned)
    }

    /// Модуль пишет и читает конфигурацию только своих интерфейсов — с меткой
    /// ` [awgm:<модуль>/…]` (решение владельца 21.12; как own-only у `tunnels.write`) или принятых.
    /// Отсутствующий — Invalid (В5: запись могла бы его создать, rci B8), чужой или без
    /// метки — NotOwned. Сначала карта как есть; отказ — только по свежему списку (rci
    /// B12): метку пишет `create_guest`, хука на смену описания нет, и карта может её не
    /// знать. Разрешение по карте без списка: снятую в веб-морде метку карта узнает со
    /// следующим списком — принято, как и В5 по той же карте. Принятый — только по свежему: смену ключа хуки
    /// не приносят, а с ней права кончаются.
    async fn own_only(&self, module: &ModuleName, ids: &[String]) -> Result<(), GuestError> {
        let foreign = |map: &ifaces::Map, owner: &dyn Fn(&Iface) -> Option<(ModuleName, OwnId)>| {
            ids.iter().find(|id| map.get(id.as_str()).is_none_or(|i| owner(i).is_none_or(|(m, _)| m != *module))).cloned()
        };
        if ids.is_empty() || foreign(&self.ifaces.snapshot(Duration::MAX).await.map_err(guest_rci)?, &|i| owner_of(&i.description)).is_none() {
            return Ok(());
        }
        let map = self.ifaces.confirm_all().await.map_err(guest_rci)?;
        match foreign(&map, &|i| self.owner(i)) {
            None => Ok(()),
            Some(id) if !map.contains_key(&id) => Err(GuestError::Invalid(format!("интерфейса {id:?} нет"))),
            Some(_) => Err(GuestError::NotOwned),
        }
    }

    /// Снос записи модуля, созданной без метки (П8, ревью I2): под удержанием сохранения.
    async fn discard_guest(&self, module: &ModuleName, id: &str) {
        let hold = self.saver.hold_for_removal().await;
        if let Err(r) = self.remove(id, &hold).await {
            crate::log::warn(format_args!("[{module}] {id} без метки не снесена: {}", write::escape(&r.to_string())));
        }
    }

    /// `DELETE /ndms/interfaces/{id}`: владелец — по свежему списку. Вместе с интерфейсом уходит и память о
    /// принятом.
    pub async fn remove_guest(&self, _g: &Granted<NdmsWrite>, module: &ModuleName, id: &str) -> Result<GuestRemoved, GuestError> {
        // Тот же замок, что у `create_guest` и `set_acl`: правка списка доступа не должна застать
        // интерфейс снятым (привязка списка создала бы его заново).
        let _flight = self.creation_flight().await;
        let Some(i) = self.ifaces.confirm(id).await.map_err(guest_rci)? else {
            // Прошлое снятие могло оборваться на строках: повтор их доводит.
            self.acl_leftovers(module, id).await.map_err(guest_write)?;
            self.forget_adopted(module, id).await?;
            return Ok(GuestRemoved::Absent);
        };
        if self.owner(&i).is_none_or(|(m, _)| m != *module) {
            return Err(GuestError::NotOwned);
        }
        let hold = self.saver.hold_for_removal().await;
        let removed = self.remove(id, &hold).await.map_err(guest_write)?;
        // Оставшиеся строки — до отпускания удержания: сохранение заказано одно на всё снятие.
        self.acl_leftovers(module, id).await.map_err(guest_write)?;
        self.forget_adopted(module, id).await?;
        Ok(match removed {
            Removed::Gone => GuestRemoved::Gone,
            Removed::AlreadyAbsent => GuestRemoved::Absent,
        })
    }

    /// Снос всех интерфейсов модуля при его удалении (Q3), без имени — любого модуля (`cleanup`):
    /// владелец — по метке в свежем списке, как в `remove_guest`. Процесса модуля уже нет, но
    /// начатое им создание идёт до конца и метку ставит последней — список читается после него,
    /// под замком создания. Возврат — снятые id. Отказ NDMS по одному интерфейсу остальные не
    /// держит, возвращаются все; нет ответа или связи — дальше не идём. Принятые остаются на роутере как есть:
    /// ядро их только забывает.
    pub(crate) async fn remove_labeled(&self, module: Option<&ModuleName>) -> Result<Vec<String>, Vec<Unremoved>> {
        // Замок до конца: `set_acl`, вставший в очередь, увидит интерфейс снятым, а не привяжет список заново.
        let _flight = self.creation_flight().await;
        let map = self.ifaces.confirm_all().await.map_err(|e| vec![Unremoved { id: None, why: guest_rci(e) }])?;
        let ours = |i: &Iface| owner_of(&i.description).map(|(m, _)| m).filter(|m| module.is_none_or(|n| n == m));
        let own: Vec<(&str, ModuleName)> = map.values().filter_map(|i| Some((i.id.as_str(), ours(i)?))).collect();
        let forgotten = async || self.forget_all_adopted(module).await.map_err(|why| Unremoved { id: None, why });
        if own.is_empty() {
            return forgotten().await.map(|()| Vec::new()).map_err(|e| vec![e]);
        }
        let hold = self.saver.hold_for_removal().await;
        let (mut gone, mut left) = (Vec::new(), Vec::new());
        for (id, owner) in own {
            let removed = match self.remove(id, &hold).await {
                Ok(removed) => self.acl_out_leftovers(&owner, id).await.map(|()| removed),
                Err(e) => Err(e),
            };
            match removed.map_err(guest_write) {
                Ok(Removed::Gone) => gone.push(id.to_owned()),
                Ok(Removed::AlreadyAbsent) => {}
                Err(why) => {
                    let rejected = matches!(why, GuestError::Rejected(_));
                    left.push(Unremoved { id: Some(id.to_owned()), why });
                    if !rejected {
                        break;
                    }
                }
            }
        }
        // После интерфейсов: на полном носителе записать нечем, а их снятие этого не ждёт.
        left.extend(forgotten().await.err());
        if left.is_empty() { Ok(gone) } else { Err(left) }
    }

    /// `GET /ndms/rci/<path>` (В4): путь — белым списком, тело как есть, без кэша.
    pub async fn read_guest(&self, _g: &Granted<NdmsRead>, module: &ModuleName, path: &str) -> Result<Value, GuestError> {
        let ids: Vec<String> = guest::read_allowed(path).map_err(GuestError::Invalid)?.into_iter().map(str::to_owned).collect();
        self.own_only(module, &ids).await?;
        self.rci.get(path).await.map_err(guest_rci)
    }
}

/// `described`: метку и строку журнала задаёт ядро, в тексте модуля их не подделать (раунд 5).
fn guest_label(description: &str, module: &ModuleName, own: &OwnId) -> Result<String, GuestError> {
    described(description, module, own).map_err(GuestError::Invalid)
}

/// Отказ транспорта модулю: не отправлено — `Unavailable`; отправлено без ответа — `Timeout`.
pub(crate) fn guest_rci(e: RciError) -> GuestError {
    match e {
        RciError::Connect { .. } | RciError::Closed | RciError::Timeout { stage: Stage::Queue, .. } => GuestError::Unavailable(e.to_string()),
        RciError::Lost { .. } | RciError::Timeout { stage: Stage::Reply, .. } => GuestError::Timeout,
        RciError::Http { .. } => GuestError::Rejected(vec![(0, write::redact_keys(&e.to_string()))]),
        RciError::BadPath { .. } => GuestError::Invalid(e.to_string()),
        RciError::Body { .. } => GuestError::Internal(e.to_string()),
    }
}

pub(crate) fn guest_write(e: WriteError) -> GuestError {
    match e {
        WriteError::Transport(e) => guest_rci(e),
        WriteError::Status { failures, .. } => GuestError::Rejected(failures.into_iter().map(|m| (0, m)).collect()),
        WriteError::Batch { failures, .. } => GuestError::Rejected(failures),
        WriteError::Shape { .. } => GuestError::Internal(e.to_string()),
        WriteError::Closed => GuestError::Unavailable("ядро останавливается".to_owned()),
    }
}

/// Отказ NDMS (нетерпимый `status: error`) — одна W-строка с текстом NDMS (решение владельца
/// 20.12): вызывающий может ошибку проглотить, а журнал роутера её уже записал. Терпимые
/// отказы до сюда не доходят (`Ok`), сбой транспорта — не отказ NDMS.
pub(super) fn warn_rejected<T>(r: Result<T, WriteError>) -> Result<T, WriteError> {
    if let Err(e @ (WriteError::Status { .. } | WriteError::Batch { .. })) = &r {
        // Текст NDMS может повторить присланное модулем — без управляющих символов.
        crate::log::warn(format_args!("запись отклонена: {}", write::escape(&e.to_string())));
    }
    r
}
