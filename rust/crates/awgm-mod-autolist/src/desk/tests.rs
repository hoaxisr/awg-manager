use super::*;
use crate::shoes::tests::{entry, shoes};
use serde_json::json;

const NOW: u64 = 1_800_000_000;
const ADDRESS: &str = "198.20.0.24";

fn d(s: &str) -> Domain {
    Domain::parse(s).unwrap()
}

/// Повод телефона `n`, которому адрес назвал DNS роутера.
fn phone(n: u8, domain: &str) -> Suspect {
    Suspect { domain: d(domain), cause: Cause::Silent, address: ADDRESS.parse().unwrap(), device: [n; 6], bridge: "Bridge0".into(), by_router: true }
}

fn on() -> Data {
    let mut data = Data::default();
    data.enabled = true;
    data
}

fn ready() -> Desk {
    let desk = Desk::default();
    desk.set_shoes(shoes(entry()));
    desk
}

fn found() -> Verdict {
    Verdict::Found { address: ADDRESS.parse().unwrap(), exit_ms: 300 }
}

/// Сколько проверок ждёт.
fn waiting(desk: &Desk) -> usize {
    desk.view().pending
}

/// Повод прошёл проверку с этим итогом.
async fn checked(desk: &Desk, s: Suspect, data: &Data, verdict: Verdict, now: u64) {
    desk.suspect(s, data, now);
    let (job, _) = desk.job().await;
    desk.settle(&job, verdict, now);
}

// B16. Мутации: выключенный поиск, неготовый Shoes, скрытый или добавленный домен проверяются; один домен — дважды
// → красный.
#[tokio::test]
async fn desk_b16_what_is_worth_a_check() {
    let desk = Desk::default();
    desk.suspect(phone(1, "a.example.com"), &on(), NOW);
    assert_eq!(waiting(&desk), 0, "Shoes не готов");
    let desk = ready();
    desk.suspect(phone(1, "a.example.com"), &Data::default(), NOW);
    let mut data = on();
    data.hide(&[d("example.org")], true, NOW).unwrap();
    data.add(&[d("example.net")], NOW).unwrap();
    for domain in ["example.org", "a.example.org", "example.net", "a.example.net"] {
        desk.suspect(phone(1, domain), &data, NOW + 9000);
    }
    assert_eq!(waiting(&desk), 0);
    for s in [phone(1, "a.example.com"), phone(2, "a.example.com"), phone(1, "b.example.com")] {
        desk.suspect(s, &data, NOW);
    }
    assert_eq!((waiting(&desk), desk.lock().tickets), (2, 2));
    assert!(desk.view().own_dns.is_empty());
}

// B16. Мутации: домен проверяется снова сразу; неясный итог помнится 10 минут; срок не истекает → красный.
#[tokio::test(start_paused = true)]
async fn desk_b16_a_settled_domain_rests() {
    for (verdict, rest) in [(Verdict::Opens, 600), (Verdict::Dead, 600), (Verdict::Unclear, 60), (Verdict::Policy, 60), (Verdict::Ruled, 60)] {
        let desk = ready();
        checked(&desk, phone(1, "a.example.com"), &on(), verdict.clone(), NOW).await;
        tokio::time::advance(Duration::from_secs(rest - 1)).await;
        desk.suspect(phone(1, "a.example.com"), &on(), NOW);
        assert_eq!(waiting(&desk), 0, "{verdict:?}");
        tokio::time::advance(Duration::from_secs(1)).await;
        desk.suspect(phone(1, "a.example.com"), &on(), NOW);
        assert_eq!((waiting(&desk), desk.view().found.len()), (1, 0), "{verdict:?}");
    }
}

// B17. Мутации: устройство дважды; первое время сдвигается; не считается; устройство из политики добавлено; при
// «Добавлять сразу» найденное не проверяется снова → красный.
#[tokio::test(start_paused = true)]
async fn desk_b17_found_is_counted_not_checked_again() {
    let desk = ready();
    checked(&desk, phone(1, "a.example.com"), &on(), found(), NOW).await;
    desk.suspect(Suspect { cause: Cause::Reset, ..phone(2, "a.example.com") }, &on(), NOW + 5);
    desk.suspect(phone(1, "a.example.com"), &on(), NOW + 700);
    let want = Found {
        cause: Cause::Silent,
        devices: vec![[1; 6], [2; 6]],
        first: NOW,
        last: NOW + 700,
        times: 3,
        address: ADDRESS.parse().unwrap(),
        exit_ms: 300,
    };
    assert_eq!(desk.view().found, BTreeMap::from([(d("a.example.com"), want)]));
    let policy = json!({"policies": [{"name": "Policy0", "title": "", "standard": true, "standalone": false, "rev": "", "exits": [], "devices": ["03:03:03:03:03:03"], "segments": []}], "connections": []});
    desk.set_routed(serde_json::from_value::<awgm_proto::policies::Policies>(policy).unwrap().into());
    desk.suspect(phone(3, "a.example.com"), &on(), NOW + 800);
    assert_eq!(desk.view().found[&d("a.example.com")].times, 3);
    tokio::time::advance(Duration::from_secs(600)).await;
    desk.suspect(phone(1, "a.example.com"), &on(), NOW + 900);
    assert_eq!(waiting(&desk), 0);
    let mut adding = on();
    adding.mode = Mode::Add;
    checked(&desk, phone(1, "a.example.com"), &adding, Verdict::Opens, NOW + 901).await;
    assert!(desk.view().found.is_empty(), "открылся — предлагать нечего");
}

