//! Счёт паролей (П7): один за раз и вне рантайма — счёт занимает поток до секунд и мегабайты памяти.

use std::io;
use std::sync::Arc;

use argon2::{Algorithm, Argon2, Block, Params, Version};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use zeroize::Zeroizing;

use super::shadow::{self, Checked, ShadowFiles};

/// Пределы параметров Argon2id, которые задаёт роутер; сейчас он отдаёт 8 КиБ и 2 прохода.
pub const ARGON_MEM_MAX_KIB: u32 = 65_536;
pub const ARGON_ITER_MAX: u32 = 4;

#[derive(Debug, PartialEq, Eq)]
pub enum KdfError {
    /// Параметры вне пределов: своих или самого Argon2.
    TooCostly,
    /// Счёт занял бы больше половины свободной памяти или её размер неизвестен.
    MemoryShort,
}

#[derive(Clone)]
pub struct Kdf {
    one: Arc<Semaphore>,
    /// `/proc/meminfo`; у тестов — свой текст.
    meminfo: fn() -> io::Result<String>,
    #[cfg(test)]
    probe: Arc<tests::Probe>,
}

impl Kdf {
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 8"))]
    pub fn new() -> Kdf {
        Kdf {
            one: Arc::new(Semaphore::new(1)),
            meminfo: || std::fs::read_to_string("/proc/meminfo"),
            #[cfg(test)]
            probe: Arc::new(tests::Probe::new()),
        }
    }

    /// Ключ x-ndw4: Argon2id 1.3, одна дорожка, 64 байта. В `Box`: из потока счёта к вызывающему переезжает
    /// указатель, а не байты ключа — их копии никто бы не затёр.
    pub async fn argon2id(&self, password: Zeroizing<Vec<u8>>, salt: [u8; 16], iter: u32, mem_kib: u32) -> Result<Box<Zeroizing<[u8; 64]>>, KdfError> {
        if mem_kib > ARGON_MEM_MAX_KIB || iter > ARGON_ITER_MAX {
            return Err(KdfError::TooCostly);
        }
        // Ноль проходов и память меньше 8 КиБ отвергает сам Argon2.
        let params = Params::new(mem_kib, iter, 1, Some(64)).map_err(|_| KdfError::TooCostly)?;
        let turn = self.turn().await;
        // Своя очередь подошла: предыдущий счёт память уже отдал.
        let free = (self.meminfo)().ok().and_then(|t| mem_available_kib(&t));
        if free.is_none_or(|free| mem_kib > free / 2) {
            return Err(KdfError::MemoryShort);
        }
        self.count(turn, move || {
            let mut blocks = Zeroizing::new(Vec::new());
            blocks.try_reserve_exact(params.block_count()).map_err(|_| KdfError::MemoryShort)?;
            blocks.resize(params.block_count(), Block::new());
            let mut key = Box::new(Zeroizing::new([0; 64]));
            Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
                .hash_password_into_with_memory(&password, &salt, &mut **key, blocks.as_mut_slice())
                .expect("длины соли, ключа и памяти постоянны");
            Ok(key)
        })
        .await
    }

    /// `shadow::check` в общей очереди счёта.
    #[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 8"))]
    pub async fn shadow(&self, files: ShadowFiles, login: String, password: Zeroizing<Vec<u8>>) -> Checked {
        let turn = self.turn().await;
        self.count(turn, move || shadow::check(&files, &login, &password)).await
    }

    async fn turn(&self) -> OwnedSemaphorePermit {
        self.one.clone().acquire_owned().await.expect("семафор не закрывается")
    }

    /// Очередь держит само замыкание: вызывающий, брошенный посреди счёта (клиент ушёл), её не отдаёт —
    /// счёт прервать нельзя, и второй пошёл бы рядом с ним.
    async fn count<T: Send + 'static>(&self, turn: OwnedSemaphorePermit, f: impl FnOnce() -> T + Send + 'static) -> T {
        #[cfg(test)]
        let probe = self.probe.clone();
        let counted = tokio::task::spawn_blocking(move || {
            let _turn = turn;
            #[cfg(test)]
            let _inside = probe.enter();
            f()
        });
        counted.await.expect("счёт не отменяется и не паникует")
    }
}

