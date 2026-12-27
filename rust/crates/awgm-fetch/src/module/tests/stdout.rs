use super::*;

/// Писатель, отказывающий сразу; считает обращения.
struct Broken(Rc<Cell<u32>>);
impl Write for Broken {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        self.0.set(self.0.get() + 1);
        Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe))
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn module_stdout_failure_stops_download() {
    let b = body(1 << 20);
    let p = pki(Validity::Ok);
    // Тишина ограничена 10 с (не короче: под нагрузкой кусок может прийти не сразу).
    // Сервер отдал больше 5 % и замолчал: при докачке упёрлись бы в тишину (код 10),
    // при остановке по ошибке stdout — код 1.
    let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", b.len());
    let (port, _) = serve_once(p.server, Act::Stall(head, b[..100 << 10].to_vec())).await;
    let a = Tmp::new("m-stdout");
    let calls = Rc::new(Cell::new(0));
    let e = run(req(url(port), &a, None, None), &Opts { idle_timeout: std::time::Duration::from_secs(10), ..Opts::new(p.roots) }, &mut Broken(calls.clone())).await.unwrap_err();
    assert_eq!(e.code(), 1, "{e:?}");
    assert!(e.to_string().starts_with("stdout:"), "{e}");
    assert_eq!(calls.get(), 1);
    assert!(!a.0.exists() && !part_path(&a.0).exists());
}

/// Писатель, отказывающий на куске, где есть `needle`.
struct FailOn(&'static str);
impl Write for FailOn {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        if String::from_utf8_lossy(b).contains(self.0) { Err(std::io::Error::from(std::io::ErrorKind::BrokenPipe)) } else { Ok(b.len()) }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn module_stdout_failure_after_unpack_removes_dir() {
    // Обрыв на итоговой `unpack` и на `done`: распаковка закончена, но `dir` убирается.
    for needle in ["unpack", "done"] {
        let b = pack(needle, 300);
        let src = Tmp::new(&format!("m-tail-src-{needle}"));
        std::fs::write(&src.0, &b).unwrap();
        let a = Tmp::new("m-tail-arc");
        let d = Tmp::new(&format!("m-tail-dir-{needle}"));
        let r = with_dir(req(Source::File(src.0.clone()), &a, None, None), &d);
        let e = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut FailOn(needle)).await.unwrap_err();
        assert_eq!(e.code(), 1, "{needle}: {e:?}");
        assert!(e.to_string().starts_with("stdout:"), "{e}");
        assert!(!d.0.exists(), "{needle}: dir остался");
        assert_eq!(std::fs::read(&src.0).unwrap(), b);
    }
    // Чужой существовавший `dir` не трогается: отказ раньше, чем что-то создано.
    let b = pack("tail-keep", 10);
    let src = Tmp::new("m-keep-src");
    std::fs::write(&src.0, &b).unwrap();
    let a = Tmp::new("m-keep-arc");
    let d = Tmp::new("m-keep-dir");
    std::fs::create_dir(&d.0).unwrap();
    std::fs::write(d.0.join("keep"), "mine").unwrap();
    run(with_dir(req(Source::File(src.0.clone()), &a, None, None), &d), &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err();
    assert_eq!(std::fs::read(d.0.join("keep")).unwrap(), b"mine");
}
