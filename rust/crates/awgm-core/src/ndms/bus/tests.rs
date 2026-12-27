use super::*;
use crate::testutil::TmpDir;
use awgm_devkit::soon as within;
use std::path::Path;
use tokio::io::AsyncWriteExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;
use tokio::time::Instant;

const SAVED: &str = "Event::Type::ConfigurationSaved";

// Кадры шины в форме libndm (К48): байт ctrl<<6|type, у NODE/ATTR/SIBL — две строки
// u32 BE + байты, у END данных нет. Фикстуры — дословно из ndmbus_test.go.
const NODE: u8 = 0;
const ATTR: u8 = 1;
const SIBL: u8 = 2;
const END: u8 = 3;

fn node(b: &mut Vec<u8>, ctrl: u8, typ: u8, name: &str, value: &str) {
    b.push(ctrl << 6 | typ);
    for s in [name, value] {
        b.extend_from_slice(&(s.len() as u32).to_be_bytes());
        b.extend_from_slice(s.as_bytes());
    }
}

fn end(b: &mut Vec<u8>) {
    b.push(END << 6);
}

/// Документ ConfigurationSaved как в ev-save.bin (стенд 06.10): один END.
fn saved_doc(b: &mut Vec<u8>, raise: &str) {
    node(b, NODE, 0, "", "");
    node(b, NODE, 1, "event", "");
    node(b, ATTR, 0, "class", SAVED);
    node(b, ATTR, 0, "raise_time", raise);
    end(b);
}

/// Документ с детьми, как Neighbour в ev-save.bin: ребёнок, SIBL-соседи, END
/// последнего ребёнка и END корня.
fn neighbour_doc(b: &mut Vec<u8>) {
    node(b, NODE, 0, "", "");
    node(b, NODE, 1, "event", "");
    node(b, ATTR, 0, "class", "Event::Type::Neighbour");
    node(b, ATTR, 0, "raise_time", "536455.934069");
    node(b, NODE, 1, "action", "update");
    node(b, SIBL, 1, "update", "unknown");
    node(b, SIBL, 1, "entry-id", "26");
    end(b);
    end(b);
}

// Первый документ ev-save.bin и следующий байт 00 — ровно одно событие.
// Мутация: документ кончается вторым END → событие не разобрано, красный.
#[test]
fn rci_bus_leaf_event_parsed() {
    let raw: &[u8] = b"\x00\x00\x00\x00\x00\x00\x00\x00\x00\
        \x01\x00\x00\x00\x05event\x00\x00\x00\x00\
        \x40\x00\x00\x00\x05class\x00\x00\x00\x1fEvent::Type::ConfigurationSaved\
        \x40\x00\x00\x00\x0araise_time\x00\x00\x00\x0d536449.859563\
        \xc0\x00";
    let mut r = raw;
    assert_eq!(parse_next(&mut r).unwrap(), (SAVED.to_owned(), 536449.859563));
    let second = parse_next(&mut r);
    assert!(second.is_err(), "второе событие из одного документа: {second:?}");
}

// Документ с детьми — одно событие, следующий документ разобран.
// Мутация: первый END — конец документа → второй документ не разобран, красный.
#[test]
fn rci_bus_event_with_children_parsed() {
    let mut b = Vec::new();
    neighbour_doc(&mut b);
    saved_doc(&mut b, "536460.5");
    let mut r = &b[..];
    assert_eq!(parse_next(&mut r).unwrap(), ("Event::Type::Neighbour".to_owned(), 536455.934069));
    assert_eq!(parse_next(&mut r).unwrap(), (SAVED.to_owned(), 536460.5));
    assert!(r.is_empty());
}

// Узел неизвестного type несёт те же две строки — пропущен без рассинхрона.
// Мутация: читать строки только у известных типов → рассинхрон, красный.
#[test]
fn rci_bus_unknown_node_type_keeps_sync() {
    let mut b = Vec::new();
    node(&mut b, NODE, 0, "", "");
    node(&mut b, NODE, 1, "event", "");
    node(&mut b, ATTR, 0, "class", "Event::Type::AuditLog");
    node(&mut b, NODE, 0x3f, "weird", "v");
    end(&mut b);
    end(&mut b);
    saved_doc(&mut b, "7.25");
    let mut r = &b[..];
    assert_eq!(parse_next(&mut r).unwrap().0, "Event::Type::AuditLog");
    assert_eq!(parse_next(&mut r).unwrap(), (SAVED.to_owned(), 7.25));
}

// Длина строки сверх 64 КиБ — ошибка протокола до чтения тела (поток кончился раньше:
// без границы была бы UnexpectedEof). Мутация: снять границу → красный.
#[test]
fn rci_bus_oversized_string_is_error() {
    let mut r: &[u8] = &[0x00, 0x80, 0x00, 0x00, 0x00];
    let e = parse_next(&mut r).unwrap_err();
    assert!(e.to_string().contains("больше"), "{e:?}");
}

