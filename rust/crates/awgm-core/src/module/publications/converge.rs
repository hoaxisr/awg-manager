//! Приведение записей роутера к заявкам модулей и имени панели.

use super::*;

impl Inner {
    pub(super) async fn claim(&self, by: ModuleName, name: Label, routes: Vec<Route>) -> Result<PublicationView, Refusal> {
        let mut st = self.st.lock().await;
        let d = self.store.get();
        if d.publications.is_panel(&name) {
            return Err(Refusal::Panel(name));
        }
        let theirs = d.publications.claims.get(&name).into_iter().flatten().filter(|(m, _)| **m != by);
        for (m, held) in theirs {
            let meets = |r: &Route| held.iter().any(|h| covers(&h.path_prefix, &r.path_prefix) || covers(&r.path_prefix, &h.path_prefix));
            if routes.iter().any(meets) {
                return Err(Refusal::Held(m.clone()));
            }
        }
        if self.foreign(&by, &routes).await.map_err(Refusal::Internal)? {
            return Err(Refusal::Listening);
        }
        let seen = self.see().await;
        self.vacant(&name, &seen)?;
        let (n, set) = (name.clone(), routes.clone());
        self.write(move |p| drop(p.claims.entry(n).or_default().insert(by, set))).await.map_err(Refusal::Internal)?;
        self.settle(&mut st, Some(&name), seen).await;
        Ok(self.view(&name, &st[&name], routes))
    }

    /// Чужой записи на имени нет — по чтению, если оно вышло.
    pub(super) fn vacant(&self, name: &Label, seen: &Seen) -> Result<(), Refusal> {
        let taken = !self.store.get().publications.owned.contains(name) && seen.as_ref().is_ok_and(|r| r.record(name).is_some());
        if taken { Err(Refusal::Foreign) } else { Ok(()) }
    }

