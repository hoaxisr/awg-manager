//! Отдельная регистрация для туннеля: черновик на диске, перенос лицензии, откат.

use super::*;

/// Что нужно регистрации, которую сразу займёт туннель.
pub(crate) struct DraftParams<'a> {
    pub relay_base: &'a str,
    pub secret: [u8; 32],
    pub now_unix: i64,
    pub route: Option<(String, Vec<String>)>,
    /// Адрес, с которым туннель будет работать.
    pub address_v4: String,
    /// Чью лицензию WARP+ перенести.
    pub donor: Option<&'a WarpAccount>,
    pub cancel_rx: Option<&'a watch::Receiver<bool>>,
    pub move_to_retire_on_fail: bool,
    pub op_lock: Option<&'a tokio::sync::Mutex<()>>,
}

impl DraftParams<'_> {
    fn is_cancelled(&self) -> bool {
        self.cancel_rx.is_some_and(|c| *c.borrow())
    }

    async fn roll_back(self, fetch: &FetchClient, store: &StoreHandle<ModuleData>, fresh: &WarpAccount) {
        rollback_and_clear_pending_create(
            fetch,
            store,
            Some(fresh),
            self.route,
            self.move_to_retire_on_fail,
            self.op_lock,
        )
        .await;
    }
}

/// Регистрирует новую запись: в `pendingCreate` она лежит сразу после `POST /reg`, до `PATCH` и переноса
/// лицензии. Перенос не удался — запись остаётся, о причине говорит предупреждение. `None` — отменено,
/// регистрация снята либо ждёт снятия. Черновик убирает тот, кто записал туннель.
pub(crate) async fn register_draft(
    fetch: &FetchClient,
    store: &StoreHandle<ModuleData>,
    p: DraftParams<'_>,
) -> Result<Option<(WarpAccount, Vec<LicenseWarning>)>, FreeVpnError> {
    let bases = bases_for_request_relay(p.relay_base);
    let mut fresh = match register_new_persisted(
        fetch,
        store,
        NewRegInput {
            bases: &bases,
            secret: p.secret,
            now_unix: p.now_unix,
            route: p.route.as_ref(),
            target: PersistTarget::PendingTunnel {
                custom_ipv4: Some(p.address_v4.clone()),
            },
        },
    )
    .await
    {
        Ok(res) => res,
        Err((err, abandoned, wrote_disk)) => {
            cleanup_failed_new_registration(
                fetch,
                store,
                PendingSlot::Create,
                abandoned,
                wrote_disk,
                p.route.clone(),
            )
            .await;
            return Err(err);
        }
    };
    fresh.address_v4 = p.address_v4.clone();

    if p.is_cancelled() {
        p.roll_back(fetch, store, &fresh).await;
        return Ok(None);
    }

    let mut warnings = Vec::new();
    if let Some(donor) = p.donor.filter(|d| warp::should_carry_license(Some(d))) {
        let origin = fresh.token_origin.clone();
        let put =
            put_license_with_fallback(fetch, &fresh, &donor.license, &origin, p.route.as_ref()).await;
        match put {
            Err(err) => warnings.push(err.license_warning()),
            Ok((lic_bases, put_idx)) => {
                // PUT уже принят Cloudflare: фиксируем ключ в pendingCreate до подтверждения GET.
                warp::apply_license_meta(&mut fresh, &donor.license, None);
                save_draft(store, &fresh).await;

                if p.is_cancelled() {
                    p.roll_back(fetch, store, &fresh).await;
                    return Ok(None);
                }

                let get_meta =
                    verify_license_meta(fetch, &lic_bases, put_idx, &fresh, p.route.as_ref()).await;
                if fetch.is_stopped() {
                    return Err(CloudflareApiError::from_fetch_error(FetchError::Cancelled)
                        .to_domain_error());
                }
                if get_meta.is_some() {
                    warp::apply_license_meta(&mut fresh, &donor.license, get_meta.as_ref());
                    save_draft(store, &fresh).await;
                }
                if fresh.license_unverified {
                    warnings.push(LicenseWarning::Unverified);
                } else if !fresh.warp_plus {
                    warnings.push(LicenseWarning::FreeTier);
                }
            }
        }
    } else if p.donor.is_some_and(|d| d.warp_plus || d.license_unverified) {
        warnings.push(LicenseWarning::NoKey);
    }

    if p.is_cancelled() {
        p.roll_back(fetch, store, &fresh).await;
        return Ok(None);
    }

    if fetch.is_stopped() {
        return Err(CloudflareApiError::from_fetch_error(FetchError::Cancelled).to_domain_error());
    }

    match warp::validate_account_for_conf(&fresh) {
        Ok(clean) => Ok(Some((clean, warnings))),
        Err(err) => {
            p.roll_back(fetch, store, &fresh).await;
            Err(err)
        }
    }
}

async fn save_draft(store: &StoreHandle<ModuleData>, account: &WarpAccount) {
    let draft = PendingCreate {
        account: account.clone(),
        temp_created: true,
    };
    let saved = update_store(store, move |d| {
        d.pending_create = Some(draft);
        Ok(())
    });
    if let Err(ue) = saved.await {
        log::warn(format_args!("не удалось обновить лицензию в pendingCreate: {ue}"));
    }
}
