//! Замок операции.

use super::*;
use std::thread;

// B33: пока операция идёт — и между её шагами — вторая получает `Busy` без команд и не меняет
// состояние первой; оно читается, не дожидаясь команды.
#[test]
fn b33_parallel_operation_is_busy_without_side_effects() {
    let fx = Fx::new("parallel");
    let (mut seen, ours) = fifo(&fx.d.join("seen"));
    let (_, release) = fifo(&fx.d.join("release"));
    // Ждёт только первая загрузка: дойди до неё вторая операция, тест упадёт, а не зависнет.
    fx.hook("fetch", "[ $(wc -l < \"$D/requests\") = 1 ] || exit 9; exec 4< \"$D/release\"; printf x > \"$D/seen\"; cat <&4; cp \"$D/source.ipk\" \"$out\"");
    let ops = fx.ops();
    let busy = |calls: usize| {
        let going = OpStatus { busy: true, action: Some(Action::Install), error: None };
        assert_eq!(fx.lock.status(), going);
        assert_eq!(ops.prepare_install().unwrap_err(), PackageOpError::Busy);
        assert_eq!(ops.prepare_upgrade().unwrap_err(), PackageOpError::Busy);
        assert!(fx.lock.begin(Action::Upgrade).is_none());
        assert_eq!((fx.calls().len(), fx.lock.status()), (calls, going));
    };
    thread::scope(|scope| {
        let op = scope.spawn(|| {
            // Пишущий конец — у операции: кончилась, не дойдя до загрузки, — чтение вернёт 0.
            let _ours = ours;
            ops.prepare_install()
        });
        let release = release;
        if seen.read(&mut [0]).unwrap() == 0 {
            panic!("операция кончилась до загрузки: {:?}", op.join());
        }
        busy(3);
        drop(release);
        let ready = op.join().unwrap().unwrap();
        busy(3);
        let (result, guard) = ready.install();
        result.unwrap();
        busy(4);
        drop(guard);
    });
    assert_eq!(fx.lock.status(), OpStatus::default());
}

// B33, B31: отказ установки замка не отпускает — `fircd` ещё не восстановлен; ошибка видна с
// концом операции.
#[test]
fn b33_lock_outlives_failed_install() {
    let fx = Fx::new("held");
    fx.hook("install", "exit 1");
    let ops = fx.ops();
    let (result, guard) = ops.prepare_install().unwrap().install();
    assert_eq!(result, Err(PackageOpError::Install("код 1".into())));
    assert_eq!(ops.prepare_upgrade().unwrap_err(), PackageOpError::Busy);
    assert!(fx.lock.begin(Action::Install).is_none() && fx.lock.status().busy);
    drop(guard);
    assert_eq!(fx.lock.status(), OpStatus { error: Some("opkg install: код 1".into()), ..OpStatus::default() });
}

// B33: брошенная подготовка удаляет ipk и освобождает замок, установки нет.
#[test]
fn b33_dropped_preparation_frees_lock_and_file() {
    let fx = Fx::new("dropped");
    let ops = fx.ops();
    let ready = ops.prepare_install().unwrap();
    assert_eq!((fx.left(), fx.lock.status().busy), (vec!["firc.ipk".to_owned()], true));
    drop(ready);
    assert_eq!((fx.left(), fx.lock.status()), (vec![], OpStatus::default()));
    assert_eq!(fx.calls(), fx.whole()[..3]);
}

// B33: ошибка живёт до начала следующей операции.
#[test]
fn b33_next_operation_clears_previous_error() {
    let fx = Fx::new("clearerr");
    fx.hook("install", "exit 1");
    let e = fx.install().unwrap_err().to_string();
    assert_eq!(fx.lock.status().error, Some(e));
    fx.hook("install", &fx.installs(VERSION));
    let ops = fx.ops();
    let ready = ops.prepare_install().unwrap();
    assert_eq!(fx.lock.status().error, None);
    drop(ready);
    install(&ops).unwrap();
    assert_eq!(fx.lock.status(), OpStatus::default());
}
