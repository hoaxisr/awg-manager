//! FIRC, оставленный выключенным заменой движка.

use super::*;

const HINT: &str = "I FIRC установлен, но выключен. Включить: rm /opt/etc/firc/disabled && /opt/etc/init.d/S99firc start";

// ADR-0025. Мутации: строки нет; без проверки владельца, метки или `fircd` → свой случай красный; метку снять →
// красный.
#[tokio::test]
async fn cleanup_tells_how_to_enable_firc_left_off() {
    let cases = [("awgm", true, true, true), ("user", true, true, false), ("awgm", false, true, false), ("awgm", true, false, false)];
    for (owner, flag, bin, told) in cases {
        let x = Cx::new("firc-off").await;
        write(x.t.join("data/modules/firc.json"), &json!({"schema": 1, "owner": owner}).to_string());
        let files = [(flag, "root/opt/etc/firc/disabled"), (bin, "root/opt/bin/fircd")];
        for (_, f) in files.iter().filter(|(put, _)| *put) {
            write(x.t.join(f), "");
        }
        let (code, log) = x.cleanup().await;
        assert_eq!((code, log.lines().any(|l| l == HINT)), (Some(0), told), "{owner} {flag} {bin}: {log}");
        assert_eq!(files.map(|(_, f)| x.has(f)), [flag, bin], "{owner}");
    }
}
