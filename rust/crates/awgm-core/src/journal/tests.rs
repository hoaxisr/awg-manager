use super::*;
use crate::bus::SubKind;
use crate::testutil::streamed;

fn say(j: &Journal, source: &str, text: &str) {
    j.push(Level::Warn, source, "", text.into());
}

fn texts(j: &Journal) -> Vec<String> {
    j.read().1.into_iter().map(|e| e.text).collect()
}

/// Дать потоку собрать пачку.
async fn batch() {
    tokio::time::sleep(BATCH * 2).await;
}

#[test]
fn source_core_is_not_a_module() {
    assert!(CORE.parse::<awgm_proto::name::ModuleName>().is_err(), "имя занято ядром");
}

// B4. Мутации: повтор — новая запись; место или первое время меняются; сравнение без уровня.
#[tokio::test(start_paused = true)]
async fn repeat_folds_in_place() {
    let j = Journal::default();
    say(&j, CORE, "a");
    say(&j, CORE, "b");
    say(&j, CORE, "a");
    j.push(Level::Error, CORE, "", "b".into());
    let (rev, all) = j.read();
    assert_eq!(rev, 4);
    let seen: Vec<_> = all.iter().map(|e| (e.text.as_str(), e.id, e.rev, e.count)).collect();
    assert_eq!(seen, [("b", 4, 4, 1), ("b", 2, 2, 1), ("a", 1, 3, 2)]);
}

// B4. Мутация: срок от первого появления, а не от последнего повтора.
#[tokio::test(start_paused = true)]
async fn repeat_window_slides() {
    let j = Journal::default();
    for _ in 0..3 {
        say(&j, CORE, "a");
        tokio::time::sleep(REPEAT_AGE).await;
    }
    assert_eq!(j.read().1.len(), 1);
    tokio::time::sleep(Duration::from_secs(1)).await;
    say(&j, CORE, "a");
    assert_eq!(j.read().1.iter().map(|e| e.count).collect::<Vec<_>>(), [1, 3]);
}

// B4. Мутация: поиск по всему журналу.
#[test]
fn repeat_looks_at_last_entries_only() {
    let j = Journal::default();
    for i in 0..=REPEAT_DEPTH {
        say(&j, CORE, &i.to_string());
    }
    say(&j, CORE, "1");
    assert_eq!(j.read().1.len(), REPEAT_DEPTH + 1);
    say(&j, CORE, "0");
    assert_eq!(j.read().1.len(), REPEAT_DEPTH + 2);
}

// B3. Мутации: общий предел; предел ядра у модуля; вытесняется новое.
#[test]
fn noisy_module_keeps_core_lines() {
    let j = Journal::default();
    say(&j, CORE, "ядро");
    for i in 0..CORE_MAX {
        say(&j, "hello", &i.to_string());
    }
    let all = texts(&j);
    assert_eq!(all.len(), MODULE_MAX + 1);
    assert_eq!((all[0].as_str(), all.last().unwrap().as_str()), ("1999", "ядро"));
    for i in 0..CORE_MAX {
        say(&j, CORE, &i.to_string());
    }
    assert_eq!(texts(&j).len(), MODULE_MAX + CORE_MAX);
}

// B3. Мутации: резать по байту (паника); резать строку модуля.
#[test]
fn core_text_is_cut_at_char() {
    let j = Journal::default();
    let long = format!("a{}", "я".repeat(TEXT_MAX));
    say(&j, CORE, &long);
    say(&j, "hello", &long);
    assert_eq!(texts(&j).iter().map(String::len).collect::<Vec<_>>(), [long.len(), TEXT_MAX - 1]);
}

// B9. Мутации: событие на запись; повтор не уходит; прежнее уходит снова; без зрителя копится.
#[tokio::test(start_paused = true)]
async fn stream_sends_changes_in_batches() {
    let j: &'static Journal = Box::leak(Box::default());
    let bus = Bus::new("t".into());
    let mut tap = bus.tap();
    tokio::spawn(j.stream(bus.clone()));
    say(j, CORE, "без зрителя");
    batch().await;
    let _panel = bus.subscribe(SubKind::Panel);
    assert!(streamed(&mut tap, "log").is_empty());

    for i in 0..100 {
        say(j, "hello", &i.to_string());
    }
    batch().await;
    let got = streamed(&mut tap, "log");
    assert_eq!(got.len(), 1);
    assert_eq!((&got[0]["rev"], &got[0]["cleared"]), (&101.into(), &false.into()));
    let sent = got[0]["entries"].as_array().unwrap();
    assert_eq!((sent.len(), &sent[0]["text"]), (100, &"0".into()));

    say(j, CORE, "без зрителя");
    batch().await;
    let got = streamed(&mut tap, "log");
    assert_eq!(got[0]["entries"].as_array().unwrap().len(), 1);
    assert_eq!((&got[0]["entries"][0]["id"], &got[0]["entries"][0]["count"]), (&1.into(), &2.into()));
}

// Мутации: очистка без события; номер после неё — с начала; признак остаётся на следующее событие.
#[tokio::test(start_paused = true)]
async fn clear_is_told_to_panels() {
    let j: &'static Journal = Box::leak(Box::default());
    let bus = Bus::new("t".into());
    let mut tap = bus.tap();
    let _panel = bus.subscribe(SubKind::Panel);
    tokio::spawn(j.stream(bus.clone()));
    say(j, CORE, "до");
    j.clear();
    say(j, CORE, "после");
    batch().await;
    say(j, CORE, "ещё");
    batch().await;
    let got = streamed(&mut tap, "log");
    let told: Vec<_> = got.iter().map(|e| (e["cleared"].as_bool().unwrap(), e["entries"][0]["text"].as_str().unwrap(), e["rev"].as_u64().unwrap())).collect();
    assert_eq!(told, [(true, "после", 3), (false, "ещё", 4)]);
    assert_eq!(texts(j), ["ещё", "после"]);
}
