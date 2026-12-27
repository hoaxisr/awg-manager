use super::*;

// Рантайм простаивает, если подменные часы дошли: всё, что могло прийти, пришло. Мутации: окно не
// проверяется; порция без вычета неподтверждённого (окно открыто на 1000) → красный.
#[tokio::test(start_paused = true)]
async fn session_window_is_exactly_ring_b26() {
    let mut p = Pair::new();
    let mut link = p.hub.attach(by("A")).await.ok().unwrap();
    let mut far = p.far();
    let writer = tokio::spawn(async move {
        far.write_all(&bytes(1 << 20)).await.unwrap();
        far
    });
    let mut got = Vec::new();
    for (ack, want) in [(0, RING), (RING, 2 * RING), (RING + 1000, 2 * RING + 1000), (2 * RING, 3 * RING)] {
        assert!(link.ack(ack as u64));
        for _ in 0..2 {
            sleep(SEC).await;
            got.extend(arrived(&mut link));
            assert_eq!(got.len(), want);
        }
        assert!(!writer.is_finished());
    }
    assert!(link.ack(3 * RING as u64));
    sleep(SEC).await;
    got.extend(arrived(&mut link));
    assert!(got == bytes(1 << 20));
    assert!(writer.is_finished());
}

// Мутация: обрыв соединения не замечен → красный.
#[tokio::test(start_paused = true)]
async fn session_link_drop_resumes_reading_b26() {
    let mut p = Pair::new();
    let link = p.hub.attach(by("A")).await.ok().unwrap();
    let mut far = p.far();
    let writer = tokio::spawn(async move { far.write_all(&bytes(1 << 20)).await.map(|()| far) });
    sleep(SEC).await;
    assert!(!writer.is_finished());
    drop(link);
    sleep(SEC).await;
    assert!(writer.is_finished());
}

// Программа не читает ввод, пока не выведет своё. Мутация: запись до конца (`writable().await` в
// цикле) → красный. Байт ввода потерян или повторён → красный.
#[tokio::test]
async fn session_input_does_not_block_output() {
    let d = TmpDir::new("both");
    let (f, g) = (d.join("f"), d.join("g"));
    let mut said = from_child(&f);
    let (hub, _p, _k) = sh(&format!(
        "stty raw -echo; echo R; dd if=/dev/zero bs=1k count=300 2>/dev/null; echo D >{0}; head -c 65536 >{1}; echo E >{0}; read x",
        f.display(),
        g.display()
    ));
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R\n").await;
    let typed = bytes(65536);
    assert!(a.link.input(Bytes::from(typed.clone())));
    for want in ["D", "E"] {
        let got = tokio::select! {
            l = line(&mut said) => l,
            () = async { while a.next().await.is_none() {} } => panic!("программа вышла"),
        };
        assert_eq!(got, want);
    }
    assert!(std::fs::read(&g).unwrap() == typed);
}

// Мутации: без предела; `queued + b > INPUT_MAX` → `>=`; отвергнутое принято частью → красный.
#[tokio::test]
async fn session_input_queue_capped_p3() {
    let d = TmpDir::new("cap");
    let f = d.join("f");
    let mut say = to_child(&f);
    let (hub, _p, _k) =
        sh(&format!("stty raw -echo; echo R; read x <{}; echo A; head -c {INPUT_MAX} | wc -c; read x; echo \"<$x>\"; read x", f.display()));
    let mut a = Win::new(&hub, by("A")).await;
    a.until("R").await;
    let part = Bytes::from(vec![b'.'; INPUT_MAX / 4]);
    let took: Vec<bool> = (0..5).map(|_| a.link.input(part.clone())).collect();
    assert_eq!(took, [true, true, true, true, false]);
    say.write_all(b"\n").await.unwrap();
    a.until(&format!("A\n{INPUT_MAX}\n")).await;
    a.say("ещё\n");
    a.until("<ещё>").await;
}

// Большая вставка памяти за собой не оставляет. Мутация: без `shrink_to` → красный.
#[tokio::test(start_paused = true)]
async fn session_input_memory_returned() {
    let mut p = Pair::new();
    let link = p.hub.attach(by("A")).await.ok().unwrap();
    let mut far = p.far();
    let typed = bytes(INPUT_MAX);
    assert!(link.input(Bytes::from(typed.clone())));
    let mut got = vec![0; INPUT_MAX];
    within("ввод", far.read_exact(&mut got)).await.unwrap();
    assert!(got == typed);
    assert!(link.flow.lock().input.capacity() <= CHUNK);
}
