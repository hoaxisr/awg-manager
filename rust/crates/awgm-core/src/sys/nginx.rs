//! Долгие закачки (B26): nginx прошивки рвёт запрос, если клиент 60 с не шлёт тело. Поверх `comp_off.conf`
//! (он в `location /` каждой публикации) монтируется наша копия с `client_body_timeout`; действует на все
//! публикации роутера и живёт до перезагрузки. Своё монтирование — по имени копии в его корне: чужое (у 2.x
//! копия названа иначе) не снимается, и поверх него не монтируем.
// `Nginx::new` зовёт `serve` — следующая задача плана.
#![cfg_attr(not(test), expect(dead_code))]

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::exec::{Cmd, MOUNT, NGINX, Runner, UMOUNT};

const CONF: &str = "/etc/nginx/comp_off.conf";
const COPY: &str = "nginx-comp-off.conf";
const LINE: &[u8] = b"client_body_timeout 3600s;\n";
const DIRECTIVE: &str = "client_body_timeout";

pub struct Nginx {
    /// `/`.
    root: PathBuf,
    /// Каталог копии — `/var/run/awgm-core`: живёт столько же, сколько монтирование.
    run: PathBuf,
    runner: Arc<dyn Runner>,
}

impl Nginx {
    pub fn new(root: PathBuf, run: PathBuf, runner: Arc<dyn Runner>) -> Nginx {
        Nginx { root, run, runner }
    }

    /// Привести правку к `want`. Менять нечего — ни одной команды. Зовущий не пускает два вызова разом.
    pub async fn sync(&self, want: bool) -> Result<(), String> {
        let conf = self.root.join(&CONF[1..]);
        let orig = match std::fs::read(&conf) {
            // Нет nginx прошивки — править нечего.
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            r => r.map_err(|e| format!("{CONF}: {e}"))?,
        };
        let info = std::fs::read_to_string(self.root.join("proc/self/mountinfo")).map_err(|e| format!("mountinfo: {e}"))?;
        // Корень и точка — 4-е и 5-е поля; действует верхнее монтирование, оно последнее.
        let top = info.lines().rev().find_map(|l| {
            let mut f = l.split(' ').skip(3);
            let root = f.next()?;
            (f.next()? == CONF).then_some(root)
        });
        // Копию стёрли из-под монтирования — ядро дописывает к корню `//deleted`.
        let ours = top.map(|r| r.trim_end_matches("//deleted").ends_with(&format!("/{COPY}")));
        match (want, ours) {
            (true, None) => self.mount(orig, &conf).await,
            // `orig` прочитан сквозь чужое монтирование: срок в нём есть — закачки уже долгие.
            (true, Some(false)) if !String::from_utf8_lossy(&orig).contains(DIRECTIVE) => Err(format!("{CONF} подменён другой программой")),
            (false, Some(true)) => {
                self.umount(&conf).await?;
                self.run(NGINX, &["-s", "reload"]).await
            }
            _ => Ok(()),
        }
    }

    async fn mount(&self, mut text: Vec<u8>, conf: &Path) -> Result<(), String> {
        if !text.is_empty() && !text.ends_with(b"\n") {
            text.push(b'\n');
        }
        text.extend_from_slice(LINE);
        let copy = self.run.join(COPY);
        std::fs::create_dir_all(&self.run).and_then(|()| std::fs::write(&copy, text)).map_err(|e| format!("{}: {e}", copy.display()))?;
        self.run(MOUNT, &["--bind", &copy.to_string_lossy(), &conf.to_string_lossy()]).await?;
        let taken = async {
            self.run(NGINX, &["-t"]).await?;
            self.run(NGINX, &["-s", "reload"]).await
        };
        // Оставшееся монтирование следующий вызов принял бы за действующее.
        if let Err(e) = taken.await {
            self.umount(conf).await.map_err(|u| format!("{e}; {u}"))?;
            return Err(e);
        }
        Ok(())
    }

    async fn umount(&self, conf: &Path) -> Result<(), String> {
        self.run(UMOUNT, &[&conf.to_string_lossy()]).await
    }

