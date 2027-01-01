//! `bin uninstall`: what the module changed outside its own directories is
//! undone before the core removes it (B57, `MODULES.md` §4). The module is
//! stopped then, and so is shoes. The right of the group is not given back
//! here: the removal of the module erases it (`MODULES.md` §2).

use std::collections::BTreeSet;
use std::path::Path;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::exit;
use awgm_proto::log;
use awgm_store::StoreHandle;

use crate::data::{self, Data, Model, Owned, RULE_CACHE_DIR};
use crate::dnsredirect::Netfilter;
use crate::{ntp, policy, rulelist, tun};

/// Exit code of a cleanup that left something behind.
pub(crate) const LEFT: u8 = 1;

/// Undoes what there is to undo and says what stays; the result is the exit
/// code. Repeating it, or running it after one that was cut short, is safe.
pub async fn uninstall(get: impl Fn(&str) -> Option<String>, netfilter: Netfilter) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => {
            log::error(e);
            return exit::CONFIG;
        }
    };
    // A data file that cannot be read names nothing. The label of the
    // interface and the default directory of the lists do without it.
    let store = data::open(env.data_file.clone())
        .map_err(log::warn)
        .ok();
    let recorded = store.is_some();
    let data = store
        .as_ref()
        .map_or_else(Data::default, |store| Data::clone(&store.get()));
    let core = Core::from_env(&env, "shoes".parse().expect("a valid module name"));

    // First: without shoes these rules leave every device without DNS.
    let rules = netfilter.clear_at_last().await.err();
    let hook = netfilter.unhook().err();
    let mut left = network(&core, &data.owned, store.as_ref()).await;
    let network_done = left.is_empty();
    left.extend(rules.map(|e| format!("the DNS rules stay: {e}")));
    left.extend(hook.map(|e| format!("the hook of the DNS rules stays: {e}")));
    if let Some(store) = &store
        && let Err(e) = ntp::remove(&core, store).await
    {
        left.push(format!("the time servers may stay: {e}"));
    }
    let data_dir = env.data_file.parent().unwrap_or(Path::new(""));
    left.extend(files(data_dir, &data.model));

    if network_done
        && (data.owned.tun.is_some() || !data.owned.routes.is_empty())
        && let Some(store) = store
    {
        let update = store.update(|data| {
            data.owned.tun = None;
            data.owned.routes.clear();
            Ok::<(), std::convert::Infallible>(())
        });
        if let Err(e) = update.await {
            log::warn(format_args!("the data file was not written: {e:?}"));
        }
    }
    if !recorded {
        let servers = [ntp::ADDRESSES, ntp::NAMES].concat().join(", ");
        log::warn(format_args!(
            "uninstall: the record of what the module added was not read. Entries of the router \
             may stay, such as the time servers {servers}"
        ));
    } else if left.is_empty() {
        log::info("uninstall: nothing of the module is left outside its directories");
    }
    if left.is_empty() {
        return exit::OK;
    }
    for what in left {
        log::error(format_args!("uninstall: {what}"));
    }
    LEFT
}

/// `bin release`: the module ended without taking its DNS rules off, and the core
/// does not start it again (B96, `MODULES.md` §4). The hook finds no file of a live
/// module and does nothing.
pub async fn release(netfilter: Netfilter) -> u8 {
    match netfilter.clear_at_last().await {
        Ok(()) => exit::OK,
        Err(e) => {
            log::error(format_args!("release: the DNS rules stay: {e}"));
            LEFT
        }
    }
}

/// The recorded routes and those the router has for the interface without a
/// record, after a reset of the settings for one. Without the answer of the
/// router the record may lack some, and the interface must not be removed (B64).
pub(crate) async fn known_routes(
    core: &Core,
    id: &str,
    recorded: &[String],
) -> Result<Vec<String>, CoreError> {
    let found = tun::routes_of(core, id).await?;
    let have: BTreeSet<&str> = recorded.iter().map(String::as_str).collect();
    let new = found.into_iter().filter(|r| !have.contains(r.as_str()));
    // The record keeps its order: a removal that is cut short goes on in it.
    Ok(recorded.iter().cloned().chain(new).collect())
}

/// Removes recorded routes a batch at a time, taking each batch from the record
/// as it goes: a removal that was cut short goes on where it stopped.
pub(crate) async fn remove_routes(
    core: &Core,
    store: Option<&StoreHandle<Data>>,
    id: &str,
    routes: &[String],
) -> Result<(), CoreError> {
    for batch in routes.chunks(tun::ROUTE_BATCH) {
        tun::route(core, id, batch, &[]).await?;
        let Some(store) = store else { continue };
        let gone: BTreeSet<String> = batch.iter().cloned().collect();
        let update = store.update(move |data| {
            data.owned.routes.retain(|r| !gone.contains(r));
            Ok::<(), std::convert::Infallible>(())
        });
        if let Err(e) = update.await {
            log::warn(format_args!("the data file was not written: {e:?}"));
        }
    }
    Ok(())
}

/// The routes and the interface; the answer is what stays.
async fn network(core: &Core, owned: &Owned, store: Option<&StoreHandle<Data>>) -> Vec<String> {
    let mut left = Vec::new();
    let found: BTreeSet<String> = match tun::find(core).await {
        Ok(found) => found.into_iter().map(|i| i.id).collect(),
        Err(e) => {
            left.push(format!("the interfaces could not be listed: {e}"));
            BTreeSet::new()
        }
    };
    let mut ids = found.clone();
    // An unread list says nothing of the record: it is taken for the module's.
    if let Some(tun) = &owned.tun
        && !(ids.contains(tun) || tun::foreign(core, tun).await.unwrap_or(false))
    {
        ids.insert(tun.clone());
    }
    let mut kept = BTreeSet::new();
    for id in &ids {
        // The record is of the recorded interface.
        let recorded = match &owned.tun {
            Some(tun) if tun == id => owned.routes.as_slice(),
            _ => &[],
        };
        let removed = match known_routes(core, id, recorded).await {
            Ok(all) => remove_routes(core, store, id, &all).await,
            Err(e) => Err(e),
        };
        let removed = match removed {
            Ok(()) => policy::unroute(core, id).await,
            failed => failed,
        };
        // An interface removed under a rejecting route leaves the refusal in
        // the kernel until a reboot (F758): it stays, with its routes.
        if let Err(e) = removed {
            kept.insert(id.clone());
            left.push(if found.contains(id) {
                format!("the interface {id} stays, its routes were not removed: {e}")
            } else {
                format!("the routes to {id} may stay: {e}")
            });
        }
    }
    for id in ids.difference(&kept) {
        if let Err(e) = core.ndms_drop_iface(id).await {
            left.push(format!("the interface {id} stays: {e}"));
        }
    }
    left
}

/// The copies of the rule lists. Of the default directory all that shoes put
/// there goes; of a directory the model names only the files of its lists. A
/// named directory may be inside the default one.
fn files(data_dir: &Path, model: &Model) -> Vec<String> {
    let mut left = Vec::new();
    let default = data_dir.join(RULE_CACHE_DIR);
    if let Err(e) = rulelist::clear(&default) {
        left.push(format!("{} stays: {e}", default.display()));
    }
    match model.cache_dir(data_dir) {
        Ok(Some(dir)) if dir != default => {
            if let Err(e) = rulelist::remove(&dir, &model.rule_sets) {
                left.push(format!("lists in {} stay: {e}", dir.display()));
            }
        }
        // A path the module refuses was never given to shoes.
        _ => {}
    }
    left
}