/// `MemAvailable` из `/proc/meminfo`, КиБ.
fn mem_available_kib(meminfo: &str) -> Option<u32> {
    meminfo.lines().find_map(|l| l.strip_prefix("MemAvailable:"))?.trim().strip_suffix(" kB")?.parse().ok()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use std::collections::VecDeque;
    use std::future::{Future, poll_fn};
    use std::pin::Pin;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use std::sync::mpsc;
    use std::task::Poll;
    use std::thread::ThreadId;
    use tokio::sync::Notify;

    /// Наблюдатель счёта: сколько начато, сколько шло разом, заслон на пути.
    pub(in crate::auth) struct Probe {
        home: ThreadId,
        gates: Mutex<VecDeque<mpsc::Receiver<()>>>,
        started: AtomicUsize,
        inside: AtomicUsize,
        most: AtomicUsize,
        arrived: Notify,
    }

    pub(super) struct Inside(Arc<Probe>);

    impl Drop for Inside {
        fn drop(&mut self) {
            self.0.inside.fetch_sub(1, SeqCst);
        }
    }

    impl Probe {
        /// Поток создателя — поток рантайма теста: счёту на нём не место.
        pub(super) fn new() -> Probe {
            Probe {
                home: std::thread::current().id(),
                gates: Mutex::default(),
                started: AtomicUsize::new(0),
                inside: AtomicUsize::new(0),
                most: AtomicUsize::new(0),
                arrived: Notify::new(),
            }
        }

        pub(super) fn enter(self: Arc<Self>) -> Inside {
            // До заслона: на потоке рантайма он повис бы навсегда.
            assert_ne!(std::thread::current().id(), self.home, "счёт на потоке рантайма");
            self.started.fetch_add(1, SeqCst);
            let inside = Inside(self.clone());
            self.most.fetch_max(self.inside.fetch_add(1, SeqCst) + 1, SeqCst);
            self.arrived.notify_one();
            let gate = self.gates.lock().unwrap().pop_front();
            if let Some(gate) = gate {
                // Отправитель брошен (тест упал) — заслона нет.
                let _ = gate.recv();
            }
            inside
        }
    }

    impl Kdf {
        /// Сколько счётов начато.
        pub(in crate::auth) fn started(&self) -> usize {
            self.probe.started.load(SeqCst)
        }

        /// Первый счёт встанет до сообщения в отправитель, следующие идут свободно.
        fn gated() -> (Kdf, mpsc::Sender<()>) {
            let (kdf, (tx, rx)) = (Kdf::new(), mpsc::channel());
            kdf.probe.gates.lock().unwrap().push_back(rx);
            (kdf, tx)
        }

        fn with_meminfo(meminfo: fn() -> io::Result<String>) -> Kdf {
            Kdf { meminfo, ..Kdf::new() }
        }
    }

    fn password() -> Zeroizing<Vec<u8>> {
        Zeroizing::new(b"correct horse".to_vec())
    }

    async fn argon(kdf: &Kdf, iter: u32, mem_kib: u32) -> Result<Box<Zeroizing<[u8; 64]>>, KdfError> {
        kdf.argon2id(password(), *b"fedcba9876543210", iter, mem_kib).await
    }

    /// Один поток рантайма и два — счёта.
    fn block_on(f: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(2).build().unwrap().block_on(f);
    }

    async fn poll_once<F: Future>(f: &mut Pin<Box<F>>) {
        assert!(poll_fn(|cx| Poll::Ready(f.as_mut().poll(cx).is_pending())).await);
    }

    /// Всё, что отдано пулу раньше, уже исполнено: потоков два, один стоит на заслоне, второй берёт
    /// задачи по порядку.
    async fn pool_passed() {
        tokio::task::spawn_blocking(|| ()).await.unwrap();
    }

    // RF 6. Мутации: счёт без `spawn_blocking` → «счёт на потоке рантайма»; без семафора → начато 2,
    // красный.
    #[test]
    fn kdf_runs_one_at_a_time_off_runtime() {
        block_on(async {
            let (kdf, gate) = Kdf::gated();
            let mut first = Box::pin(argon(&kdf, 1, 8));
            poll_once(&mut first).await;
            kdf.probe.arrived.notified().await;
            // Рантайм идёт, пока первый счёт стоит.
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            let mut second = Box::pin(argon(&kdf, 1, 8));
            poll_once(&mut second).await;
            pool_passed().await;
            assert_eq!(kdf.started(), 1, "второй счёт начался при первом");
            gate.send(()).unwrap();
            assert!(first.await.is_ok() && second.await.is_ok());
            assert_eq!((kdf.started(), kdf.probe.most.load(SeqCst)), (2, 1));
        });
    }

    // RF 6. Мутация: разрешение в async-обёртке, а не в замыкании → красный.
    #[test]
    fn kdf_dropped_caller_keeps_permit() {
        block_on(async {
            let (kdf, gate) = Kdf::gated();
            let mut first = Box::pin(argon(&kdf, 1, 8));
            poll_once(&mut first).await;
            kdf.probe.arrived.notified().await;
            drop(first);
            let mut second = Box::pin(argon(&kdf, 1, 8));
            poll_once(&mut second).await;
            pool_passed().await;
            assert_eq!(kdf.started(), 1, "второй счёт начался при брошенном первом");
            gate.send(()).unwrap();
            assert!(second.await.is_ok());
            assert_eq!((kdf.started(), kdf.probe.most.load(SeqCst)), (2, 1));
        });
    }

    // RF 6. Мутация: сравнение со всей свободной памятью → красный.
    #[tokio::test]
    async fn kdf_refuses_when_memory_short() {
        let short: [fn() -> io::Result<String>; 5] = [
            || Ok("MemTotal: 512 kB\nMemAvailable: 100 kB\n".to_owned()),
            || Ok("MemTotal: 512000 kB\nMemFree: 512000 kB\n".to_owned()),
            || Ok("MemAvailable: много kB\n".to_owned()),
            || Ok(String::new()),
            || Err(io::ErrorKind::NotFound.into()),
        ];
        for (i, meminfo) in short.into_iter().enumerate() {
            let kdf = Kdf::with_meminfo(meminfo);
            assert_eq!(argon(&kdf, 1, 64).await, Err(KdfError::MemoryShort), "{i}");
            assert_eq!(kdf.started(), 0, "{i}");
            // Очередь отказ не держит.
            assert_eq!(kdf.one.available_permits(), 1, "{i}");
        }
        // Ровно половина — хватает.
        let kdf = Kdf::with_meminfo(short[0]);
        assert!(argon(&kdf, 1, 50).await.is_ok());
        assert_eq!(kdf.started(), 1);
    }

    #[test]
    fn kdf_mem_available_parses_proc_meminfo() {
        let sample = "MemTotal:         252188 kB\nMemFree:           28652 kB\nMemAvailable:     101244 kB\nBuffers:           12180 kB\n";
        assert_eq!(mem_available_kib(sample), Some(101_244));
        assert!(mem_available_kib(&std::fs::read_to_string("/proc/meminfo").unwrap()).is_some());
    }

    // Мутации: снять предел памяти; снять предел проходов → красный.
    #[tokio::test]
    async fn kdf_costly_params_refused() {
        let kdf = Kdf::new();
        for (iter, mem) in [(1, ARGON_MEM_MAX_KIB + 1), (ARGON_ITER_MAX + 1, 8), (1, u32::MAX), (u32::MAX, 8), (0, 8), (1, 0), (1, 7)] {
            assert_eq!(argon(&kdf, iter, mem).await, Err(KdfError::TooCostly), "{iter} {mem}");
        }
        assert_eq!(kdf.started(), 0);
        assert!(argon(&kdf, ARGON_ITER_MAX, 8).await.is_ok(), "предел включён");
    }

    // Мутация: `shadow::check` мимо `count` → красный.
    #[tokio::test]
    async fn kdf_shadow_counts_in_the_same_queue() {
        let d = TmpDir::new("kdf-shadow");
        std::fs::write(d.join("shadow"), "root:$1$saltstr$xCG7.tBSa9CJbD9lBlLuj.:1::::::\n").unwrap();
        let kdf = Kdf::new();
        let check = |p: &[u8]| kdf.shadow(ShadowFiles { shadow: d.join("shadow"), passwd: d.join("passwd") }, "root".to_owned(), Zeroizing::new(p.to_vec()));
        assert_eq!(check(b"correct horse").await, Checked::Ok);
        assert_eq!(check(b"wrong").await, Checked::Rejected);
        assert_eq!(kdf.started(), 2);
    }
}
