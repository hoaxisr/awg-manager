//! Приведение строк списков доступа роутера к заявкам.

use serde_json::json;

use super::*;

impl Inner {
    pub(super) async fn claim(&self, name: ModuleName, key: PortKey) -> Result<PortView, Refusal> {
        let mut st = self.st.lock().await;
        let was = self.store.get().ports.get(&key).cloned();
        if let Some(c) = was.as_ref().filter(|c| c.module != name) {
            return Err(Refusal::Held(c.module.clone()));
        }
        let c = match was {
            Some(c) => c,
            // До роутера: строка без заявки осталась бы ничьей.
            None => {
                if self.foreign(key, &name).await.map_err(Refusal::Internal)? {
                    return Err(Refusal::Listening);
                }
                let c = PortClaim { module: name, on: BTreeSet::new(), closed: BTreeSet::new(), off: false };
                let new = c.clone();
                self.write(move |p| drop(p.insert(key, new))).await.map_err(Refusal::Internal)?;
                c
            }
        };
        let mut seen = self.see(Act::Again).await;
        self.settle(key, &c, &mut seen, Act::Again, &mut st).await;
        Ok(view(key, st.get(&key)))
    }

    /// Модуля нет или он без права `ports`. Манифест не прочитан — право могло быть.
    pub(super) fn barred(&self, m: &ModuleName) -> bool {
        let man = self.modules.manifest(m.as_str());
        !self.modules.has(m) || man.is_some_and(|x| Granted::<grant::Ports>::from_manifest(&x).is_none())
    }

    async fn foreign(&self, key: PortKey, name: &ModuleName) -> Result<bool, String> {
        let (proc, group) = (self.proc.clone(), self.modules.pid(name.as_str()));
        let r = tokio::task::spawn_blocking(move || listen::foreign_listener(&proc, key.proto, key.port, group)).await;
        r.unwrap_or_else(|e| Err(e.into())).map_err(|e| format!("кто слушает порт {key}: {e}"))
    }

    /// Строки, затем заявка: роутер отказал — заявка остаётся, и снятие можно повторить.
    pub(super) async fn withdraw(&self, st: &mut States, name: &ModuleName, which: impl Fn(PortKey) -> bool) -> Result<(), Refusal> {
        let keys: Vec<PortKey> = self.store.get().ports.iter().filter(|(k, c)| c.module == *name && which(**k)).map(|(k, _)| *k).collect();
        if keys.is_empty() {
            return Ok(());
        }
        let lines = self.ndms.acl_lines().await.map_err(|e| Refusal::Ndms(guest_rci(e)))?;
        for key in keys {
            self.take_down(name, key, &rule(name, key), lines.iter()).await.map_err(|e| Refusal::Ndms(guest_write(e)))?;
            self.write(move |p| drop(p.remove(&key))).await.map_err(Refusal::Internal)?;
            st.remove(&key);
        }
        Ok(())
    }

    /// Строки — по метке, есть на них заявка или нет; заявка уходит, когда её строк не осталось.
    /// Отказ по одной строке остальные не держит; нет ответа или связи — дальше не идём. Строки доступа принятых
    /// серверов остаются, пока ядро их помнит: «с сохранением настроек» сервер работает как работал.
    pub(super) async fn purge(&self, st: &mut States, of: Option<&ModuleName>) -> Result<(), Vec<Unremoved>> {
        let mine = |m: &ModuleName| of.is_none_or(|n| n == m);
        let lines = self.ndms.acl_lines().await.map_err(|e| vec![Unremoved { id: None, why: guest_rci(e) }])?;
        let adopted = self.ndms.adopted_now().await.map_err(|e| vec![Unremoved { id: None, why: guest_rci(e) }])?;
        let kept = |m: &ModuleName, own: &OwnId| adopted.iter().any(|(by, id)| by == m && acl_on(own, id));
        let ours: Vec<_> = lines.iter().filter_map(|l| owner_of(l.1.description()).filter(|(m, own)| mine(m) && !kept(m, own)).map(|(m, own)| (l, m, own))).collect();
        let (mut left, mut stay) = (Vec::new(), BTreeSet::new());
        let mut it = ours.iter();
        for (l, m, own) in it.by_ref() {
            let key = port_of(own);
            let r = match (key, &l.1) {
                (Some(k), _) => self.take_down(m, k, &rule(m, k), std::iter::once(*l)).await,
                (None, Line::Known(r)) if acl_edited(own, r) => {
                    log::warn(format_args!("модуль {m}: {EDITED}, строка в списке {} оставлена", l.0));
                    Ok(())
                }
                (None, Line::Known(r)) => self.ndms.acl_remove(m, &l.0, r).await.map(drop),
                (None, Line::Other { .. }) => {
                    log::warn(format_args!("модуль {m}: {EDITED}, строка в списке {} оставлена", l.0));
                    Ok(())
                }
            };
            if let Err(why) = r.map_err(guest_write) {
                let rejected = matches!(why, GuestError::Rejected(_));
                left.push(Unremoved { id: Some(format!("список {}, {own}", l.0)), why });
                stay.extend(key);
                if !rejected {
                    break;
                }
            }
        }
        stay.extend(it.filter_map(|(_, _, own)| port_of(own)));
        let gone: BTreeSet<PortKey> = self.store.get().ports.iter().filter(|(k, c)| mine(&c.module) && !stay.contains(k)).map(|(k, _)| *k).collect();
        st.retain(|k, _| !gone.contains(k));
        if let Err(e) = self.write(move |p| p.retain(|k, _| !gone.contains(k))).await {
            left.push(Unremoved { id: None, why: GuestError::Internal(e) });
        }
        if left.is_empty() { Ok(()) } else { Err(left) }
    }

