//! Сведение записей с резервной копией по ID (backup B13): что удалить и как привести остальное. Обе функции
//! работают и на копии снимка (проверка), и в мутаторе хранилища; при отказе запись не годна.

use std::borrow::Cow;

use awgm_proto::backup::Named;

use super::*;
use crate::tunnel::conf;

type Want = BTreeMap<TunnelId, TunnelBackup>;

/// Сделанное `merge` — для событий задачам.
#[derive(Default)]
pub struct Merged {
    /// ID и включён ли.
    pub created: Vec<(TunnelId, bool)>,
    /// ID и прежняя запись.
    pub edited: Vec<(TunnelId, Tunnel)>,
    pub toggled: Vec<(TunnelId, bool)>,
}

/// Удалить туннели не из архива и те, кого правка к архивному не приводит; возврат — дети раньше родителей. Остаётся ребёнок удаляемого — `HasChildren`.
// ponytail: и тот, кого архив уводит к другому родителю: сначала его уводит человек.
pub fn doom(d: &mut CoreData, want: &Want) -> Result<Vec<Named>, RecordError> {
    let stays = |id: &TunnelId, t: &Tunnel, w: &TunnelBackup| editable(t, &kept(t, w)) && (t.backend == w.backend || native(&d.tunnels, want, id, d.tunnels.len()));
    let gone = d.tunnels.iter().filter(|(id, t)| !want.get(*id).is_some_and(|w| stays(id, t, w)));
    let gone: Vec<_> = gone.map(|(id, t)| Named { id: id.clone(), name: t.name.clone() }).collect();
    let mut done = Vec::with_capacity(gone.len());
    passes(gone, |x| {
        remove(d, &x.id)?;
        done.push(x.clone());
        Ok(())
    })?;
    Ok(done)
}

/// Копия снята до перевода туннеля на средства Keenetic (B52): он остаётся на них, остальное — из копии.
fn kept<'a>(t: &Tunnel, w: &'a TunnelBackup) -> Cow<'a, TunnelBackup> {
    if (t.backend, w.backend) != (Backend::NativeWg, Backend::Kernel) {
        return Cow::Borrowed(w);
    }
    Cow::Owned(TunnelBackup { backend: Backend::NativeWg, default_route: false, ..w.clone() })
}

/// Будет ли `id` после сведения работать средствами Keenetic — вместе с тем, через кого он идёт по копии: родителя на
/// модуле ядра прошивка не примет. `left` — от цикла в испорченной копии.
fn native(r: &Records, want: &Want, id: &TunnelId, left: usize) -> bool {
    let Some(w) = want.get(id).filter(|_| left > 0) else { return false };
    let now = r.get(id).is_some_and(|t| t.backend == Backend::NativeWg && editable(t, &kept(t, w)));
    let parent = if let WanRef::Tunnel(p) = &w.wan { native(r, want, p, left - 1) } else { true };
    (now || w.backend == Backend::NativeWg) && parent
}

/// Правка меняет всё, кроме бэкенда и создателя, а порт реле не снимает (B40).
fn editable(t: &Tunnel, w: &TunnelBackup) -> bool {
    t.backend == w.backend && t.created_by == w.created_by && (t.relay_port.is_none() || w.relay_port.is_some())
}

/// Привести записи к архиву; лишних (`doom`) уже нет. Время создания остаётся своим, равная запись не трогается.
// ponytail: включённые родитель и ребёнок местами не меняются (`Cycle`): прежний путь держит `working`.
pub fn merge(d: &mut CoreData, want: &Want) -> Result<Merged, RecordError> {
    let mut m = Merged::default();
    passes(want.iter().collect(), |(id, w)| step(d, id, w, &mut m).map_err(|e| named(&w.name, e)))?;
    for (id, w) in want {
        let t = edit::record(&d.tunnels, id)?;
        // Значения мутаторы приводят к своему виду: адреса сетей, пробелы вокруг названия. Созданный модулем принятым
        // не бывает (`adopt`).
        if w.created_by.is_some() && w.adopted_by.is_some() || !same(t, &kept(t, w)) {
            return Err(named(&w.name, RecordError::Invalid("запись в копии изменена вручную".to_owned())));
        }
    }
    for id in m.created.iter().map(|(id, _)| id).chain(m.edited.iter().map(|(id, _)| id)) {
        let t = edit::record(&d.tunnels, id)?;
        conf::check_values(t).map_err(|e| named(&t.name, RecordError::Invalid(e)))?;
    }
    Ok(m)
}

