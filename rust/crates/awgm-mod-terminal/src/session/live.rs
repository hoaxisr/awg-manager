//! Живой сеанс: программа, буфер вывода и соединение окна.

use super::*;

pub(super) struct Session {
    sid: String,
    pty: Pty,
    child: Child,
    size: Size,
    ring: Ring,
    modes: Modes,
    flow: Arc<Flow>,
    conn: Option<Conn>,
    /// Сколько соединений было; номер живого — последний.
    conns: u64,
    idle: Duration,
    /// Когда закрыть сеанс; есть, только пока нет соединения.
    idle_at: Option<Instant>,
}

/// Сторона владельца у соединения окна.
struct Conn {
    client: String,
    out: mpsc::UnboundedSender<Out>,
    gone: oneshot::Sender<Gone>,
}

/// Чем кончился сеанс, если его не закрыли командой.
pub(super) enum End {
    Exit(Exit),
    Idle,
}

impl Session {
    pub(super) fn start(cfg: &Cfg, size: Size) -> Result<Session, Refuse> {
        let sid = new_sid().map_err(|e| Refuse::Spawn(format!("/dev/urandom: {e}")))?;
        let (pty, child) = (cfg.open)(size)?;
        Ok(Session {
            sid,
            pty,
            child,
            size,
            ring: Ring::new(),
            modes: Modes::new(),
            flow: Arc::default(),
            conn: None,
            conns: 0,
            idle: cfg.idle,
            idle_at: None,
        })
    }

    /// Работает, пока программа не вышла и не кончился срок. Ожидание снимается без потерь: всё
    /// состояние — в `self`.
    pub(super) async fn run(&mut self) -> End {
        loop {
            self.settle();
            let room = self.room();
            let typed = !self.flow.lock().input.is_empty();
            tokio::select! {
                status = self.child.wait() => return End::Exit(status.expect("потомка подбирает только модуль").into()),
                () = until(self.idle_at) => return End::Idle,
                () = self.flow.changed.notified() => {}
                () = self.pty.writable(), if typed => self.write(),
                () = self.pty.readable(), if room > 0 => {
                    self.read(room);
                }
            }
            // Готовность терминала tokio в бюджет задачи не засчитывает: без уступки при непрерывном
            // выводе не работали бы ни команды, ни остальные задачи рантайма.
            tokio::task::yield_now().await;
        }
    }

    /// Обрыв соединения и новый размер окна, оставленные в `flow`.
    fn settle(&mut self) {
        let size = {
            let mut s = self.flow.lock();
            if s.conn.is_none() && self.conn.take().is_some() {
                self.idle_at = Some(Instant::now() + self.idle);
            }
            s.size.take()
        };
        if let Some(size) = size {
            self.resize(size);
        }
    }

    /// Отказ терминала сеанс не трогает.
    fn resize(&mut self, size: Size) {
        let _ = self.pty.resize(size);
        self.size = size;
    }

    /// Сколько вывода можно прочитать: без окна — сколько угодно (B12), с ним неподтверждённое не
    /// больше буфера (B26).
    fn room(&self) -> usize {
        if self.conn.is_none() {
            return RING;
        }
        let s = self.flow.lock();
        RING - (s.sent - s.acked) as usize
    }

    /// Одно чтение, не больше `max` байт: в буфер и окну. 0 — сейчас читать нечего.
    fn read(&mut self, max: usize) -> usize {
        let mut buf = [0; CHUNK];
        let Ok(n) = self.pty.try_read(&mut buf[..max.min(CHUNK)]) else { return 0 };
        self.ring.push(&buf[..n]);
        self.modes.feed(&buf[..n]);
        if let Some(c) = &self.conn {
            // Сначала счёт: подтверждение может прийти сразу.
            self.flow.lock().sent = self.ring.end();
            let _ = c.out.send(Out::Bytes(Bytes::copy_from_slice(&buf[..n])));
        }
        n
    }

    fn write(&mut self) {
        let mut s = self.flow.lock();
        if let Ok(n) = self.pty.try_write(s.input.as_slices().0) {
            s.input.drain(..n);
        }
        if s.input.is_empty() {
            // Память большой вставки не остаётся до конца сеанса.
            s.input.shrink_to(CHUNK);
        }
    }

    pub(super) fn attach(&mut self, a: Attach) -> Result<Link, Refuse> {
        self.settle();
        let foreign = self.conn.as_ref().is_some_and(|c| c.client != a.client);
        if foreign && !a.takeover {
            return Err(Refuse::Busy);
        }
        if let Some(old) = self.conn.take() {
            let _ = old.gone.send(Gone::TakenOver);
        }

        let have = a.have.filter(|&n| a.sid.as_ref() == Some(&self.sid) && self.ring.from(n).is_some());
        let reset = have.is_none();
        let from = have.unwrap_or_else(|| self.ring.fresh_start());
        let pre = if reset { self.modes.prelude() } else { String::new() };
        let (out, out_rx) = mpsc::unbounded_channel();
        let (gone, gone_rx) = oneshot::channel();
        let (head, tail) = self.ring.from(from).expect("байт в буфере");
        for part in head.chunks(PART).chain(tail.chunks(PART)) {
            let _ = out.send(Out::Bytes(Bytes::copy_from_slice(part)));
        }
        self.conns += 1;
        {
            let mut s = self.flow.lock();
            s.conn = Some(self.conns);
            s.sent = self.ring.end();
            s.acked = from;
        }
        self.conn = Some(Conn { client: a.client, out, gone });
        self.idle_at = None;
        if reset && a.size == self.size {
            // Размер прежний — SIGWINCH сам не придёт (B23). Отказ — как у `resize`.
            let _ = self.pty.winch();
        } else {
            self.resize(a.size);
        }
        log::info(if foreign { "перехват" } else { "подключение" });
        Ok(Link {
            hello: Hello { sid: self.sid.clone(), from, to: self.ring.end(), reset, pre },
            out: out_rx,
            gone: gone_rx,
            conn: self.conns,
            flow: self.flow.clone(),
        })
    }

    pub(super) fn closable(&mut self, sid: &str, client: &str) -> bool {
        self.settle();
        self.sid == sid && self.conn.as_ref().is_none_or(|c| c.client == client)
    }

    /// Программа вышла (B13). Остаток вывода — мимо окна подтверждений, но с пределом: терминал
    /// может держать задача, которая пишет без конца.
    pub(super) fn exited(mut self, exit: Exit) {
        let mut left = RING;
        while left > 0 {
            match self.read(left) {
                0 => break,
                n => left -= n,
            }
        }
        self.flow.lock().conn = None;
        if let Some(c) = self.conn {
            let _ = c.out.send(Out::Exit(exit));
        }
        ended(exit, "выход оболочки");
    }

    /// Повесить трубку (B14); `gone` — что сказать окну.
    pub(super) async fn hangup(mut self, gone: Option<Gone>, why: &str, bound: Duration) {
        self.flow.lock().conn = None;
        if let (Some(c), Some(gone)) = (self.conn.take(), gone) {
            let _ = c.gone.send(gone);
        }
        ended(pty::hangup(self.pty, &mut self.child, bound).await, why);
    }
}

fn ended(exit: Exit, why: &str) {
    let (what, n) = match exit {
        Exit::Code(n) => ("код", n),
        Exit::Signal(n) => ("сигнал", n),
    };
    log::info(format_args!("сеанс завершён: {what} {n}, причина: {why}"));
}

/// 16 случайных байт, 32 знака hex.
fn new_sid() -> io::Result<String> {
    let mut b = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(format!("{:032x}", u128::from_ne_bytes(b)))
}
