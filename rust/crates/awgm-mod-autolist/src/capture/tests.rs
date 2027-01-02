use std::io::Write as _;
use std::os::fd::AsRawFd;
use std::process::Command;
use std::time::Duration;

use super::fixtures::{hello, tcp};
use super::packet::{ACK, RST, SYN};
use super::*;

/// Кадр в устройство `index` для соседа `to`; отправителя ядро ставит само.
fn send(index: u32, to: [u8; 6], packet: &[u8]) {
    let fd = awgm_net::sockopt::open(libc::AF_PACKET, libc::SOCK_DGRAM, 0).unwrap();
    // SAFETY: нули — годное значение sockaddr_ll.
    let mut at: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    at.sll_family = libc::AF_PACKET as u16;
    at.sll_protocol = (libc::ETH_P_IP as u16).to_be();
    at.sll_ifindex = index as i32;
    at.sll_halen = 6;
    at.sll_addr[..6].copy_from_slice(&to);
    // SAFETY: `packet` и `at` живут весь вызов, длины — их собственные.
    let n = unsafe {
        libc::sendto(fd.as_raw_fd(), packet.as_ptr().cast(), packet.len(), 0, (&raw const at).cast(), size_of_val(&at) as libc::socklen_t)
    };
    assert_eq!(n, packet.len() as isize, "{}", io::Error::last_os_error());
}

// B1, B2 на настоящем мосту: обе стороны, направление и адрес устройства. Мутации: протокол привязки ETH_P_IP —
// сброса к устройству нет; `to_device` наоборот → красный.
#[tokio::test]
#[ignore = "нужен CAP_NET_RAW: unshare -Urn <тест> --ignored live"]
async fn live_bridge_gives_both_directions() {
    let ip = |args: &str| assert!(Command::new("ip").args(args.split(' ')).status().unwrap().success(), "{args}");
    ip("link add br0 address 02:00:00:00:00:01 type bridge");
    ip("link add out type veth peer name phone address 02:00:00:00:00:02");
    ip("link set out master br0");
    for d in ["out", "phone", "br0"] {
        ip(&format!("link set {d} up"));
    }
    let (router, device) = ([2, 0, 0, 0, 0, 1], [2, 0, 0, 0, 0, 2]);
    let mut watch = Watch::open(&[Bridge { id: "Bridge0".into(), index: index("br0").unwrap() }]).unwrap();
    // Мост переводит порт в рабочее состояние не сразу.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let ends = ["192.168.1.15", "198.20.0.24"];
    for (flags, nums, data) in [(SYN, [99, 0], vec![]), (ACK, [100, 501], hello("forum.example.com")), (ACK, [500, 501], vec![])] {
        send(index("phone").unwrap(), router, &tcp(ends, [51000, 443], flags, nums, &data));
    }
    send(index("br0").unwrap(), device, &tcp([ends[1], ends[0]], [443, 51000], RST, [501, 0], b""));
    let mut buf = buffer();
    let got = tokio::time::timeout(Duration::from_secs(1), async {
        loop {
            let got = watch.next(&mut buf).await.unwrap();
            if !got.is_empty() {
                return got;
            }
        }
    });
    let got = got.await.unwrap();
    assert_eq!((got[0].cause, got[0].domain.as_str(), got[0].device), (Cause::Reset, "forum.example.com", device));
    let want = Counts { packets: 3, flows: 1, ..Counts::default() };
    assert_eq!(watch.counts(), want, "пустое подтверждение фильтр не пропустил");
}

/// Замер на роутере, ничего не меняет: сколько процессора берёт наблюдение и видны ли ответы сайтов. Мост и срок —
/// `AWGM_PROBE_BRIDGE=br0 AWGM_PROBE_SEC=60`. Строка раз в 10 с; `silent` и `none` при открывающихся сайтах — ответы
/// идут мимо процессора.
#[tokio::test]
#[ignore = "замер на роутере: AWGM_PROBE_BRIDGE"]
async fn probe_load_and_visible_answers() {
    let var = |name| std::env::var(name).expect(name);
    let ticks = || {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let fields: Vec<i64> = stat.rsplit(") ").next().unwrap().split(' ').filter_map(|f| f.parse().ok()).collect();
        // Без состояния процесса (буква): utime и stime — 11-е и 12-е.
        fields[10] + fields[11]
    };
    let device = var("AWGM_PROBE_BRIDGE");
    let mut watch = Watch::open(&[Bridge { id: "Bridge0".into(), index: index(&device).expect("нет такого моста") }]).unwrap();
    let (mut buf, mut causes, mut before) = (buffer(), [0; 4], ticks());
    let started = Instant::now();
    for n in 1..=var("AWGM_PROBE_SEC").parse::<u64>().unwrap() / 10 {
        let until = started + Duration::from_secs(n * 10);
        while let Ok(got) = tokio::time::timeout_at(until, watch.next(&mut buf)).await {
            got.unwrap().iter().for_each(|s| causes[s.cause as usize] += 1);
        }
        let now = ticks();
        let cpu = (now - before) as f64 / 10.0;
        writeln!(std::io::stdout(), "процессор {cpu:.1}% none/silent/reset/freeze {causes:?} {:?}", watch.counts()).unwrap();
        before = now;
    }
}
