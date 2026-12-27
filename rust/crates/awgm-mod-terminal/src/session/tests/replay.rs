use super::*;

// Ввод принят до обрыва — программа его получит. Мутации: читать только при соединении; новому
// окну отдавать `start()` → красный.
#[tokio::test]
async fn session_reads_without_client_b12() {
    let d = TmpDir::new("alone");
    let f = d.join("f");
    let mut said = from_child(&f);
    let (hub, _p, _k) = sh(EVAL);
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R\n").await;
    a.say(&format!("seq 1 70000; echo D >{}\n", f.display()));
    drop(a);
    assert_eq!(line(&mut said).await, "D");

    let want = format!("R\n{}", seq(70000)).into_bytes();
    assert!(want.len() > 400_000);
    let mut b = Win::new(&hub, by("B")).await;
    assert!(b.link.hello.reset);
    b.upto(want.len() as u64).await;
    let from = b.link.hello.from as usize;
    // Начало — с целой строки, и отдано всё, что было в буфере.
    assert!(from > 0 && want[from - 1] == b'\n' && want.len() - from >= RING - 4096, "{from}");
    assert!(b.got == want[from..]);
}

// Мутация: `from = have + 1` → красный.
#[tokio::test]
async fn session_resumes_exactly_from_have_b20() {
    let (hub, _p, _k) = sh(EVAL);
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R\n").await;
    a.say("seq 1 20000\n");
    let want = format!("R\n{}", seq(20000)).into_bytes();
    while a.end() < 50_000 {
        a.next().await;
    }
    // Прежнее соединение ещё живо; последнее из отправленного ему окно не приняло.
    let k = a.end() - 1000;
    a.got.truncate(k as usize);
    let mut b = Win::new(&hub, resume("A", &a.sid(), k)).await;
    let to = b.link.hello.to;
    assert_eq!(b.link.hello, Hello { sid: a.sid(), from: k, to, reset: false, pre: String::new() });
    b.upto(want.len() as u64).await;
    assert!([a.got, b.got].concat() == want);
    // Принято всё, что было: продолжать не с чего, но и начинать заново незачем.
    let c = Win::new(&hub, resume("A", &b.link.hello.sid, want.len() as u64)).await;
    assert_eq!((c.link.hello.from, c.link.hello.reset), (want.len() as u64, false));
}

// Мутации: не сравнивать `sid`; вытесненный байт — `from = start()` без `reset` → красный.
#[tokio::test]
async fn session_fresh_when_have_evicted_b21() {
    let (hub, _p, _k) = sh(EVAL);
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R\n").await;
    a.say("seq 1 70000\n");
    let end = 2 + seq(70000).len() as u64;
    a.upto(end).await;
    let sid = a.sid();
    for (sid, have) in [(&*sid, 10), (&*sid, end + 1), ("чужой", end - 10)] {
        let mut b = Win::new(&hub, resume("A", sid, have)).await;
        let h = &b.link.hello;
        assert!(h.reset && h.pre == "\x1b[0m" && h.from >= end - RING as u64, "{h:?}");
        assert_eq!(h.sid, a.sid());
        b.upto(end).await;
        assert!(b.got[..] == a.got[b.link.hello.from as usize..]);
    }
}

// Повтор кончается там, где кончался буфер: ни подтверждённое, ни вывод после подключения границу не
// двигают. Мутации: `to` — `from`; `to` — длина буфера → красный.
#[tokio::test(start_paused = true)]
async fn session_hello_names_replay_end() {
    let mut p = Pair::new();
    let first = p.hub.attach(by("A")).await.ok().unwrap();
    assert_eq!((first.hello.from, first.hello.to), (0, 0));
    drop(first);
    let mut far = p.far();
    let mut end = 0;
    for size in [100, RING] {
        far.write_all(&vec![b'x'; size]).await.unwrap();
        sleep(SEC).await;
        end += size as u64;
        let sid = p.hub.attach(by("A")).await.ok().unwrap().hello.sid.clone();
        for a in [by("A"), resume("A", &sid, end - 10), resume("A", &sid, end)] {
            let mut link = p.hub.attach(a).await.ok().unwrap();
            assert_eq!(link.hello.to, end);
            assert_eq!(arrived(&mut link).len() as u64, end - link.hello.from);
            assert!(link.ack(end));
            far.write_all(b"after").await.unwrap();
            sleep(SEC).await;
            assert_eq!(arrived(&mut link), b"after");
            end += 5;
        }
    }
}

// Мутация: `pre` — первым `Out::Bytes` → красный.
#[tokio::test]
async fn fresh_prelude_not_counted() {
    let (hub, _p, _k) = sh("stty raw -echo; printf 'R\\033[?1049hвид'; read x");
    let mut a = Win::new(&hub, by("A")).await;
    a.until("вид").await;
    assert_eq!((a.link.hello.pre.as_str(), a.link.hello.from), ("\x1b[0m", 0));
    let mut b = Win::new(&hub, by("A")).await;
    assert_eq!((b.link.hello.pre.as_str(), b.link.hello.from), ("\x1b[0m\x1b[?1049h", 0));
    b.upto(a.end()).await;
    assert_eq!(b.got, a.got);
}

// Повтор буфера — порциями: окно подтверждает его по частям (B27). Мутация: половины буфера —
// целиком → красный.
#[tokio::test(start_paused = true)]
async fn session_replay_in_parts() {
    let mut p = Pair::new();
    drop(p.hub.attach(by("A")).await);
    let data = bytes(RING + 100_000);
    let mut far = p.far();
    far.write_all(&data).await.unwrap();
    sleep(SEC).await;
    let mut link = p.hub.attach(by("A")).await.ok().unwrap();
    let mut got = Vec::new();
    while let Ok(Out::Bytes(b)) = link.out.try_recv() {
        assert!(b.len() <= PART, "{}", b.len());
        got.extend_from_slice(&b);
    }
    assert!(got == data[link.hello.from as usize..]);
}
