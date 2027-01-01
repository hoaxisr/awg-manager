//! Несколько адресов одного вида: первый — записи прошивки, остальные — устройству (R149).

use super::*;
use super::adopt::edit_iface;

fn several(list: &'static [&'static str]) -> impl FnOnce(&mut TunnelCreate) {
    move |c| c.interface.addresses = list.iter().map(|a| (*a).to_owned()).collect()
}

const ALL: &[&str] = &["10.0.0.2/32", "fd00::2/128", "10.0.0.3/32", "fd00::3/128"];

// Мутация: все адреса в импорте → прошивка оставила бы последний, красный.
#[tokio::test]
async fn tunnels_r149_import_gives_first_addresses() {
    let x = fresh(tun_with(several(ALL))).await;
    assert_eq!(x.ensure().await.result, Ok(()));
    assert!(imported_conf(&x).contains("Address = 10.0.0.2/32, fd00::2/128\n"), "{}", imported_conf(&x));
}

// Мутация: правка без `sync_extra` / убранный адрес не снят / стоящий в записи снят → красный.
#[tokio::test]
async fn tunnels_r149_edit_moves_extra_addresses() {
    for (conf, want) in [
        ("running", vec![format!("{IP} address del 10.0.0.3/32 dev {K}"), format!("{IP} address replace fd00::3/128 dev {K}"), format!("{IP} address replace 10.0.0.4/32 dev {K}")]),
        ("disabled", vec![]),
    ] {
        let x = linked(tun_with(several(ALL)), LABEL, conf).await;
        let old = x.t();
        let e = edit_iface(&old, |e| e.addresses = ["10.0.0.2/32", "fd00::2/128", "fd00::3/128", "10.0.0.4/32"].map(str::to_owned).to_vec());
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
        assert_eq!(x.rec.lines(), want, "{conf}");
    }
}
