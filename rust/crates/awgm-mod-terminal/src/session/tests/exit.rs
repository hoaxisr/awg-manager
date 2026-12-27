use super::*;

// Терминал держит фоновая задача, а сеанс кончился. Мутация: конец — по чтению, а не по выходу
// лидера → красный.
#[tokio::test]
async fn session_exit_follows_leader_not_eof() {
    let d = TmpDir::new("leader");
    let f = d.join("f");
    let mut said = from_child(&f);
    let (hub, pids, _k) = sh(EVAL);
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R").await;
    a.say(&format!("set -m; sleep 1000 & echo $! >{}; echo last; exit 3\n", f.display()));
    let job = Job(line(&mut said).await.parse().unwrap());
    assert_eq!(a.exit().await, Exit::Code(3));
    assert_eq!(a.got, b"R\nlast\n");
    // Дальше — ничего: ни вывода, ни причины.
    assert_eq!(within("конец вывода", a.link.out.recv()).await, None);
    assert!(within("gone", &mut a.link.gone).await.is_err());
    assert!(!dead(job.0) && dead(pids.only()));
    // Соединение кончившегося сеанса ничего не принимает и ни на что не отвечает отказом.
    assert!(a.link.ack(u64::MAX) && a.link.input(Bytes::from(vec![0; INPUT_MAX + 1])));

    let mut b = Win::new(&hub, resume("A", &a.sid(), a.end())).await;
    assert_ne!(b.sid(), a.sid());
    assert_eq!((b.link.hello.from, b.link.hello.reset), (0, true));
    b.until("R").await;
    b.say("kill -9 $$\n");
    assert_eq!(b.exit().await, Exit::Signal(libc::SIGKILL));
    assert_eq!(b.got, b"R\n");
}

// Окно закрыто, а хвост и `exit` доходят. Мутации: не дочитывать; дочитывать в пределах окна →
// красный.
#[tokio::test]
async fn session_exit_drains_past_window() {
    let (hub, _p, _k) = sh(EVAL);
    let mut link = hub.attach(by("A")).await.ok().unwrap();
    assert_eq!(within("R", link.out.recv()).await, Some(Out::Bytes(Bytes::from_static(b"R\n"))));
    let (mut got, size) = (2, RING + 3000);
    assert!(link.input(Bytes::from(format!("head -c {} /dev/zero; exit 4\n", size - got))));
    let exit = loop {
        match within("вывод", link.out.recv()).await.unwrap() {
            Out::Bytes(b) => got += b.len(),
            Out::Exit(e) => break e,
        }
    };
    assert_eq!((got, exit), (size, Exit::Code(4)));
}

/// Вместо терминала — `/dev/random`: читать есть что всегда. С терминалом и `yes` чтение, бывает,
/// обгоняет запись, и сломанный код проходит.
fn endless() -> (Apart, Pids, Killed) {
    let pids = Pids::default();
    let seen = pids.clone();
    let open = move |_| {
        let child = tokio::process::Command::new("sleep").arg("1000").process_group(0).spawn().unwrap();
        seen.add(&child);
        Ok((Pty::from_fd(File::open("/dev/random").unwrap().into()).unwrap(), child))
    };
    (Apart::new(Cfg { open: Box::new(open), idle: IDLE_BOUND, hup: HUP_BOUND }), pids.clone(), Killed(pids))
}

// Программа вышла, а терминал пишет без конца: задача в своей группе. Мутация: дочитывать без
// предела → красный.
#[tokio::test]
async fn session_exit_drain_is_bounded() {
    let (apart, pids, _k) = endless();
    let mut link = within("подключение", apart.hub.attach(by("A"))).await.ok().unwrap();
    let mut got = 0;
    while got < RING {
        let Some(Out::Bytes(b)) = within("окно", link.out.recv()).await else { panic!() };
        got += b.len();
    }
    assert_eq!(got, RING);
    // Окно закрыто: всё, что придёт дальше, — после выхода.
    assert!(kill(pids.only(), libc::SIGKILL));
    let mut tail = 0;
    let exit = loop {
        match within("exit", link.out.recv()).await.unwrap() {
            Out::Bytes(b) => tail += b.len(),
            Out::Exit(e) => break e,
        }
        assert!(tail <= RING, "{tail}");
    };
    assert_eq!((tail, exit), (RING, Exit::Signal(libc::SIGKILL)));
}

// Вывод непрерывен, клиента нет — рантайм и команды живы. Мутация: без уступки после порции →
// красный.
#[tokio::test]
async fn session_endless_output_yields() {
    let (apart, pids, _k) = endless();
    drop(within("подключение", apart.hub.attach(by("A"))).await);
    for _ in 0..10 {
        let other = apart.rt.spawn(async {
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
        });
        within("другая задача", other).await.unwrap();
        let mut b = Win::new(&apart.hub, by("B")).await;
        b.next().await;
    }
    let sid = Win::new(&apart.hub, by("B")).await.sid();
    within("close", apart.hub.close(&sid, "B")).await;
    assert!(dead(pids.only()));
}
