//! Тесты перекачки туннеля и её окончания.

use super::*;

// RF 4: конец одной стороны закрывает обе, хотя другая открыта и молчит. Мутация: ждать конца
// обеих → красный.
#[tokio::test]
async fn tunnel_returns_when_one_side_ends() {
    for client_ends in [false, true] {
        let ((mut c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
        let mut t = Box::pin(tunnel((c, Bytes::new()), (m, Bytes::new()), &Entry::Public));
        stuck(&mut t).await;
        if client_ends {
            c_far.write_all(b"last").await.unwrap();
            drop(c_far);
            soon(t).await;
            reads(&mut m_far, "last").await;
            ends(&mut m_far).await;
        } else {
            m_far.write_all(b"last").await.unwrap();
            drop(m_far);
            soon(t).await;
            reads(&mut c_far, "last").await;
            ends(&mut c_far).await;
        }
    }
}

// Клиент не читает, запись ему встала, непрочитанное модуля лежит — а модуль закрыл сокет.
// Мутация: не следить за концом во время записи → туннель остаётся, красный.
#[tokio::test]
async fn tunnel_ends_with_module_while_client_does_not_read() {
    let ((mut c_far, c), (m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
    c.writable().await.unwrap();
    let before = fill(|b| c.try_write(b));
    let mut t = Box::pin(tunnel((c, Bytes::new()), (m, Bytes::new()), &Entry::Public));
    m_far.writable().await.unwrap();
    fill(|b| m_far.try_write(b));
    stuck(&mut t).await;
    drop(m_far);
    soon(t).await;
    let mut got = Vec::new();
    soon(c_far.read_to_end(&mut got)).await.unwrap();
    assert_eq!(got[..before.len()], before);
}

// То же с другой стороны: модуль не читает, клиент ушёл. Мутация та же → красный.
#[tokio::test]
async fn tunnel_ends_with_client_while_module_does_not_read() {
    let ((mut c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
    m.writable().await.unwrap();
    let before = fill(|b| m.try_write(b));
    let mut t = Box::pin(tunnel((c, Bytes::new()), (m, Bytes::new()), &Entry::Public));
    c_far.write_all(&[b'x'; 16 * 1024]).await.unwrap();
    stuck(&mut t).await;
    drop(c_far);
    soon(t).await;
    let mut got = Vec::new();
    soon(m_far.read_to_end(&mut got)).await.unwrap();
    assert_eq!(got[..before.len()], before);
}

// Вход кончился раньше, чем туннель открылся: ввод модулю не идёт. Порядок ветвей `select!` случаен —
// отсюда повторы. Мутация: внешний `select!` без `biased` → красный.
#[tokio::test]
async fn tunnel_gives_nothing_after_the_entry_ended() {
    let d = TmpDir::new("proxy");
    for _ in 0..64 {
        let (sessions, token, entry) = entered(&d);
        sessions.end(&token);
        let ((_c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
        soon(tunnel((c, Bytes::from(frame_of(2, 1))), (m, Bytes::new()), &entry)).await;
        ends(&mut m_far).await;
    }
}

// Никто не читает, обе записи встали — а вход кончился. Мутация: следить за входом только на чтении →
// туннель остаётся, красный.
#[tokio::test]
async fn tunnel_ends_with_the_entry_while_nobody_reads() {
    let d = TmpDir::new("proxy");
    let (sessions, token, entry) = entered(&d);
    let ((c_far, c), (m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
    for w in [c.writable().await, m.writable().await, c_far.writable().await, m_far.writable().await] {
        w.unwrap();
    }
    fill(|b| c.try_write(b));
    fill(|b| m.try_write(b));
    let mut t = Box::pin(tunnel((c, Bytes::new()), (m, Bytes::new()), &entry));
    fill(|b| c_far.try_write(b));
    fill(|b| m_far.try_write(b));
    stuck(&mut t).await;
    sessions.end(&token);
    soon(t).await;
}

// Модуль записал полный буфер и закрылся, а запись клиенту не встаёт (места у него больше):
// дошло всё, хотя бюджет задачи кончается посреди остатка. Обёртка оставляет от него на заход
// несколько единиц — чётно и нечётно, чтобы он кончился и на чтении, и на записи. Мутации: конец
// раньше записи; `poll_fn` вместо `select!` (без оглядки на бюджет) → остаток обрезан, красный.
#[tokio::test]
async fn tunnel_gives_rest_of_closed_module_while_client_accepts() {
    for burn in [120, 121] {
        let (m_far, mut m) = UnixStream::pair().unwrap();
        m_far.writable().await.unwrap();
        let sent = fill(|b| m_far.try_write(b));
        assert!(sent.len() > 100 * 1024, "{}", sent.len());
        drop(m_far);
        let (mut far, mut near) = tokio::io::duplex(sent.len() * 2);
        let (mut mr, _mw) = m.split();
        {
            let mut p = std::pin::pin!(pump(Bytes::new(), &mut mr, &mut near, |_| ()));
            let starved = std::future::poll_fn(|cx| {
                for _ in 0..burn {
                    if let Poll::Ready(unit) = coop::poll_proceed(cx) {
                        unit.made_progress();
                    }
                }
                p.as_mut().poll(cx)
            });
            soon(starved).await;
        }
        drop(near);
        let mut got = Vec::new();
        far.read_to_end(&mut got).await.unwrap();
        assert_eq!(got.len(), sent.len());
        assert_eq!(got, sent);
    }
}

// Модуль записал последнее и закрылся, пока клиент вводит: запись ввода падает, но последнее
// доходит. Порядок половин у `select!` случаен — отсюда повторы. Мутация: отказ записи — сразу
// конец туннеля → красный.
#[tokio::test]
async fn tunnel_gives_rest_of_closed_module_while_client_types() {
    for _ in 0..64 {
        let ((mut c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
        c_far.write_all(b"in").await.unwrap();
        m_far.write_all(b"last").await.unwrap();
        drop(m_far);
        soon(tunnel((c, Bytes::new()), (m, Bytes::new()), &Entry::Public)).await;
        reads(&mut c_far, "last").await;
    }
}