    /// Порт хоть одной цели слушает не этот модуль. Сам вход до первого пути не слушает, но станет: цель на него —
    /// петля.
    async fn foreign(&self, by: &ModuleName, routes: &[Route]) -> Result<bool, String> {
        for r in routes {
            let Target::Port(port) = r.target else { continue };
            if port.get() == self.ingress.port() {
                return Ok(true);
            }
            let (proc, group) = (self.proc.clone(), self.modules.pid(by.as_str()));
            let r = tokio::task::spawn_blocking(move || listen::foreign_listener(&proc, Proto::Tcp, port, group)).await;
            if r.unwrap_or_else(|e| Err(e.into())).map_err(|e| format!("кто слушает порт {port}: {e}"))? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Заявки модулей, которых уже нет или у которых нет права. Не вышло — `W`: повторит следующий старт, а
    /// панель такую заявку показывает и снимает.
    pub(super) async fn forget_barred(&self, st: &mut States) {
        let gone: BTreeSet<ModuleName> = self.store.get().publications.claims.values().flat_map(BTreeMap::keys).filter(|m| self.barred(m)).cloned().collect();
        for m in gone {
            let left = self.withdraw(st, Some(&m), |_| true).await;
            if left.is_empty() {
                log::warn(format_args!("модуль {m} не установлен или без права publications: его публикации сняты"));
            } else {
                let silent = left.iter().any(|u| !matches!(u.why, GuestError::Rejected(_)));
                log::warn(format_args!("модуль {m} не установлен или без права publications, его публикации не сняты: {}", escape(&unremoved(left).message)));
                // Роутер молчит: каждый следующий модуль ждал бы под замком столько же.
                if silent {
                    break;
                }
            }
        }
    }

    pub(super) async fn see(&self) -> Seen {
        let read = async {
            let (records, ssl) = self.ndms.proxy_records().await?;
            Ok::<_, RciError>(Router { dns: self.ndms.keendns().await?, ssl, records })
        };
        read.await.map_err(|e| e.to_string())
    }

    /// Полное сведение (B6): нужные имена (`Published::wanted`), затем записи без владельцев.
    pub(super) async fn converge(&self, st: &mut States) {
        let seen = self.see().await;
        if !self.settle(st, None, seen).await {
            return;
        }
        let d = self.store.get();
        let left = self.withdraw(st, None, |n| !d.publications.wants(n)).await;
        if !left.is_empty() {
            log::warn(format_args!("записи публикаций без владельцев не сняты: {}", escape(&unremoved(left).message)));
        }
    }

    /// Свести нужные имена; `Some` — одно это. `false` — роутер молчит.
    pub(super) async fn settle(&self, st: &mut States, of: Option<&Label>, mut seen: Seen) -> bool {
        let d = self.store.get();
        let (mut next, mut todo) = (st.clone(), Vec::new());
        for name in d.publications.wanted().filter(|n| of.is_none_or(|o| o == *n)) {
            let was = st.get(name);
            let now = match &seen {
                Ok(r) => {
                    let now = r.aim(name, d.publications.owned.contains(name));
                    if now.why.is_none() && !r.stands(name, self.target(name)) {
                        todo.push(name.clone());
                    }
                    now
                }
                // Запись, которую видели, от ошибки чтения не пропала.
                Err(_) if was.is_some_and(|w| w.why.is_none()) => continue,
                Err(e) => Now::new(was.and_then(|w| w.fqdn.clone()), (PublicationReason::Router, e.as_str())),
            };
            next.insert(name.clone(), now);
        }
        // Адрес занимается до команд: запись на закрытый порт дала бы посетителям 502. Панель — мимо входа.
        if let Err(e) = self.ingress.set(self.table(&next)) {
            let p = &d.publications;
            next.iter_mut().filter(|(n, now)| now.why.is_none() && !p.is_panel(n)).for_each(|(_, now)| now.why = Some(ErrorBody::new(PublicationReason::IngressBusy, e.clone())));
            todo.retain(|n| p.is_panel(n));
        }
        // Отказ роутера в журнале уже есть (`warn_rejected`).
        let mut told = BTreeSet::new();
        for name in todo {
            let owned = d.publications.owned.contains(&name);
            let mut now = match &seen {
                // Перечитано после чужой неудачи: имя мог занять человек.
                Ok(r) => r.aim(&name, owned),
                // Роутер замолчал — остальным именам команд нет.
                Err(e) => Now::new(next[&name].fqdn.clone(), (PublicationReason::Router, e.as_str())),
            };
            if now.why.is_none() && let Err(e) = self.put(&name).await {
                now.why = match e {
                    Put::File(e) => Some(ErrorBody::new(PublicationReason::SaveFailed, e)),
                    Put::Ndms(e) => {
                        let why = ErrorBody::new(PublicationReason::Router, e.to_string());
                        if matches!(e, WriteError::Status { .. }) {
                            told.insert(name.clone());
                        }
                        seen = self.see().await;
                        let gone = seen.as_ref().is_ok_and(|r| r.record(&name).is_none());
                        let ours = match guest_write(e) {
                            // Команда не ушла: наша запись — только прежняя.
                            GuestError::Unavailable(_) => owned && !gone,
                            // Отказ бывает и по одному полю, а запись при этом заводится (стенд 26.12).
                            GuestError::Rejected(_) => !gone,
                            // Ответа нет: запись могла лечь.
                            _ => true,
                        };
                        // Имя не наше: запись, которую под ним заведёт человек, не трогаем.
                        if !ours {
                            let n = name.clone();
                            let disown = move |p: &mut Published| {
                                p.owned.remove(&n);
                            };
                            if let Err(e) = self.save(disown).await {
                                log::warn(format_args!("публикация {name}: {}", escape(&e)));
                            }
                        }
                        let stands = ours && seen.as_ref().is_ok_and(|r| r.stands(&name, self.target(&name)));
                        (!stands).then_some(why)
                    }
                };
            }
            next.insert(name, now);
        }
        self.tell(st, &next, &told);
        *st = next;
        self.serve(st);
        self.patch_nginx(st).await;
        seen.is_ok()
    }

    /// Имя — в `owned` раньше команды: запись, о которой ядро забыло, осталась бы ничьей.
    pub(super) async fn put(&self, name: &Label) -> Result<(), Put> {
        let n = name.clone();
        let own = |p: &mut Published| {
            p.owned.insert(n);
        };
        // Панель узнает об имени со сменой его состояния.
        self.save(own).await.map_err(Put::File)?;
        self.ndms.proxy_publish(name, self.target(name)).await.map_err(Put::Ndms)
    }

    /// Отозвать заявки `of` (`None` — всех) на именах `which`. Имя остаётся без владельцев — сначала снимается
    /// запись, потом заявка и имя в `owned` одной записью файла: роутер отказал — заявка на месте. Отказ по
    /// одному имени остальных не держит; нет ответа или связи — дальше не идём.
    pub(super) async fn withdraw(&self, st: &mut States, of: Option<&ModuleName>, which: impl Fn(&Label) -> bool) -> Vec<Unremoved> {
        let d = self.store.get();
        let p = &d.publications;
        let owners = |n: &Label| p.claims.get(n).into_iter().flat_map(BTreeMap::keys);
        // Имя без владельцев — не модуля: его снимают только «всех».
        let ours = |n: &Label| which(n) && of.is_none_or(|o| owners(n).any(|m| m == o));
        let (mut gone, mut left) = (BTreeSet::new(), Vec::new());
        for name in p.wanted().chain(&p.owned).filter(|n| ours(n)).collect::<BTreeSet<_>>() {
            let last = of.is_none_or(|o| owners(name).all(|m| m == o));
            if last
                && p.owned.contains(name)
                && let Err(e) = self.ndms.proxy_unpublish(name).await
            {
                let why = guest_write(e);
                let refused = matches!(why, GuestError::Rejected(_));
                left.push(Unremoved { id: Some(format!("публикация {name}")), why });
                if refused {
                    continue;
                }
                break;
            }
            gone.insert(name.clone());
        }
        let (of, changed) = (of.cloned(), !gone.is_empty());
        let wrote = self.write(move |p| {
            drop_claims(p, of.as_ref(), |n| gone.contains(n));
            p.panel.take_if(|n| gone.contains(n));
            p.owned.retain(|n| !gone.contains(n) || p.claims.contains_key(n));
        });
        match wrote.await {
            Ok(()) => {
                self.serve(st);
                if changed {
                    self.patch_nginx(st).await;
                }
            }
            Err(e) => left.push(Unremoved { id: None, why: GuestError::Internal(e) }),
        }
        left
    }
}

/// Отказ `put`: имя не записано — команды не было.
pub(super) enum Put {
    File(String),
    Ndms(WriteError),
}
