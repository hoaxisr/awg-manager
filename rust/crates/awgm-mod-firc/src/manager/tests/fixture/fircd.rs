//! Фальшивые `fircd`, `S99firc` и пакет под временным корнем.

use super::*;
use std::fs;

impl Fx {
    pub(in crate::manager::tests) fn default_s99(&self) {
        let running = self.d.join("s99_running");
        let service = self.d.join("s99_service");
        let body = format!(
            "printf '%s\\n' \"$$ $*\" >> '{}'\n\
             mode=$(cat '{}/s99_mode' 2>/dev/null || true)\n\
             case \"$1\" in\n\
               stop)\n\
                 case \"$mode\" in\n\
                   stop-fail) echo 'stop failed http://secret/x' >&2; exit 255 ;;\n\
                   stop-hang) trap '' TERM; while :; do sleep 0.05; done ;;\n\
                 esac\n\
                 if [ -e '{}' ]; then rm -f '{}'; printf 'stopped\\n' >> '{}'; fi\n\
                 exit 0 ;;\n\
               start|restart)\n\
                 case \"$mode\" in\n\
                   start-fail) echo 'start failed http://secret/y' >&2; exit 255 ;;\n\
                   start-hang) sleep 1 ;;\n\
                 esac\n\
                 if [ \"$1\" = start ] && [ -e '{}' ]; then\n\
                   printf 'already running.\\n' >> '{}'\n\
                   exit 0\n\
                 fi\n\
                 rm -f '{}'\n\
                 : > '{}'\n\
                 printf 'started\\n' >> '{}'\n\
                 exit 0 ;;\n\
             esac",
            self.s99_log.display(),
            self.d.display(),
            running.display(),
            running.display(),
            service.display(),
            running.display(),
            service.display(),
            running.display(),
            running.display(),
            service.display()
        );
        self.script("opt/etc/init.d/S99firc", &body);
    }

    pub(in crate::manager::tests) fn fircd_body(&self, start_body: &str, release_body: &str) -> String {
        format!(
            "printf '%s\\n' \"$$ $*\" >> '{}'\n\
             case \" $* \" in\n\
               *\" --release \"*)\n\
                 printf '%s\\n' \"release $$\" >> '{}'\n\
                 {release_body}\n\
                 exit 0 ;;\n\
             esac\n\
             printf '%s\\n' \"start $$\" >> '{}'\n\
             {start_body}",
            self.args_log.display(),
            self.proc_log.display(),
            self.proc_log.display()
        )
    }

    /// Тело `--release`: код из файла `release_mode`, без файла — успех.
    fn release_body(&self) -> String {
        format!(
            "if [ -f '{}/release_mode' ]; then\n\
               code=$(cat '{}/release_mode')\n\
               echo 'release failed http://secret/x' >&2\n\
               exit \"$code\"\n\
             fi",
            self.d.display(),
            self.d.display()
        )
    }

    pub(in crate::manager::tests) fn default_fircd(&self) {
        let start = format!(
            "trap 'printf \"%s\\n\" \"term $$\" >> \"{}\"; exit 0' TERM\n\
             printf '1' >&3\n\
             exec 3>&-\n\
             while :; do sleep 0.05; done",
            self.proc_log.display()
        );
        let release = self.release_body();
        let body = self.fircd_body(&start, &release);
        self.script("opt/bin/fircd", &body);
    }

    pub(in crate::manager::tests) fn custom_fircd(&self, start_body: &str) {
        let release = self.release_body();
        let body = self.fircd_body(start_body, &release);
        self.script("opt/bin/fircd", &body);
    }

    pub(in crate::manager::tests) fn control(&self, version: &str) {
        crate::testutil::write_control(&self.root, version);
    }

    pub(in crate::manager::tests) fn remove_package(&self) {
        fs::remove_dir_all(self.root.join("opt/lib/opkg/info")).unwrap();
        for file in ["opt/bin/fircd", "opt/etc/init.d/S99firc"] {
            fs::remove_file(self.root.join(file)).unwrap();
        }
    }

    pub(in crate::manager::tests) fn s99_mode(&self, mode: &str) {
        fs::write(self.d.join("s99_mode"), mode).unwrap();
    }

    pub(in crate::manager::tests) fn release_mode(&self, code: u32) {
        fs::write(self.d.join("release_mode"), code.to_string()).unwrap();
    }
}
