//! `bin uninstall`: what the module changed outside its own directories is
//! undone before the core removes it (B57, `MODULES.md` §9). The module is
//! stopped then, and so is shoes. The right of the group is not given back
//! here: the removal of the module erases it (`MODULES.md` §2).

use std::collections::BTreeSet;
use std::io;
use std::path::Path;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::exit;
use awgm_store::StoreHandle;

use crate::data::{Data, Model, Owned, RULE_CACHE_DIR, SCHEMA};
use crate::{log, rulelist, tun};

/// Exit code of a cleanup that left something behind.
const LEFT: u8 = 1;

/// Undoes what there is to undo and says what stays; the result is the exit
/// code. Repeating it, or running it after one that was cut short, is safe.
pub async fn uninstall(get: impl Fn(&str) -> Option<String>) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => {
            log::error(e);
            return exit::CONFIG;
        }
    };
    // A data file that cannot be read names nothing. The label of the
    // interface and the default directory of the lists do without it.
    let store = awgm_store::load::<Data>(env.data_file.clone(), SCHEMA, |w| log::warn(w))
        .map_err(log::warn)
        .ok();
    let data = store
        .as_ref()
        .map_or_else(Data::default, |store| Data::clone(&store.get()));
    let core = Core::from_env(&env, "shoes".parse().expect("a valid module name"));

    let mut left = network(&core, &data.owned, store.as_ref()).await;
    let network_done = left.is_empty();
    let data_dir = env.data_file.parent().unwrap_or(Path::new(""));
    left.extend(files(data_dir, &data.model));

    if network_done
        && data.owned != Owned::default()
        && let Some(store) = store
    {
        let update = store.update(|data| {
            data.owned = Owned::default();
            Ok::<(), std::convert::Infallible>(())
        });
        if let Err(e) = update.await {
            log::warn(format_args!("the data file was not written: {e:?}"));
        }
    }
    if left.is_empty() {
        log::info("uninstall: nothing of the module is left outside its directories");
        return exit::OK;
    }
    for what in left {
        log::error(format_args!("uninstall: {what}"));
    }
    LEFT
}

/// The recorded routes and those the router has for the interface without a
/// record, after a reset of the settings for one. A read that fails leaves the
/// record.
pub(crate) async fn known_routes(core: &Core, id: &str, recorded: &[String]) -> Vec<String> {
    // The record keeps its order: a removal that is cut short goes on in it.
    let mut routes = recorded.to_vec();
    match tun::routes_of(core, id).await {
        Ok(found) => {
            let have: BTreeSet<&str> = recorded.iter().map(String::as_str).collect();
            let new: Vec<String> = found
                .into_iter()
                .filter(|r| !have.contains(r.as_str()))
                .collect();
            routes.extend(new);
        }
        Err(e) => log::warn(format_args!("the routes of the router were not read: {e}")),
    }
    routes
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
    ids.extend(owned.tun.clone());
    let mut kept = BTreeSet::new();
    for id in &ids {
        // The record is of the recorded interface.
        let recorded = match &owned.tun {
            Some(tun) if tun == id => owned.routes.as_slice(),
            _ => &[],
        };
        let all = known_routes(core, id, recorded).await;
        // An interface removed under a rejecting route can leave the refusal
        // in the kernel until a reboot (F758): it stays, with its routes.
        if let Err(e) = remove_routes(core, store, id, &all).await {
            kept.insert(id.clone());
            left.push(if found.contains(id) {
                format!("the interface {id} stays, its routes were not removed: {e}")
            } else {
                format!("the routes to {id} may stay: {e}")
            });
        }
    }
    for id in ids.difference(&kept) {
        if let Err(e) = tun::delete(core, id).await {
            left.push(format!("the interface {id} stays: {e}"));
        }
    }
    left
}

/// The copies of the rule lists. The default directory is the module's and goes
/// whole; of a directory the model names only the files of its lists go.
fn files(data_dir: &Path, model: &Model) -> Vec<String> {
    let mut left = Vec::new();
    let default = data_dir.join(RULE_CACHE_DIR);
    match std::fs::remove_dir_all(&default) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => {
            left.push(format!("{} stays: {e}", default.display()));
        }
        _ => {}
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
