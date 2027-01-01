//! Задержка до серверов ProtonVPN по кнопке (B83).

use super::*;

/// Дольше замер не идёт.
pub(crate) const PING_WINDOW: Duration = Duration::from_secs(2);

/// Чем меряется задержка: адреса, интерфейс, срок. Подменяется в тестах: сырой сокет требует прав.
pub type Pinger = Arc<dyn Fn(Vec<Ipv4Addr>, Option<String>, Duration) -> Pinging + Send + Sync>;
type Pinging = Pin<Box<dyn Future<Output = Result<BTreeMap<Ipv4Addr, u32>, NetError>> + Send>>;

pub(crate) fn pinger() -> Pinger {
    Arc::new(|ips, iface, window| Box::pin(async move { awgm_net::ping_v4(&ips, iface.as_deref(), window).await }))
}

fn ipv4_of(srv: &ProtonServer) -> Option<Ipv4Addr> {
    srv.endpoint.parse::<SocketAddrV4>().ok().map(|ep| *ep.ip())
}

/// Замер одной учётной записи.
pub(crate) struct Pings {
    public_key: String,
    rtt: BTreeMap<Ipv4Addr, u32>,
}

/// Меряет задержку до серверов учётной записи тем путём, каким пойдёт туннель `wan`. Ничего не пишет:
/// закрыли страницу или остановили модуль — замера нет.
pub(crate) async fn measure_servers(st: &St, wan: &WanRef) -> Result<Pings, FreeVpnError> {
    let data = st.data();
    let acct = data.proton.as_ref().ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
    let ips = acct.servers.iter().filter_map(ipv4_of).collect();
    let measured = async {
        let iface = iface_of(st, &data, wan).await?;
        (st.pinger)(ips, iface, PING_WINDOW)
            .await
            .map_err(|e| FreeVpnError::PingFailed(format!("задержка не измерена: {e}")))
    };
    tokio::select! {
        biased;
        () = st.fetch.stopped() => Err(FreeVpnError::PingFailed("задержка не измерена: модуль останавливается".to_owned())),
        rtt = measured => Ok(Pings { public_key: acct.public_key.clone(), rtt: rtt? }),
    }
}

/// Интерфейс Linux, через который пойдёт туннель; `None` — решает роутер.
async fn iface_of(st: &St, data: &ModuleData, wan: &WanRef) -> Result<Option<String>, FreeVpnError> {
    let (name, kernel) = match wan {
        WanRef::Auto => return Ok(None),
        WanRef::Iface(id) => {
            let list = st.core.ndms_interfaces(true).await;
            let list = list.map_err(|e| FreeVpnError::PingFailed(format!("задержка не измерена: список подключений роутера недоступен: {e}")))?;
            (id.clone(), list.into_iter().find(|i| i.id == *id).and_then(|i| i.kernel))
        }
        WanRef::Tunnel(id) => {
            let snapshot = st.snapshot(data).await?;
            check_wan(&snapshot, wan)?;
            let parent = snapshot.raw_tunnels().iter().find(|t| t.id == *id);
            (parent.map_or_else(|| id.to_string(), |t| t.name.clone()), parent.and_then(|t| t.link.as_ref()).map(|l| l.kernel.clone()))
        }
    };
    let kernel = kernel.map(|k| warp::sanitize_iface_name(&k)).filter(|k| !k.is_empty());
    kernel.map(Some).ok_or_else(|| FreeVpnError::PingFailed(format!("задержка не измерена: подключение «{name}» не поднято")))
}

/// Записывает замер: измеренные серверы — первыми, быстрые выше. Учётную запись тем временем сменили —
/// замер не о ней.
pub(crate) async fn save_pings(st: &St, pings: Pings) -> Result<PublicProtonAccount, FreeVpnError> {
    update_proton_for_key(st, &pings.public_key, move |cur| {
        for srv in &mut cur.servers {
            srv.ping_ms = ipv4_of(srv).and_then(|ip| pings.rtt.get(&ip).copied()).unwrap_or(0);
        }
        sort_proton_servers(&mut cur.servers);
    })
    .await?;
    st.publish("proton_pinged").await;
    let acct = st.data().proton.ok_or_else(|| FreeVpnError::NoAccount("ProtonVPN не подключён".to_owned()))?;
    Ok(acct.to_public(st.proton_rt.now_unix()))
}
