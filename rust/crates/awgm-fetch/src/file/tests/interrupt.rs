use super::*;

#[tokio::test]
async fn file_max_by_length_and_stream() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("max"), body(1000));
    // По длине — до записи: сервер тело не шлёт, и ждать его не пришлось.
    let act = Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![]);
    let (port, _) = serve_once(p.server.clone(), act).await;
    let (code, why) = refused(&d.job(port, json!({"max": 999, "sha256": sha(&b)})), &p).await;
    assert!(code == 10 && why.contains("размер 1000 больше предела 999"), "{code} {why}");
    assert!(d.untouched(), "{:?}", d.ls());
    let (port, _) = serve_once(p.server.clone(), reply("200 OK", "Connection: close\r\n", &b)).await;
    let (code, why) = refused(&d.job(port, json!({"max": 999, "sha256": sha(&b)})), &p).await;
    assert!(code == 10 && why.contains("тело больше предела 999"), "{code} {why}");
    assert!(d.untouched(), "{:?}", d.ls());
    // Ровно предел — годен.
    let (port, _) = serve_once(p.server.clone(), reply("200 OK", "Connection: close\r\n", &b)).await;
    go(&d.job(port, json!({"max": 1000})), &p).await.0.unwrap();
    assert_eq!(d.read("a.bin"), b);
}

// B18. Мутации: оставить `.part` при нехватке места; отдать отказ записи как сетевой; не смотреть на
// отказ последней записи перед обрывом → красный.
#[tokio::test]
async fn file_no_space_is_13_and_frees_it() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("full"), body(1000));
    let mut cfg = RunConfig::new(p.roots.clone());
    cfg.test_no_space = true;
    for act in [ok(&b), torn(&b, 500)] {
        let (port, _) = serve_once(p.server.clone(), act).await;
        let e = run(&d.job(port, json!({"sha256": sha(&b)})), &cfg, &mut Vec::new(), std::future::pending()).await.unwrap_err();
        assert_eq!((e.code(), e.to_string().as_str()), (13, "временный файл: закончилось место"));
        assert!(d.untouched(), "{:?}", d.ls());
    }
}

/// Писатель, на строке с образцом отдающий итог функции.
struct At<'a>(&'static str, &'a dyn Fn() -> std::io::Result<()>);

impl Write for At<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if String::from_utf8_lossy(b).contains(self.0) {
            (self.1)()?;
        }
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// B18, B19: сверка сошлась. Мутации: стирать целый `.part`, когда закрыт stdout или отказал `rename`;
// беречь его и без места; отказ на `done` → красный.
#[tokio::test]
async fn file_broken_stdout_keeps_whole_part() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("stdout"), body(1000));
    let whole = || vec!["a.bin".to_owned(), part(&b)];
    let closed = || Err(ErrorKind::BrokenPipe.into());
    for at in ["download", "verify"] {
        // Тело идёт без длины: `download` одна — после всей загрузки.
        let (port, _) = serve_once(p.server.clone(), reply("200 OK", "Connection: close\r\n", &b)).await;
        let job = d.job(port, json!({"sha256": sha(&b)}));
        let e = run(&job, &RunConfig::new(p.roots.clone()), &mut At(at, &closed), std::future::pending()).await.unwrap_err();
        assert!(e.code() == 1 && e.to_string().starts_with("stdout:"), "{at}: {e}");
        assert_eq!((d.ls(), d.read("a.bin"), d.read(&part(&b))), (whole(), b"old".to_vec(), b.clone()), "{at}");
    }
    // Без суммы продолжать нечего.
    let (port, _) = serve_once(p.server.clone(), ok(&b)).await;
    run(&d.job(port, json!({})), &RunConfig::new(p.roots.clone()), &mut At("verify", &closed), std::future::pending()).await.unwrap_err();
    assert!(!d.at("a.bin.part").exists());
    // `out` нельзя заменить: за время загрузки на его месте появился каталог.
    std::fs::write(d.at(&part(&b)), &b).unwrap();
    let job = d.job(1, json!({"sha256": sha(&b), "size": 1000}));
    let swap = || std::fs::remove_file(d.at("a.bin")).and_then(|()| std::fs::create_dir(d.at("a.bin")));
    let e = run(&job, &RunConfig::new(p.roots.clone()), &mut At("verify", &swap), std::future::pending()).await.unwrap_err();
    assert!(e.code() == 1 && e.to_string().starts_with("out:"), "{e}");
    assert_eq!((d.ls(), d.read(&part(&b))), (whole(), b.clone()));
    std::fs::remove_dir(d.at("a.bin")).unwrap();
    // Нет места — и целый не остаётся.
    let full = || Err(std::io::Error::from_raw_os_error(libc::ENOSPC));
    let e = run(&job, &RunConfig::new(p.roots.clone()), &mut At("verify", &full), std::future::pending()).await.unwrap_err();
    assert_eq!((e.code(), d.ls()), (13, vec![]));
    // Файл встал на место — отказа нет, и `done` не прочитан.
    std::fs::write(d.at(&part(&b)), &b).unwrap();
    run(&job, &RunConfig::new(p.roots.clone()), &mut At("done", &closed), std::future::pending()).await.unwrap();
    assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b));
}

// B10, B19. Мутации: заголовки запроса — и на другой узел; `Range` терять вместе с ними → красный.

#[tokio::test]
async fn file_silence_keeps_part() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("idle"), body(1000));
    let (port, _) = serve_once(p.server.clone(), Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), b[..100].to_vec())).await;
    let mut job = d.job(port, json!({"sha256": sha(&b)}));
    assert_eq!((job.http.timeout, job.idle), (Duration::from_secs(15), Duration::from_secs(30)));
    job.idle = Duration::from_millis(300);
    assert_eq!(refused(&job, &p).await, (10, "localhost: таймаут".to_owned()));
    assert_eq!((d.read("a.bin"), d.read(&part(&b))), (b"old".to_vec(), b[..100].to_vec()));
}

/// Первая строка хода — сигнал.
struct OnStep(Option<oneshot::Sender<()>>);

impl Write for OnStep {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

// B19, B21: SIGTERM посреди тела. Мутация: не слушать `stop` → тест не кончается; `.part` — одинаково
// с суммой и без → красный.
#[tokio::test]
async fn file_stop_keeps_part_only_with_sha() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("stop"), body(1000));
    for with_sha in [false, true] {
        let (port, _) = serve_once(p.server.clone(), Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), b[..100].to_vec())).await;
        let (tx, rx) = oneshot::channel();
        let job = d.job(port, if with_sha { json!({"sha256": sha(&b)}) } else { json!({}) });
        let stop = async {
            let _ = rx.await;
        };
        let e = run(&job, &RunConfig::new(p.roots.clone()), &mut OnStep(Some(tx)), stop).await.unwrap_err();
        assert_eq!((e.code(), e.to_string().as_str()), (10, "прервано"));
        assert_eq!(d.read("a.bin"), b"old");
        assert_eq!(d.at(&part(&b)).exists(), with_sha);
        assert_eq!(d.ls().len(), 1 + usize::from(with_sha), "{:?}", d.ls());
    }
}

// Мутации: не проверять `out` до сети → код 10 (узел не отвечает); проверять цель ссылки → красный.
