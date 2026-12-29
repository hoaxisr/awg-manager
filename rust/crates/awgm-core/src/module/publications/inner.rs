//! Снятие, просмотр роутера, nginx, уведомления и запись `core.json`.

use super::*;

impl Inner {
    pub(super) async fn unpublish(&self, name: Label) -> Result<bool, Refusal> {
        let mut st = self.st.lock().await;
        let d = self.store.get();
        let owners = d.publications.claims.get(&name);
        if !d.publications.wants(&name) && !d.publications.owned.contains(&name) {
            return Ok(false);
        }
        refused_by(self.withdraw(&mut st, None, |n| *n == name).await)?;
        self.notify(&name, owners.into_iter().flat_map(BTreeMap::keys), PublicationState::Removed);
        Ok(true)
    }

    /// Состояние по чтению, без правок: «применено» — запись на месте и вход имя обслуживает.
    pub(super) fn look(&self, name: &Label, st: &States, seen: &Seen) -> Now {
        let was = st.get(name).cloned().unwrap_or_else(|| Now::new(None, UNCHECKED));
        // Вход такое имя не обслуживает (`table`).
        if self.store.get().publications.claims.get(name).is_some_and(|c| c.keys().all(|m| self.barred(m))) {
            return Now::new(was.fqdn, NO_RIGHT);
        }
        let Ok(r) = seen else { return was };
        let now = r.aim(name, self.store.get().publications.owned.contains(name));
        if now.why.is_some() {
            return now;
        }
        let why = match was.why {
            // Имя KeenDNS сменили: новое вход узнает при сведении.
            None if was.fqdn != now.fqdn => UNCHECKED.into(),
            None if r.stands(name, self.target(name)) => return now,
            None => DRIFTED.into(),
            // Прежняя причина ушла, но сведения после неё не было.
            Some(w) if w.is(PublicationReason::NoKeendns) || w.is(PublicationReason::Foreign) => UNCHECKED.into(),
            Some(w) => w,
        };
        Now { fqdn: now.fqdn, why: Some(why) }
    }

    /// Пути применённых имён. Модулю без права вход не служит, даже если роутер не дал снять его заявку.
    pub(super) fn table(&self, st: &States) -> Table {
        let d = self.store.get();
        let hop = |m: &ModuleName, r: &Route| {
            let dest = match &r.target {
                Target::Unix(sock) => Dest::Unix(self.modules.run_dir(m)?.join(sock)),
                Target::Port(n) => Dest::Port(*n),
            };
            Some(Hop { prefix: r.path_prefix.to_string(), owner: m.clone(), dest })
        };
        let served = st.iter().filter(|(_, now)| now.why.is_none()).filter_map(|(name, now)| {
            let claims = d.publications.claims.get(name)?.iter().filter(|(m, _)| !self.barred(m));
            let hops = claims.flat_map(|(m, routes)| routes.iter().filter_map(move |r| hop(m, r)));
            Some((now.fqdn.as_ref()?.to_ascii_lowercase(), hops.collect()))
        });
        Table(served.collect())
    }

    /// Таблица входа — по нынешним заявкам и состояниям; состояния имён без заявок забываются.
    pub(super) fn serve(&self, st: &mut States) {
        let d = self.store.get();
        st.retain(|n, _| d.publications.wants(n));
        if let Err(e) = self.ingress.set(self.table(st)) {
            log::warn(format_args!("публикации: {e}"));
        }
    }

    /// Правка nginx — по заявкам, а не по состояниям. Отказ состояний не меняет: он в причине имён с долгими
    /// закачками, событием их владельцам и строкой `W` на смену.
    pub(super) async fn patch_nginx(&self, st: &States) {
        let d = self.store.get();
        let claims = d.publications.claims.values().flatten().filter(|(m, _)| !self.barred(m));
        let want = long(claims.flat_map(|(_, routes)| routes));
        let failed = self.nginx.sync(want).await.err();
        let mut was = crate::module::lock(&self.unpatched);
        if *was != failed {
            if let Some(e) = &failed {
                log::warn(format_args!("долгие закачки не действуют: {}", escape(e)));
            }
            *was = failed;
            for (name, claims) in d.publications.claims.iter().filter(|(n, _)| st.get(n).is_some_and(|now| now.why.is_none())) {
                self.notify(name, claims.iter().filter(|(_, routes)| long(*routes)).map(|(m, _)| m), PublicationState::Applied);
            }
            self.invalidate();
        }
    }

    /// Причина у применённого имени с путями `routes`.
    pub(super) fn unpatched<'a>(&self, routes: impl IntoIterator<Item = &'a Route>) -> Option<ErrorBody> {
        let why = if long(routes) { crate::module::lock(&self.unpatched).clone() } else { None };
        why.map(|e| ErrorBody::new(PublicationReason::LongUploads, e))
    }

    pub(super) fn view(&self, name: &Label, now: &Now, routes: Vec<Route>) -> PublicationView {
        let mut v = view(name, now, routes);
        v.reason = v.reason.or_else(|| self.unpatched(&v.routes));
        v
    }

    /// Смены состояния — в журнал, владельцам и панели; `told` — отказ в журнале уже есть.
    pub(super) fn tell(&self, was: &States, next: &States, told: &BTreeSet<Label>) {
        let d = self.store.get();
        let mut changed = false;
        for (name, now) in next.iter().filter(|(n, now)| was.get(n) != Some(now)) {
            changed = true;
            if let Some(why) = &now.why {
                let why = if told.contains(name) { "роутер отказал" } else { &why.message };
                log::warn(format_args!("публикация {name} не действует: {}", escape(why)));
            }
            self.notify(name, d.publications.claims.get(name).into_iter().flat_map(BTreeMap::keys), now.state());
        }
        if changed {
            self.invalidate();
        }
    }

    fn notify<'a>(&self, name: &Label, owners: impl Iterator<Item = &'a ModuleName>, state: PublicationState) {
        for m in owners {
            self.bus.publish(Event::Module { to: m.clone(), event: CoreEvent::PublicationChanged { name: name.clone(), state } });
        }
    }

    pub(super) fn invalidate(&self) {
        self.bus.publish(Event::Invalidated { resource: Resource::Publications.into(), reason: "changed".to_owned() });
    }

    /// `true` — файл изменился.
    pub(super) async fn save(&self, f: impl FnOnce(&mut Published) + Send + 'static) -> Result<bool, String> {
        let r = self.store.update(move |c| {
            f(&mut c.publications);
            Ok::<(), std::convert::Infallible>(())
        });
        Ok(r.await.map_err(|e| format!("core.json: {e}"))? == Changed::Written)
    }

    pub(super) async fn write(&self, f: impl FnOnce(&mut Published) + Send + 'static) -> Result<(), String> {
        if self.save(f).await? {
            self.invalidate();
        }
        Ok(())
    }
}