    pub(super) async fn close(&self, key: PortKey) -> Result<(), Refusal> {
        let mut st = self.st.lock().await;
        let Some(mut c) = self.store.get().ports.get(&key).cloned() else { return Ok(()) };
        if self.barred(&c.module) {
            return self.withdraw(&mut st, &c.module, |k| k == key).await;
        }
        let lines = self.ndms.acl_lines().await.map_err(|e| Refusal::Ndms(guest_rci(e)))?;
        self.take_down(&c.module, key, &rule(&c.module, key), lines.iter()).await.map_err(|e| Refusal::Ndms(guest_write(e)))?;
        // Строки сняли мы: после `PUT` их отсутствие — не дело рук человека.
        c.off = true;
        c.on.clear();
        let new = c.clone();
        self.write(move |p| drop(p.insert(key, new))).await.map_err(Refusal::Internal)?;
        let mut seen = Seen { wans: Wans::default(), lists: None };
        self.settle(key, &c, &mut seen, Act::Look, &mut st).await;
        Ok(())
    }

    /// Снять строку `r` из списков, где среди `lines` есть её метка. Изменённая человеком — уже его:
    /// остаётся.
    async fn take_down<'a>(&self, name: &ModuleName, key: PortKey, r: &Rule, lines: impl Iterator<Item = &'a (String, Line)>) -> Result<(), WriteError> {
        for acl in lines.filter(|(_, l)| owned(l, r)).map(|(acl, _)| acl).collect::<BTreeSet<_>>() {
            if self.ndms.acl_remove(name, acl, r).await? == Taken::Edited {
                log::warn(format_args!("модуль {name}: порт {key}: {EDITED}, строка в списке {acl} оставлена"));
            }
        }
        Ok(())
    }

    pub(super) async fn settle_all(&self, act: Act, of: Option<&ModuleName>, st: &mut States) {
        // Для модуля, которого нет, порт не открывается: заявку снимет `forget_barred`.
        let ours = |c: &PortClaim| of.is_none_or(|m| *m == c.module) && (act == Act::Look || !self.barred(&c.module));
        let claims: Vec<(PortKey, PortClaim)> = self.store.get().ports.iter().filter(|(_, c)| ours(c)).map(|(k, c)| (*k, c.clone())).collect();
        if claims.is_empty() {
            return;
        }
        let mut seen = self.see(act).await;
        for (key, c) in &claims {
            self.settle(*key, c, &mut seen, act, st).await;
        }
    }

    async fn see(&self, act: Act) -> Seen {
        let wans = self.wans.borrow().clone();
        let mut lists = if wans.all.is_empty() { None } else { Some(self.ndms.acl_lists().await.map_err(|e| e.to_string())) };
        if act != Act::Look
            && let Some(Ok(l)) = &mut lists
        {
            self.sweep(&mut l.lines, false).await;
        }
        Seen { wans, lists }
    }

    /// Строки портов, которых нет в заявках их модуля или которые закрыл человек в панели: роутер мог
    /// вернуть прежние настройки (питание пропало до их сохранения, восстановили копию). Снятое уходит и
    /// из `lines`. О правленых человеком пишет, только если `tell`: стоять они могут всегда. `false` — роутер
    /// перестал отвечать.
    pub(super) async fn sweep(&self, lines: &mut Vec<(String, Line)>, tell: bool) -> bool {
        let claims = self.store.get();
        let mut silent = false;
        for line in std::mem::take(lines) {
            let stray = owner_of(line.1.description())
                .and_then(|(m, own)| Some((m, port_of(&own)?)))
                .filter(|(m, k)| claims.ports.get(k).is_none_or(|c| c.module != *m || c.off));
            let gone = match stray {
                Some((m, key)) if !silent => {
                    let r = rule(&m, key);
                    if matches!(&line.1, Line::Known(x) if x.same(&r)) {
                        let res = self.take_down(&m, key, &r, std::iter::once(&line)).await;
                        // Нет ответа или связи — дальше не идём, остальное снимет следующий повод.
                        silent = res.as_ref().is_err_and(|e| !refused(e));
                        let how = match &res {
                            Ok(()) => "снято".to_owned(),
                            Err(e) if refused(e) => "не снято".to_owned(),
                            Err(e) => format!("не снято: {e}"),
                        };
                        log::warn(format_args!("модуль {m}: порт {key}: лишнее правило в списке {} {how}", line.0));
                        res.is_ok()
                    } else {
                        if tell {
                            log::warn(format_args!("модуль {m}: порт {key}: {EDITED}, строка в списке {} оставлена", line.0));
                        }
                        false
                    }
                }
                _ => false,
            };
            if !gone {
                lines.push(line);
            }
        }
        !silent
    }

    /// Одна заявка: строки, запись о них, состояние. На шину — только смена; равную запись хранилище в
    /// файл не пишет.
    pub(super) async fn settle(&self, key: PortKey, c: &PortClaim, seen: &mut Seen, act: Act, st: &mut States) {
        let Step { claim: n, now, told } = self.step(key, c, seen, act, st.get(&key)).await;
        let m = &c.module;
        for wan in n.closed.difference(&c.closed) {
            log::warn(format_args!("модуль {m}: порт {key}: {wan}: правило удалили или изменили в роутере, вернёт только повторный запрос"));
        }
        if let Err(e) = self.write(move |p| drop(p.insert(key, n))).await {
            log::warn(format_args!("модуль {m}: порт {key}: {e}"));
        }
        let Some(now) = now else { return };
        if st.get(&key).unwrap_or(&Now::unknown()) == &now {
            st.insert(key, now);
            return;
        }
        let whole = match now.state {
            PortState::NotApplied => now.reason.as_ref().is_some_and(|r| r.is(PortReason::NoWan)),
            PortState::Applied => now.reason.is_none(),
            PortState::Removed => true,
        };
        if !whole {
            let why = now.reason.as_ref().filter(|_| !told).map_or("роутер отказал", |r| &r.message);
            let what = if now.state == PortState::Applied { "открыт не везде" } else { "не открыт" };
            log::warn(format_args!("модуль {m}: порт {key} {what}: {why}"));
        }
        self.bus.publish(Event::Module { to: m.clone(), event: CoreEvent::PortChanged { proto: key.proto, port: key.port, state: now.state } });
        st.insert(key, now);
    }

    async fn step(&self, key: PortKey, c: &PortClaim, seen: &mut Seen, act: Act, was: Option<&Now>) -> Step {
        let mut n = c.clone();
        let end = |claim, now| Step { claim, now, told: false };
        let shut = |why: ErrorBody| Some(Now::new(PortState::NotApplied, why));
        if act == Act::Again {
            // Не выйдет сейчас — поставит следующий повод: вернуть уже попросили.
            n.off = false;
            n.closed.clear();
        }
        // И при таком же правиле человека: модулю закрывают вход, а не строку.
        if n.off {
            return end(n, Some(Now::new(PortState::Removed, CLOSED)));
        }
        let open = Now { state: PortState::Applied, reason: None };
        let lists = match &mut seen.lists {
            // Без WAN стоящая строка остаётся: порт откроется вместе с ним.
            None => {
                let now = match (n.on.is_empty(), n.closed.is_empty()) {
                    (false, _) => open,
                    (true, false) => Now::new(PortState::Removed, GONE),
                    (true, true) => Now::unknown(),
                };
                return end(n, Some(now));
            }
            // Строки там, где их видели, от ошибки чтения не пропали.
            Some(Err(e)) => {
                let keep = act == Act::Look || was.is_some() && seen.wans.all.is_subset(&n.on);
                if act == Act::Again {
                    // Удаления могли не заметить: пропавшую строку вернуть уже попросили.
                    n.on.clear();
                }
                return end(n, if keep { None } else { shut((PortReason::Router, e.as_str()).into()) });
            }
            Some(Ok(l)) => l,
        };
        let r = rule(&c.module, key);
        if act != Act::Look {
            // Порт, может быть, слушает прежний процесс модуля, переживший ядро: его снимают, пока модуль в
            // `starting`. Рассудит повод `Running`. У ждущего (`waiting`) процесса уже нет.
            let early = self.modules.pid(c.module.as_str()).is_none() && self.modules.state(c.module.as_str()) == Some(ModuleState::Starting);
            match self.foreign(key, &c.module).await {
                Ok(false) => {}
                Ok(true) if early => return end(n, None),
                // Строка открыла бы наружу чужую службу.
                Ok(true) => {
                    match self.take_down(&c.module, key, &r, lists.lines.iter()).await {
                        Ok(()) => n.on.clear(),
                        Err(e) => log::warn(format_args!("модуль {}: порт {key}: {}, правило не снято{}", c.module, LISTENING.1, if refused(&e) { String::new() } else { format!(": {e}") })),
                    }
                    return end(n, shut(LISTENING.into()));
                }
                Err(e) => return end(n, shut(ErrorBody::new(PortReason::ListenerUnknown, e))),
            }
        }
        // WAN без строки: её убрали или изменили; не поставили — почему; `Look` её не ставит.
        let (mut lost, mut why, mut told, mut unset) = (BTreeMap::new(), None::<ErrorBody>, false, false);
        for wan in &seen.wans.all {
            let bound = match lists.bound_in(wan) {
                Ok(b) => b,
                Err(e) => {
                    if !n.on.contains(wan) {
                        why.get_or_insert(ErrorBody::new(PortReason::IfaceUnread, e).with_details(json!({ "wan": wan })));
                    }
                    continue;
                }
            };
            // В любом списке этого WAN: порядок привязок человек может сменить.
            let here = || lists.lines.iter().filter(|(acl, _)| bound.contains(acl)).map(|(_, l)| l);
            // Такое же правило человека тоже открывает порт (B7а); метки на нём нет — снимать не станем.
            let stands = here().any(|l| matches!(l, Line::Known(x) if x.same(&r)));
            let edited = here().any(|l| owned(l, &r));
            if stands {
                n.on.insert(wan.clone());
                n.closed.remove(wan);
            } else if edited || act != Act::Again && (n.on.contains(wan) || n.closed.contains(wan)) {
                n.on.remove(wan);
                n.closed.insert(wan.clone());
                lost.insert(wan, if edited { REWRITTEN } else { GONE });
            } else if act == Act::Look {
                unset = true;
            } else {
                let e = match self.ndms.acl_add(wan, &r, lists).await {
                    Ok(Added::NotOpen(e)) => e,
                    Ok(_) => {
                        n.on.insert(wan.clone());
                        continue;
                    }
                    Err(e) => {
                        told |= refused(&e);
                        ErrorBody::new(PortReason::Router, format!("{wan}: {e}"))
                    }
                };
                // Вернуть просили, а строки точно нет: поставит следующий повод.
                n.on.remove(wan);
                why.get_or_insert(e);
            }
        }
        let gone = match &seen.wans.now {
            Some(w) => lost.get(w),
            None => lost.values().next().filter(|_| n.on.is_empty()),
        };
        let at = |(wan, (code, e)): (&&String, &Why)| ErrorBody::new(*code, format!("{wan}: {e}")).with_details(json!({ "wan": wan }));
        let other = why.or_else(|| lost.first_key_value().map(at));
        // На текущем WAN порт открыт: беда на запасном — пояснение, модулю переключаться незачем.
        // Текущего нет — открыт, где строка стоит.
        let open_now = seen.wans.now.as_ref().map_or(!n.on.is_empty(), |w| n.on.contains(w));
        let now = match (gone, other) {
            (Some(e), _) => Some(Now::new(PortState::Removed, *e)),
            (None, other) if open_now && (other.is_some() || !unset) => Some(Now { reason: other, ..open }),
            (None, Some(e)) => shut(e),
            (None, None) if !unset => Some(open),
            // Прежнее «открыт» опровергнуто: строки нет нигде, а когда её убрали, не видели.
            (None, None) => was.filter(|w| w.state == PortState::Applied && n.on.is_empty()).map(|_| Now::new(PortState::NotApplied, UNCHECKED)),
        };
        Step { claim: n, now, told }
    }

    pub(super) async fn write(&self, f: impl FnOnce(&mut BTreeMap<PortKey, PortClaim>) + Send + 'static) -> Result<(), String> {
        let r = self.store.update(move |c| {
            f(&mut c.ports);
            Ok::<(), std::convert::Infallible>(())
        });
        if r.await.map_err(|e| format!("core.json: {e}"))? == Changed::Written {
            self.bus.publish(Event::Invalidated { resource: Resource::Ports.into(), reason: "changed".to_owned() });
        }
        Ok(())
    }
}
