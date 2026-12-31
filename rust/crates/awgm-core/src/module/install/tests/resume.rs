//! Недокачанное между попытками: переживает отказ, снимается стартом ядра.

use super::*;

const PART: &str = ".archive.0000000000000000.part";

// Мутации: `discard` стирает и `.part` → красный; `sweep` пропускает `.part` — `sweep` в
// `disk/tests/sweep.rs`.
#[tokio::test]
async fn part_survives_attempts_until_start_sweep() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        Vec::new()
    })
    .await;
    // Первый запуск обрывается, следующий требует оставленное им.
    x.fetch(&format!("[ -f \"${{dir%.new}}{PART}\" ] && exit 11; : > \"${{dir%.new}}{PART}\"; exit 10"));
    assert_eq!(x.install("aa").await.unwrap().code, Code::DownloadFailed);
    assert_eq!(x.ls("mods/aa"), [PART]);
    assert_eq!(x.install("aa").await.unwrap().code, Code::HashMismatch);
    assert_eq!(x.ls("mods/aa"), [PART]);
    disk::sweep(&x.d.join("mods"));
    assert!(!x.has("mods/aa"));
    x.fin().await;
}

// Занятое недокачанным место вторично не требуется. Мутация: не прибавлять его к свободному → красный.
#[tokio::test]
async fn space_counts_what_is_already_downloaded() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        Vec::new()
    })
    .await;
    let need = 16 + disk::SPACE_RESERVE;
    std::fs::create_dir_all(x.d.join("mods/aa")).unwrap();
    std::fs::write(x.d.join("mods/aa").join(PART), "12345").unwrap();
    std::fs::write(x.d.join("space"), (need - 6).to_string()).unwrap();
    assert_eq!(x.inst.install("aa").await, Err(Refused::NoSpace { need, have: need - 1 }));
    std::fs::write(x.d.join("space"), (need - 5).to_string()).unwrap();
    assert_eq!(x.install("aa").await, None);
    x.fin().await;
}
