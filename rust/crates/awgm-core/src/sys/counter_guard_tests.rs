//! Счётчики туннеля — без процесса `wg/awg show` (RCI B16); само чтение netlink — `awgm_net::wgnl`.

use crate::sys::exec;
use crate::testutil::prod_sources;

const COUNTER_ARGS: [&str; 5] = ["\"show\"", "\"dump\"", "\"showconf\"", "\"latest-handshakes\"", "\"transfer\""];

fn word_at(code: &str, at: usize, w: &str) -> bool {
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let b = code.as_bytes();
    (at == 0 || !ident(b[at - 1])) && b.get(at + w.len()).is_none_or(|&c| !ident(c))
}

/// Строки с вызовом `awg`/`wg` (имя константы или путь) с аргументом-счётчиком в окне ±3 строки.
fn counter_exec(code: &str) -> Vec<String> {
    let lines: Vec<&str> = code.lines().collect();
    let paths = [format!("\"{}\"", exec::AWG), format!("\"{}\"", exec::WG)];
    let names = |l: &str| {
        ["AWG", "WG"].iter().any(|w| l.match_indices(w).any(|(at, _)| word_at(l, at, w))) || paths.iter().any(|p| l.contains(p.as_str()))
    };
    let mut hits = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        if !names(l) {
            continue;
        }
        let win = lines[i.saturating_sub(3)..(i + 4).min(lines.len())].join("\n");
        if COUNTER_ARGS.iter().any(|a| win.contains(a)) {
            hits.push(l.trim().to_owned());
        }
    }
    hits
}

// B16: счётчики и рукопожатие — только netlink и sysfs, процесс `wg/awg show` не запускается.
#[test]
fn rci_b16_no_exec_for_counters() {
    assert_eq!(counter_exec("Cmd {\n    program: AWG,\n    args: vec![\"show\".into()],\n}").len(), 1);
    assert_eq!(counter_exec("Cmd { program: exec::WG, args: vec![dev, \"transfer\".into()] }").len(), 1);
    assert_eq!(counter_exec(&format!("let p = \"{}\";\nargs: vec![\"dump\".into()]", exec::AWG)).len(), 1);
    assert!(counter_exec("Cmd { program: AWG, args: vec![\"setconf\".into()] }").is_empty());
    assert!(counter_exec("const AWGM: &str = \"show\";").is_empty());
    let mut bad = Vec::new();
    for (rel, code) in prod_sources() {
        bad.extend(counter_exec(&code).into_iter().map(|l| format!("{rel}: {l}")));
    }
    assert!(bad.is_empty(), "счётчики через exec (B16): {bad:?}");
}
