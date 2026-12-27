//! Кадры соединения: приветствие, продолжение, размер, негодные и слишком большие.

use super::*;

// Мутации: `pre` и при продолжении; `hello` не первым → красный.
#[tokio::test]
async fn ws_hello_then_bytes_b24() {
    let (hub, _p, _k) = sh("stty raw -echo; echo R; while read -r x; do echo \"<$x>\"; done");
    let mut a = Srv::new(&hub).open(A).await;
    let sid = a.sid();
    assert!(sid.len() == 32 && sid.bytes().all(|b| b.is_ascii_hexdigit()), "{sid}");
    assert_eq!(a.hello(), &json!({"t": "hello", "sid": sid, "from": 0, "to": 0, "reset": true, "pre": "\u{1b}[0m"}));
    a.until("R\n").await;
    a.say("привет\n").await;
    a.until("<привет>\n").await;
    assert_eq!(a.got, "R\n<привет>\n".as_bytes());
    assert_eq!(a.texts.len(), 1);
}

// Мутации: `have` не читается; `sid` не читается; `to` не шлётся → красный.
#[tokio::test]
async fn ws_resume_query_b20() {
    let (hub, _p, _k) = sh(EVAL);
    let s = Srv::new(&hub);
    let mut a = s.open(A).await;
    a.until("R\n").await;
    a.say("echo 0123456789\n").await;
    a.until("9\n").await;
    let sid = a.sid();
    let mut b = s.open(&format!("{A}&sid={sid}&have=5&cols=80&rows=24&takeover=0")).await;
    assert_eq!(b.hello(), &json!({"t": "hello", "sid": sid, "from": 5, "to": 13, "reset": false}));
    b.until("9\n").await;
    assert_eq!(b.got, b"3456789\n");
}

// Негодный размер: в адресе — 80×24, в `resize` — прежний. Мутации: размер из адреса не читается;
// `resize` не доходит; негодный — 1003; негодный — 80×24 → красный.
#[tokio::test]
async fn ws_resize_frame_b11() {
    let (hub, _p, _k) = sh(EVAL);
    let s = Srv::new(&hub);
    for (query, want) in [("cols=1&rows=20", "24 80"), ("cols=90", "24 80"), ("cols=90&rows=x", "24 80"), ("cols=90&rows=20", "20 90")] {
        let mut a = s.open(&format!("{A}&{query}")).await;
        a.until("R\n").await;
        // Прежний вывод приходит снова: ответ узнаётся по запросу.
        a.say(format!("echo \"{query}: $(stty size).\"\n")).await;
        a.until(&format!("{query}: {want}.")).await;
    }
    let mut a = s.open(A).await;
    a.text(r#"{"t":"resize","cols":100,"rows":30}"#).await;
    for bad in [r#"{"cols":1,"rows":31}"#, r#"{"cols":100,"rows":201}"#, r#"{"cols":null,"rows":null}"#, r#"{"cols":-5,"rows":1e9}"#] {
        a.text(bad.replacen('{', r#"{"t":"resize","#, 1)).await;
    }
    a.say("echo \"<$(stty size)>\"\n").await;
    a.until("<30 100>").await;
}

// Соединение закрыто, сеанс жив. Мутации: неизвестный `t` пропускается; негодный JSON
// пропускается; 1003 на любой `ack` вне диапазона; ответ `ack` не смотрят → красный.
#[tokio::test]
async fn ws_bad_frames_close_1003() {
    let (hub, pids, _k) = sh(EVAL);
    let s = Srv::new(&hub);
    let mut a = s.open(A).await;
    a.until("R\n").await;
    let sid = a.sid();
    for bad in [r#"{"t":"x"}"#, "не JSON", r#"{"n":1}"#, r#"{"t":"ack"}"#, r#"{"t":"ack","n":1000000}"#] {
        let mut w = s.open(A).await;
        w.text(bad).await;
        assert_eq!(w.code().await, BAD_MESSAGE, "{bad}");
    }
    let mut a = s.open(A).await;
    assert_eq!(a.sid(), sid);
    a.until("R\n").await;
    for n in [2, 1, 0, 2] {
        a.text(format!(r#"{{"t":"ack","n":{n}}}"#)).await;
    }
    a.say("echo цел\n").await;
    a.until("цел").await;
    assert!(!dead(pids.only()));
}

// `ack` доходит до сеанса: без него вывод встал бы на 256 КиБ (B26). Мутация: `ack` только
// проверяется → красный.
#[tokio::test]
async fn ws_ack_moves_window_b26() {
    let (hub, _p, _k) = sh(EVAL);
    let mut a = Srv::new(&hub).open(A).await;
    a.until("R\n").await;
    a.say("head -c 600000 /dev/zero; echo E\n").await;
    while !a.got.ends_with(b"E\n") {
        // Пинг вместо вывода — вывод встал.
        assert!(a.next().await.is_some_and(|m| m.is_binary()));
        let n = a.got.len();
        a.text(format!(r#"{{"t":"ack","n":{n}}}"#)).await;
    }
    assert_eq!(a.got.len(), 2 + 600_000 + 2);
}

// Кадр ровно в предел проходит; больше — 1009, как и полная очередь ввода; сеанс жив. Мутации:
// предел кадра на байт меньше; ошибка чтения — молча; ответ `input` не смотрят → красный.
#[tokio::test]
async fn ws_frame_over_1mib_closes_1009() {
    let d = TmpDir::new("ws-big");
    let f = d.join("f");
    let _say = to_child(&f);
    let (hub, pids, _k) = sh(&format!("stty raw -echo; echo R; echo \"<$(head -c {FRAME_MAX} | wc -c)>\"; read x <{}", f.display()));
    let s = Srv::new(&hub);
    let mut a = s.open(A).await;
    a.until("R").await;
    a.say(vec![b'.'; FRAME_MAX]).await;
    a.until(&format!("{FRAME_MAX}>")).await;
    assert_eq!(a.flood(FRAME_MAX + 1).await, TOO_BIG);
    let mut b = s.open(A).await;
    assert_eq!(b.sid(), a.sid());
    let part = INPUT_MAX / 5 * 3;
    b.say(vec![b'.'; part]).await;
    assert_eq!(b.flood(part).await, TOO_BIG);
    assert!(!dead(pids.only()));
}

// Предел — до приёма целого: память роутера не занята тем, что будет отвергнуто. Кадр известен по
// заголовку, сообщение из частей — по уже пришедшим. Мутации: без `max_frame_size`; без
// `max_message_size` → красный.
#[tokio::test]
async fn ws_limit_holds_before_end() {
    use tokio_tungstenite::tungstenite::protocol::frame::Frame;
    use tokio_tungstenite::tungstenite::protocol::frame::coding::{Data, OpCode};
    let (hub, _p, _k) = sh(EVAL);
    let s = Srv::new(&hub);
    let mut a = s.open(A).await;
    a.ws.get_mut().write_all(&too_big()).await.unwrap();
    assert_eq!(a.code().await, TOO_BIG);

    let mut b = s.open(A).await;
    let half = vec![b'.'; FRAME_MAX / 2 + 1];
    for op in [Data::Binary, Data::Continue] {
        // Последней части не будет; эту модуль может не дочитать.
        let _ = b.ws.send(Msg::Frame(Frame::message(half.clone(), OpCode::Data(op), false))).await;
    }
    assert_eq!(b.code().await, TOO_BIG);
}
