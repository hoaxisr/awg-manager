//! Автозамена: недавно умершие серверы — после остальных (B66).

use super::*;

/// История: `OLD` сменили на `dead[0]`, тот не заработал, и так до последнего; прежний сервер — тоже умерший.
fn with_dead(h: &H, dead: &[String]) {
    let record = |old: &str, new: &str| {
        json!({"at": 1, "auto": true, "cause": "no_link", "oldEndpoint": old, "newEndpoint": new, "verdict": "not_working"})
    };
    let items: Vec<Value> = dead.chunks(2).map(|c| record(&c[0], c.last().unwrap())).collect();
    edit_disk(h, |d| {
        d["owned"] = json!([SWAP_ID]);
        d["swaps"] = json!({SWAP_ID: {"total": items.len(), "items": items}});
    });
}

fn server(n: usize) -> String {
    format!("162.159.195.{n}:2408")
}

// B66: сервер, который у туннеля уже умирал, берётся после остальных, хоть и отвечает быстрее; среди живых и
// среди умерших порядок прежний. Кроме них никого — годится и он. Мутация: прежний порядок / исключать
// умерших / не смотреть на негодный новый → красный.
#[tokio::test]
async fn dead_servers_go_last() {
    let hit = |n: usize, ping: u32| scout_hit(&server(n), ping, "FRA", "DE");
    for (name, hits, want) in [
        ("mixed", vec![hit(1, 10), hit(2, 11), hit(3, 30), hit(4, 20)], vec![4, 3, 1]),
        ("only", vec![hit(2, 11)], vec![2]),
    ] {
        let last = server(*want.last().unwrap());
        let h = auto_module(&format!("fv-order-{name}"), move |ep| ep == last).await;
        with_dead(&h, &[server(1), server(2)]);
        install_scout_lines(&h, &hits);
        let (m, mut events) = started_down(&h).await;
        assert_swapped(&auto_end(&h, &mut events).await);
        let want: Vec<String> = want.into_iter().map(server).collect();
        let want: Vec<&str> = want.iter().map(String::as_str).collect();
        assert_eq!(written_endpoints(&h), pairs("PUT", &want), "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B66: лишние находки отсекаются с умерших: двадцать пять быстрых умерших не вытесняют медленный живой. Кнопка
// «Найти другой сервер» на историю не смотрит. Мутация: сортировать после отсечения / и ручному → красный.
#[tokio::test]
async fn dead_servers_do_not_push_out_a_fresh_one() {
    for auto in [true, false] {
        let h = auto_module(&format!("fv-order-cut-{auto}"), |_| true).await;
        let dead: Vec<String> = (1..=25).map(server).collect();
        with_dead(&h, &dead);
        let fresh = server(99);
        let mut hits: Vec<Value> = vec![scout_hit(&fresh, 900, "FRA", "DE")];
        hits.extend(dead.iter().zip(1..).map(|(ep, ping)| scout_hit(ep, ping, "FRA", "DE")));
        install_scout_lines(&h, &hits);
        let first = if auto {
            let (m, mut events) = started_down(&h).await;
            auto_end(&h, &mut events).await;
            assert_eq!(m.stop().await, exit::OK);
            fresh
        } else {
            let m = h.started().await;
            run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
            assert_eq!(m.stop().await, exit::OK);
            server(1)
        };
        assert_eq!(written_endpoints(&h), pairs("PUT", &[&first]), "{auto}");
    }
}
