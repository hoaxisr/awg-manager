//! Перевод записи с kernel на nativewg (B52): та же запись — id, настройки, создатель, намерение, — другой вид.

use super::edit::{record, record_mut};
use super::validate::{check, check_parent};
use super::*;
use crate::ndms::firmware::Release;
use crate::tunnel::conf;

/// Запись `id`, какой её сделает перевод; из поставленного на роутере остаются только удержания в политиках.
/// Отказ — `NoConvert`: почему перевести нельзя.
pub(in crate::tunnel) fn converted(r: &Records, id: &TunnelId, release: Option<&Release>) -> Result<Tunnel, RecordError> {
    let no = |m: String| Err(RecordError::NoConvert(m));
    let mut t = record(r, id)?.clone();
    if t.backend == Backend::NativeWg {
        return no("туннель уже работает средствами Keenetic".to_owned());
    }
    if !release.is_some_and(Release::supports_nativewg) {
        return no(conf::NEEDS_ASC3.to_owned());
    }
    if let WanRef::Tunnel(p) = &t.wan
        && let Some(p) = r.get(p).filter(|p| p.backend == Backend::Kernel)
    {
        return no(format!("туннель идёт через «{}», а тот работает через модуль ядра: сначала переведите его", p.name));
    }
    t.backend = Backend::NativeWg;
    t.default_route = false;
    t.owned = Owned { holds: t.owned.holds, ..Owned::default() };
    check(&t).and_then(|()| check_parent(r, id, &t)).and_then(|()| conf::check_values(&t).map_err(RecordError::Invalid)).map_err(|e| match e {
        RecordError::Invalid(m) => RecordError::NoConvert(m),
        e => e,
    })?;
    Ok(t)
}

/// Перевести запись: на роутере её держит `l`, заведённый по записи `put`. Пока его заводили, её могли сменить —
/// тогда правка ждёт, как любая другая; негодной для перевода она стать тоже могла.
pub(in crate::tunnel) fn convert(d: &mut CoreData, id: &TunnelId, l: Link, put: Working, release: Option<&Release>) -> Result<(), RecordError> {
    let mut t = converted(&d.tunnels, id, release)?;
    t.owned.link = Some(l);
    *record_mut(d, id)? = t;
    set_working(d, id, Some(put))
}