/// Путь сокета в своём временном каталоге: каталог (с сокетом) сносится, когда тест
/// отпускает `TmpDir`, — держать его до конца теста.
pub(crate) fn sock_path() -> (TmpDir, PathBuf) {
    let d = TmpDir::new("bus");
    let p = d.join("bus.sock");
    (d, p)
}

/// Фейк сокета шины: каждое принятое соединение уходит в канал (счётчик accept'ов).
pub(crate) fn listen(path: &Path) -> (mpsc::UnboundedReceiver<UnixStream>, JoinHandle<()>) {
    let _ = std::fs::remove_file(path);
    let l = UnixListener::bind(path).unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    let task = tokio::spawn(async move {
        loop {
            let (s, _) = l.accept().await.unwrap();
            if tx.send(s).is_err() {
                return;
            }
        }
    });
    (rx, task)
}

/// Слушателя нет: задача снята (сокет закрыт), файл удалён.
pub(in crate::ndms) async fn unlisten(path: &Path, task: JoinHandle<()>) {
    task.abort();
    let _ = task.await;
    let _ = std::fs::remove_file(path);
}

/// Обрыв со стороны ndm. Через `shutdown`, а не `drop`: close() снимает сокет, только
/// когда закрыта последняя копия fd, а копии всех fd процесса держит любой дочерний
/// процесс, порождённый параллельным тестом, — до своего exec. EOF тогда приходит
/// позже, и время на паузе успевает уйти к границе `within`. `shutdown` действует на
/// сам сокет: читатель видит EOF сразу.
pub(in crate::ndms) async fn hang_up(mut c: UnixStream) {
    c.shutdown().await.unwrap();
}

pub(crate) async fn send_saved(c: &mut UnixStream, raise: &str) {
    let mut d = Vec::new();
    saved_doc(&mut d, raise);
    c.write_all(&d).await.unwrap();
}

type Connected = (TmpDir, PathBuf, mpsc::UnboundedReceiver<UnixStream>, JoinHandle<()>, Bus, broadcast::Receiver<SavedEvent>, UnixStream);

/// Фейк слушает, шина подписана, её первое соединение принято.
async fn connected() -> Connected {
    let (d, path) = sock_path();
    let (mut acc, l) = listen(&path);
    let bus = spawn(path.clone());
    let sub = bus.subscribe();
    let c = within(acc.recv()).await.unwrap();
    (d, path, acc, l, bus, sub, c)
}

/// Соединение дало документ, подписчик его получил.
async fn delivered(c: &mut UnixStream, sub: &mut broadcast::Receiver<SavedEvent>) {
    send_saved(c, "1").await;
    within(sub.recv()).await.unwrap();
}

async fn wait(bus: &Bus, s: BusState) {
    within(bus.state().wait_for(|v| *v == s)).await.unwrap();
}

#[tokio::test(start_paused = true)]
async fn rci_bus_other_classes_not_published() {
    let (_d, path, _acc, l, _bus, mut sub, mut c) = connected().await;
    let mut d = Vec::new();
    neighbour_doc(&mut d);
    saved_doc(&mut d, "7.25");
    c.write_all(&d).await.unwrap();
    assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 7.25 });
    assert!(sub.try_recv().is_err());
    unlisten(&path, l).await;
}

// Документ, разрезанный между чтениями, разбирается целиком, когда дошёл хвост, — и
// `reconnect()` при `Up` между половинами голову не теряет (отмена чтения в select!).
#[tokio::test(start_paused = true)]
async fn rci_bus_document_split_across_reads() {
    let (_d, path, _acc, l, bus, mut sub, mut c) = connected().await;
    let mut d = Vec::new();
    saved_doc(&mut d, "1.5");
    let (head, tail) = d.split_at(d.len() / 2);
    c.write_all(head).await.unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(sub.try_recv().is_err());
    assert_eq!(bus.reconnect().await, BusState::Up);
    c.write_all(tail).await.unwrap();
    assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 1.5 });
    assert_eq!(*bus.state().borrow(), BusState::Up);
    unlisten(&path, l).await;
}

#[tokio::test(start_paused = true)]
async fn rci_bus_one_immediate_reconnect_on_break() {
    let (_d, path, mut acc, l, bus, mut sub, mut c1) = connected().await;
    wait(&bus, BusState::Up).await;
    // Соединение дало документ — немедленная попытка положена.
    send_saved(&mut c1, "1").await;
    assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 1.0 });
    let t0 = Instant::now();
    hang_up(c1).await;
    let mut c2 = within(acc.recv()).await.unwrap();
    // Время на паузе двигается только к сроку таймера: пауза перед попыткой сдвинула бы его.
    assert_eq!(t0.elapsed(), Duration::ZERO);
    send_saved(&mut c2, "42.5").await;
    assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 42.5 });
    assert_eq!(*bus.state().borrow(), BusState::Up);
    assert!(acc.try_recv().is_err(), "лишний accept");
    unlisten(&path, l).await;
}