fn step(d: &mut CoreData, id: &TunnelId, w: &TunnelBackup, m: &mut Merged) -> Result<(), RecordError> {
    let Some(old) = d.tunnels.get(id).cloned() else {
        // Создателя ставим сами: `create` не пустит туннель модуля через туннель пользователя, а такой получается
        // правкой в панели. Модуль может быть и не установлен (решение В3).
        create(d, id.clone(), w.clone().into(), None, w.created_at)?;
        if let Some(t) = d.tunnels.0.get_mut(id) {
            t.created_by.clone_from(&w.created_by);
            t.adopted_by.clone_from(&w.adopted_by);
        }
        m.created.push((id.clone(), w.enabled));
        return Ok(());
    };
    let w = &*kept(&old, w);
    // Правка их не меняет, и задаче туннеля они безразличны.
    if !same(&old, &TunnelBackup { enabled: old.enabled, adopted_by: old.adopted_by.clone(), ..w.clone() }) {
        edit(d, id, w.clone().into(), None)?;
        m.edited.push((id.clone(), old.clone()));
    }
    if old.enabled != w.enabled {
        set_enabled(d, id, w.enabled)?;
        m.toggled.push((id.clone(), w.enabled));
    }
    edit::record_mut(d, id)?.adopted_by.clone_from(&w.adopted_by);
    Ok(())
}

fn same(t: &Tunnel, w: &TunnelBackup) -> bool {
    t.backup() == TunnelBackup { created_at: t.created_at, ..w.clone() }
}

/// Отказ о значении записи не называет, чьё оно; значений в тексте нет (`validate::check`).
fn named(name: &str, e: RecordError) -> RecordError {
    match e {
        RecordError::Invalid(what) => RecordError::Invalid(format!("туннель «{}»: {what}", escape(name))),
        e => e,
    }
}

/// Проходы по несделанным, пока есть успех: порядок задают связи родителей. Застряли — отказ первого, лучше не
/// `UnknownParent`: родителя может не быть как раз из-за своего отказа.
fn passes<T>(mut left: Vec<T>, mut step: impl FnMut(&T) -> Result<(), RecordError>) -> Result<(), RecordError> {
    loop {
        let before = left.len();
        let mut failed: Option<RecordError> = None;
        left.retain(|x| {
            let r = step(x);
            let stuck = r.is_err();
            if let Err(e) = r
                && failed.as_ref().is_none_or(|f| matches!(f, RecordError::UnknownParent(_)))
            {
                failed = Some(e);
            }
            stuck
        });
        match failed {
            None => return Ok(()),
            Some(e) if left.len() == before => return Err(e),
            Some(_) => {}
        }
    }
}

impl From<TunnelBackup> for TunnelCreate {
    fn from(w: TunnelBackup) -> TunnelCreate {
        let TunnelBackup { name, enabled, backend, default_route, wan, interface, peer, relay_port, check, created_at: _, created_by: _, adopted_by: _ } = w;
        TunnelCreate { name, enabled, backend, default_route, wan, interface, peer, relay_port, check: Some(all(check)) }
    }
}

/// Правка всеми полями: нет ключа PSK — снять.
impl From<TunnelBackup> for TunnelEdit {
    fn from(w: TunnelBackup) -> TunnelEdit {
        let TunnelBackup { name, enabled: _, backend: _, default_route, wan, interface, peer, relay_port, check, created_at: _, created_by: _, adopted_by: _ } = w;
        let AwgInterface { private_key, addresses, mtu, dns, awg } = interface;
        let AwgPeer { public_key, preshared_key, endpoint, allowed_ips, persistent_keepalive } = peer;
        TunnelEdit {
            name: Some(name),
            default_route: Some(default_route),
            wan: Some(wan),
            interface: Some(InterfaceEdit { private_key: Some(private_key), addresses, mtu, dns, awg }),
            peer: Some(PeerEdit { public_key, preshared_key: Some(preshared_key.unwrap_or_default()), endpoint, allowed_ips, persistent_keepalive }),
            relay_port,
            check: Some(all(check)),
        }
    }
}

fn all(c: CheckSettings) -> CheckEdit {
    let CheckSettings { enabled, method, target, interval_sec, fail_threshold, exclude_colos, hold, max_latency_ms } = c;
    CheckEdit {
        enabled: Some(enabled),
        method: Some(method),
        target: Some(target),
        interval_sec: Some(interval_sec),
        fail_threshold: Some(fail_threshold),
        exclude_colos: Some(exclude_colos),
        hold: Some(hold),
        max_latency_ms: Some(max_latency_ms),
    }
}