// B17. Мутации: поздний итог воскрешает скрытое, добавленное или выключенное; другой выход не чистит найденное;
// ожидание Shoes чистит → красный.
#[tokio::test]
async fn desk_b17_late_answers_do_not_bring_back() {
    let (site, other) = (phone(1, "a.example.com"), d("z.example.com"));
    let hidden = |domain: &str| {
        let mut data = on();
        data.hide(&[d(domain)], true, NOW).unwrap();
        data
    };
    let mut entry2 = entry();
    entry2["exit"]["title"] = json!("Финляндия");
    for (what, stays) in [("скрыт", false), ("выключено", false), ("другой выход", false), ("список о другом", true), ("тот же Shoes", true)] {
        let desk = ready();
        checked(&desk, phone(1, "z.example.com"), &on(), found(), NOW).await;
        desk.suspect(site.clone(), &on(), NOW);
        let (job, _) = desk.job().await;
        match what {
            "скрыт" => desk.lists_changed(&hidden("example.com")),
            "выключено" => desk.settings_changed(false),
            "другой выход" => desk.set_shoes(shoes(entry2.clone())),
            "список о другом" => desk.lists_changed(&hidden("example.org")),
            _ => desk.set_shoes(shoes(entry())),
        }
        assert_eq!(desk.settle(&job, found(), NOW), stays, "{what}");
        assert_eq!(desk.view().found.contains_key(&other), stays, "{what}");
    }
    let desk = ready();
    checked(&desk, site, &on(), found(), NOW).await;
    for state in [Shoes::Waiting, Shoes::NoRule, shoes(entry())] {
        desk.set_shoes(state);
        assert_eq!(desk.view().found.len(), 1);
    }
    // Снятая проверка в очереди не мешает следующей.
    desk.suspect(phone(1, "x.example.com"), &on(), NOW);
    desk.lists_changed(&hidden("x.example.com"));
    desk.suspect(phone(1, "y.example.com"), &on(), NOW);
    assert_eq!(desk.job().await.0.suspect.domain, d("y.example.com"));
}

// B18. Мутации: пометка сразу после добавления; пометка, когда адрес назвал роутер; «по правилам» — находка; пометок
// без предела → красный.
#[tokio::test]
async fn desk_b18_a_device_with_its_own_dns_is_a_note_not_a_find() {
    let desk = ready();
    let mut data = on();
    data.add(&[d("example.com")], NOW).unwrap();
    let own = |n: u8, domain: &str| Suspect { by_router: false, ..phone(n, domain) };
    desk.suspect(own(1, "a.example.com"), &data, NOW + 3600);
    desk.suspect(phone(1, "a.example.com"), &data, NOW + 3601);
    assert!(desk.view().own_dns.is_empty());
    desk.suspect(own(1, "a.example.com"), &data, NOW + 3601);
    assert_eq!(desk.view().own_dns, HashMap::from([([1; 6], OwnDns { domain: d("a.example.com"), at: NOW + 3601 })]));

    checked(&desk, phone(2, "ruled.example.net"), &data, Verdict::Ruled, NOW).await;
    checked(&desk, own(3, "other.example.net"), &data, Verdict::Ruled, NOW).await;
    let v = desk.view();
    assert_eq!((v.found.len(), v.own_dns.len(), v.own_dns.contains_key(&[3; 6])), (0, 2, true));
    for n in 10..60 {
        desk.suspect(own(n, "a.example.com"), &data, NOW + 4000 + u64::from(n));
    }
    let v = desk.view();
    assert_eq!((v.own_dns.len(), v.own_dns.contains_key(&[3; 6]), v.own_dns.contains_key(&[59; 6])), (OWN_DNS_MAX, false, true));
}

// B3, B17. Мутации: снят любой предел; уходит не старейшее → красный.
#[tokio::test]
async fn desk_b3_memory_is_bounded() {
    let desk = ready();
    for n in 0..QUEUE + 5 {
        desk.suspect(phone(1, &format!("q{n}.example.com")), &on(), NOW);
    }
    let v = desk.view();
    assert_eq!((v.pending, v.dropped), (QUEUE, 5));

    let desk = ready();
    for n in 0..=FOUND_MAX {
        checked(&desk, phone(1, &format!("s{n}.example.com")), &on(), found(), NOW + n as u64).await;
    }
    let v = desk.view();
    assert_eq!((v.found.len(), v.found.contains_key(&d("s0.example.com")), desk.lock().recent.len()), (FOUND_MAX, false, RECENT_MAX));
    for n in 0..40 {
        desk.suspect(phone(n, "s9.example.com"), &on(), NOW);
    }
    assert_eq!(desk.view().found[&d("s9.example.com")].devices.len(), DEVICES_MAX);
}

// B19. Мутации: повтор попытки будит страницу каждый раз; правка списков не говорит о них; ничего не изменилось —
// событие → красный.
#[tokio::test]
async fn desk_b19_tells_only_what_changed() {
    let desk = ready();
    let now = NOW - NOW % 60;
    let taken = || std::mem::take(&mut desk.lock().changes);
    assert!(taken().state);
    desk.set_shoes(shoes(entry()));
    desk.set_watching(Ok(false));
    desk.suspect(phone(1, "a.example.com"), &on(), now);
    assert_eq!(taken(), Changes::default());
    let (job, _) = desk.job().await;
    desk.settle(&job, found(), now);
    assert_eq!(desk.changes().await, Changes { state: true, lists: false });
    desk.suspect(phone(1, "a.example.com"), &on(), now + 59);
    assert_eq!(taken(), Changes::default());
    desk.suspect(phone(1, "a.example.com"), &on(), now + 60);
    assert_eq!(taken(), Changes { state: true, lists: false });
    desk.suspect(phone(2, "a.example.com"), &on(), now + 61);
    assert!(taken().state);
    desk.set_watching(Ok(true));
    assert!(taken().state);
    desk.lists_changed(&on());
    assert_eq!(taken(), Changes { state: true, lists: true });
}