// [мутация] Повтор по таймеру после неудачной попытки → accept через 10 мин, красный.
#[tokio::test(start_paused = true)]
async fn rci_bus_failed_reconnect_goes_down_no_retry() {
    let (_d, path, _acc, l, bus, mut sub, mut c1) = connected().await;
    wait(&bus, BusState::Up).await;
    delivered(&mut c1, &mut sub).await;
    unlisten(&path, l).await;
    hang_up(c1).await;
    wait(&bus, BusState::Down).await;
    let (mut acc2, l2) = listen(&path);
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(acc2.try_recv().is_err(), "переподключение без причины");
    assert_eq!(*bus.state().borrow(), BusState::Down);
    unlisten(&path, l2).await;
}

#[tokio::test(start_paused = true)]
async fn rci_bus_reconnect_on_demand() {
    let (_d, path) = sock_path();
    let bus = spawn(path.clone());
    let mut sub = bus.subscribe();
    // Стартовая попытка в отсутствующий сокет кончается сразу.
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(*bus.state().borrow(), BusState::Down);
    let (mut acc, l) = listen(&path);
    assert_eq!(bus.reconnect().await, BusState::Up);
    // Состояние опубликовано до ответа вызывающему.
    assert_eq!(*bus.state().borrow(), BusState::Up);
    let mut c = within(acc.recv()).await.unwrap();
    send_saved(&mut c, "9.5").await;
    assert_eq!(within(sub.recv()).await.unwrap(), SavedEvent { raise_time: 9.5 });
    // Шина Up — reconnect ничего не делает.
    assert_eq!(bus.reconnect().await, BusState::Up);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(acc.try_recv().is_err(), "reconnect при Up подключился заново");
    unlisten(&path, l).await;
    hang_up(c).await;
    wait(&bus, BusState::Down).await;
    // Подключение к удалённому файлу отказывает сразу: проверяется только «не дольше
    // срока», ветка таймаута подключения (сокет есть, но не принимает) здесь не задета.
    let t0 = Instant::now();
    assert_eq!(bus.reconnect().await, BusState::Down);
    assert!(t0.elapsed() <= BUS_CONNECT_TIMEOUT, "{:?}", t0.elapsed());
    assert_eq!(*bus.state().borrow(), BusState::Down);
}

#[tokio::test(start_paused = true)]
async fn rci_bus_absent_socket_at_start_is_down() {
    let (_d, path) = sock_path();
    let _ = std::fs::remove_file(&path);
    let bus = spawn(path.clone());
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(*bus.state().borrow(), BusState::Down);
    let (mut acc, l) = listen(&path);
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(acc.try_recv().is_err(), "попытка сверх одной");
    assert_eq!(*bus.state().borrow(), BusState::Down);
    unlisten(&path, l).await;
}

// [мутация] Немедленная попытка — только если оборвавшееся соединение дало документ:
// ndm, принимающий и сразу закрывающий, иначе дал бы цикл без пауз. Ровно 2 accept'а.
#[tokio::test(start_paused = true)]
async fn rci_bus_reconnect_without_progress_goes_down() {
    let (_d, path, mut acc, l, bus, mut sub, mut c1) = connected().await;
    delivered(&mut c1, &mut sub).await;
    hang_up(c1).await;
    hang_up(within(acc.recv()).await.unwrap()).await;
    wait(&bus, BusState::Down).await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(acc.try_recv().is_err(), "переподключение без документа");
    assert_eq!(*bus.state().borrow(), BusState::Down);
    unlisten(&path, l).await;
}

// [мутация] То же для неразбираемого кадра: второй обрыв без документа — Down, не цикл.
#[tokio::test(start_paused = true)]
async fn rci_bus_unparsable_frames_go_down() {
    const GARBAGE: &[u8] = &[0x00, 0x80, 0x00, 0x00, 0x00];
    let (_d, path, mut acc, l, bus, mut sub, mut c1) = connected().await;
    delivered(&mut c1, &mut sub).await;
    c1.write_all(GARBAGE).await.unwrap();
    let mut c2 = within(acc.recv()).await.unwrap();
    c2.write_all(GARBAGE).await.unwrap();
    wait(&bus, BusState::Down).await;
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert!(acc.try_recv().is_err(), "переподключение без документа");
    drop((c1, c2));
    unlisten(&path, l).await;
}
