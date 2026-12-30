//! Удаление одного пути несколькими сразу.

use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

// Отмена показанного и новая загрузка стирают `.staging` одновременно: опоздавшему стирать нечего, и это не
// отказ. Мутация: `NotFound` прощается только у `symlink_metadata` → красный.
#[test]
fn try_remove_races_with_itself() {
    let t = TmpDir::new("remove");
    let (dir, done) = (t.join(".staging"), AtomicBool::new(false));
    std::thread::scope(|s| {
        let rivals: Vec<_> = (0..3)
            .map(|_| {
                s.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        try_remove(&dir)?;
                    }
                    std::io::Result::Ok(())
                })
            })
            .collect();
        for _ in 0..5000 {
            // Прежний ещё не стёрт — тоже годится.
            let _ = std::fs::create_dir(&dir);
        }
        done.store(true, Ordering::Relaxed);
        for r in rivals {
            r.join().unwrap().unwrap();
        }
    });
}