    async fn run(&self, program: &'static str, args: &[&str]) -> Result<(), String> {
        let cmd = Cmd { program, args: args.iter().map(|a| (*a).to_owned()).collect(), stdin: None };
        self.runner.run(&cmd).await.map(drop).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::sys::exec::{Recorder, Reply};
    use crate::testutil::TmpDir;

    const FIRMWARE: &str = "gzip off;\nzstd off;\n";

    fn mounted(root: &Path, copy: &str) {
        let line = format!("22 1 0:2 / / rw - squashfs /dev/root ro\n40 22 0:15 /run/{copy} {CONF} rw shared:1 - tmpfs tmpfs rw\n");
        std::fs::write(root.join("proc/self/mountinfo"), line).unwrap();
    }

    /// Прошивка с nginx в `root`; `mount` и `umount` фейка правят `mountinfo`. `broken` — отказы по аргументам.
    pub(crate) fn firmware(root: &Path, broken: &[&str]) -> (Nginx, Arc<Recorder>) {
        for dir in ["etc/nginx", "proc/self"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        std::fs::write(root.join(&CONF[1..]), FIRMWARE).unwrap();
        std::fs::write(root.join("proc/self/mountinfo"), "").unwrap();
        let rec = Arc::new(Recorder::default());
        let r = root.to_owned();
        rec.rule("--bind", Reply::Call(Box::new(move || mounted(&r, COPY))));
        for args in broken {
            rec.rule(args, Reply::FailWith("boom"));
        }
        // Остальное с путём конфига — `umount`.
        let r = root.to_owned();
        rec.rule("comp_off.conf", Reply::Call(Box::new(move || std::fs::write(r.join("proc/self/mountinfo"), "").unwrap())));
        (Nginx::new(root.to_owned(), root.join("run"), rec.clone()), rec)
    }

    fn mount_line(root: &Path) -> String {
        format!("mount --bind {0}/run/{COPY} {0}{CONF}", root.display())
    }

    const TEST: &str = "/usr/sbin/nginx -t";
    const RELOAD: &str = "/usr/sbin/nginx -s reload";

    // Мутации: `reload` до `-t`; копия без строк прошивки.
    #[tokio::test]
    async fn nginx_mounts_copy_and_reloads() {
        let d = TmpDir::new("nginx");
        let (n, rec) = firmware(&d, &[]);
        n.sync(true).await.unwrap();
        assert_eq!(rec.lines(), [mount_line(&d), TEST.into(), RELOAD.into()]);
        assert_eq!(std::fs::read_to_string(d.join("run").join(COPY)).unwrap(), format!("{FIRMWARE}client_body_timeout 3600s;\n"));
    }

    // Мутации: оставить монтирование — после `-t`; после `reload`.
    #[tokio::test]
    async fn nginx_failed_test_unmounts() {
        for (broken, cmds) in [("-t", 3), ("reload", 4)] {
            let d = TmpDir::new("nginx");
            let (n, rec) = firmware(&d, &[broken]);
            let e = n.sync(true).await.unwrap_err();
            assert!(e.contains("boom"), "{e}");
            let lines = rec.lines();
            assert_eq!((lines.len(), lines.last().unwrap()), (cmds, &format!("umount {}{CONF}", d.display())), "{broken}");
            assert_eq!(std::fs::read_to_string(d.join("proc/self/mountinfo")).unwrap(), "");
        }
    }

    // Мутации: всякое монтирование — своё; поверх чужого монтируется своё; о чужом без срока молчать; ошибка и при
    // чужом сроке.
    #[tokio::test]
    async fn nginx_foreign_mount_untouched() {
        let d = TmpDir::new("nginx");
        let (n, rec) = firmware(&d, &[]);
        mounted(&d, "nginx-body-timeout.conf");
        assert!(n.sync(true).await.unwrap_err().contains("другой программой"));
        n.sync(false).await.unwrap();
        std::fs::write(d.join(&CONF[1..]), [FIRMWARE.as_bytes(), LINE].concat()).unwrap();
        for want in [true, false] {
            n.sync(want).await.unwrap();
        }
        assert_eq!(rec.lines(), Vec::<String>::new());
    }

    // Мутация: не читать `mountinfo` → вторые команды.
    #[tokio::test]
    async fn nginx_repeat_is_noop() {
        let d = TmpDir::new("nginx");
        let (n, rec) = firmware(&d, &[]);
        n.sync(true).await.unwrap();
        n.sync(true).await.unwrap();
        assert_eq!(rec.lines().len(), 3);
    }

    // Мутации: не читать `mountinfo`; `//deleted` — чужое; без файла прошивки — ошибка.
    #[tokio::test]
    async fn nginx_unmounts_only_own() {
        let d = TmpDir::new("nginx");
        let (n, rec) = firmware(&d, &[]);
        n.sync(false).await.unwrap();
        assert_eq!(rec.lines(), Vec::<String>::new());
        mounted(&d, &format!("{COPY}//deleted"));
        n.sync(false).await.unwrap();
        assert_eq!(rec.lines(), [format!("umount {}{CONF}", d.display()), RELOAD.into()]);
        std::fs::remove_file(d.join(&CONF[1..])).unwrap();
        for want in [true, false] {
            n.sync(want).await.unwrap();
        }
        assert_eq!(rec.lines().len(), 2);
    }
}
