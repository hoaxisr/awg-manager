use super::*;
use crate::ports::PortReason;
use crate::sse::FRAME_MAX;
use crate::{CONTRACT, VERSION};
use crate::events::{DepKind, HookName};
use crate::ndms::{AclPair, IfaceClass};
use crate::testkit::FakeCore;
use serde_json::json;
use awgm_devkit::{TmpDir, soon};
use std::path::Path;

pub(super) async fn setup() -> (TmpDir, FakeCore, Core) {
    let d = TmpDir::new("core");
    let sock = d.join("core.sock");
    let fake = FakeCore::start(&sock).await;
    let core = Core::new(sock, "hello".parse().unwrap());
    (d, fake, core)
}

fn count(fake: &FakeCore, method: &str, path: &str) -> usize {
    fake.requests().iter().filter(|r| r.method == method && r.path == path).count()
}

/// Начало каждого потока: `connected`, затем текущее `viewers` (MODULES.md §2).
async fn opened(ev: &mut Events) {
    assert!(matches!(soon(ev.next()).await, Ok(CoreEvent::Connected { .. })));
    assert_eq!(soon(ev.next()).await, Ok(CoreEvent::Viewers { present: false }));
}

/// Пример MODULES.md §1 (фикстура `tunnel.rs`) с другим `id`.
fn tunnel_json(id: &str) -> serde_json::Value {
    let mut v: serde_json::Value = serde_json::from_str(include_str!("../../testdata/tunnel.json")).unwrap();
    v["id"] = json!(id);
    v
}

// Мутация: убрать заголовок у одного метода → у его записи `module == None`, красный.
#[tokio::test]
async fn core_sends_module_header_on_every_call() {
    let (_s, fake, core) = setup().await;
    fake.rule("GET", "/tunnels/", 200, tunnel_json("t-abcdef"));
    fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    fake.rule("GET", "/ndms/rci/", 200, json!({"a":1}));
    fake.rule("POST", "/ndms/write", 200, json!({"replies":[]}));
    fake.rule("POST", "/ndms/interfaces", 201, json!({"id":"Wireguard2","kernel":"nwg2"}));
    fake.rule("DELETE", "/ndms/interfaces/", 204, json!(null));
    core.ready().await.unwrap();
    core.blocked(Dep { kind: DepKind::Iface, id: "Wireguard2".into() }).await.unwrap();
    let mut ev = core.events().await.unwrap();
    opened(&mut ev).await;
    core.publish(&Publish::Invalidate { resource: "hello.note".into(), reason: "r".into() }).await.unwrap();
    assert_eq!(core.tunnels().await.unwrap(), vec![]);
    let id: TunnelId = "t-abcdef".parse().unwrap();
    assert_eq!(core.tunnel(&id).await.unwrap().id, id);
    assert_eq!(core.ndms_interfaces(false).await.unwrap(), vec![]);
    assert_eq!(core.ndms_rci("show/rc/interface/Wireguard2").await.unwrap(), json!({"a":1}));
    assert_eq!(core.ndms_write(&WriteReq { cmds: vec![json!({})], tolerate: vec![] }).await.unwrap(), WriteReply { replies: vec![] });
    let c = CreateIface { class: IfaceClass::Wireguard, own_id: "srv-1".parse().unwrap(), description: "d".into() };
    assert_eq!(core.ndms_create_iface(&c).await.unwrap(), CreatedIface { id: "Wireguard2".into(), kernel: "nwg2".into() });
    core.ndms_delete_iface("Wireguard2").await.unwrap();
    let got: Vec<(String, String)> = fake.requests().into_iter().map(|r| (r.method, r.path)).collect();
    let want = [
        ("POST", "/ready"),
        ("POST", "/blocked"),
        ("GET", "/events"),
        ("POST", "/events"),
        ("GET", "/tunnels"),
        ("GET", "/tunnels/t-abcdef"),
        ("GET", "/ndms/interfaces"),
        ("GET", "/ndms/rci/show/rc/interface/Wireguard2"),
        ("POST", "/ndms/write"),
        ("POST", "/ndms/interfaces"),
        ("DELETE", "/ndms/interfaces/Wireguard2"),
    ];
    assert_eq!(got, want.map(|(m, p)| (m.to_owned(), p.to_owned())));
    let r = fake.requests();
    assert!(r.iter().all(|r| r.module.as_deref() == Some("hello")), "{r:#?}");
    // Тела — формы контракта.
    assert_eq!(r[1].body, json!({"dep":{"kind":"iface","id":"Wireguard2"}}));
    assert_eq!(r[3].body, json!({"resource":"hello.note","reason":"r"}));
    assert_eq!(r[8].body, json!({"cmds":[{}],"tolerate":[]}));
    assert_eq!(r[9].body, json!({"class":"Wireguard","ownId":"srv-1","description":"d"}));
}

// Мутация: тело не как есть / другой путь или метод / id не из `{"id"}` → красный.
#[tokio::test]
async fn core_create_edit_tunnel_paths() {
    let (_s, fake, core) = setup().await;
    fake.rule("POST", "/tunnels", 201, json!({"id": "t-abcdef"}));
    fake.rule("PUT", "/tunnels/", 204, json!(null));
    let body = json!({"name": "x", "peer": {"endpoint": "e:1"}});
    let id = core.create_tunnel(&body).await.unwrap();
    assert_eq!(id, "t-abcdef".parse::<TunnelId>().unwrap());
    let edit = json!({"name": "y"});
    core.edit_tunnel(&id, &edit).await.unwrap();
    let got: Vec<(String, String, serde_json::Value)> = fake.requests().into_iter().map(|r| (r.method, r.path, r.body)).collect();
    assert_eq!(got, [("POST".to_owned(), "/tunnels".to_owned(), body), ("PUT".to_owned(), "/tunnels/t-abcdef".to_owned(), edit)]);
    fake.rule("PUT", "/tunnels/", 403, json!({"code": "not_owned", "message": "чужой"}));
    let e = core.edit_tunnel(&id, &json!({})).await.unwrap_err();
    assert!(matches!(e, CoreError::Api { status: 403, ref body } if body.code == "not_owned"), "{e:?}");
}

// Мутации: другой путь или метод; `reason` не из ответа; `port` из ответа, которого там нет → красный.
#[tokio::test]
async fn core_ports_calls() {
    let (_s, fake, core) = setup().await;
    let port = NonZeroU16::new(2053).unwrap();
    let view = |state, reason: Option<(PortReason, &str)>| PortView { proto: Proto::Tcp, port, state, reason: reason.map(ErrorBody::from) };
    fake.rule("GET", "/ports", 200, json!([{"proto":"tcp","port":2053,"state":"removed"}]));
    fake.rule("PUT", "/ports/", 200, json!({"state":"not_applied","reason":{"code":"no_wan","message":"нет WAN"}}));
    fake.rule("DELETE", "/ports/", 204, json!(null));
    assert_eq!(core.ports().await.unwrap(), [view(PortState::Removed, None)]);
    assert_eq!(core.put_port(Proto::Tcp, port).await.unwrap(), view(PortState::NotApplied, Some((PortReason::NoWan, "нет WAN"))));
    core.delete_port(Proto::Udp, port).await.unwrap();
    let got: Vec<(String, String, serde_json::Value)> = fake.requests().into_iter().map(|r| (r.method, r.path, r.body)).collect();
    let want = [("GET", "/ports"), ("PUT", "/ports/tcp/2053"), ("DELETE", "/ports/udp/2053")];
    assert_eq!(got, want.map(|(m, p)| (m.to_owned(), p.to_owned(), json!(null))));
    fake.rule("PUT", "/ports/", 200, json!({"state":"opened"}));
    assert!(matches!(core.put_port(Proto::Tcp, port).await, Err(CoreError::Transport(_))), "незнакомое состояние");
}

// Мутации: другой метод или путь; тело не уходит; ответ не разбирается → красный.
#[tokio::test]
async fn core_publications_calls() {
    let (_s, fake, core) = setup().await;
    let name: Label = "cloud".parse().unwrap();
    let routes = json!([{"pathPrefix":"/","target":{"port":1}}]);
    let view = json!({"name":"cloud","state":"applied","routes":routes});
    fake.rule("GET", "/publications", 200, json!([view]));
    fake.rule("PUT", "/publications/", 200, view.clone());
    fake.rule("DELETE", "/publications/", 204, json!(null));
    let put: PublicationPut = serde_json::from_value(json!({"routes": routes})).unwrap();
    let want_view: PublicationView = serde_json::from_value(view).unwrap();
    assert_eq!(core.publications().await.unwrap(), std::slice::from_ref(&want_view));
    assert_eq!(core.put_publication(&name, &put.routes).await.unwrap(), want_view);
    core.delete_publication(&name).await.unwrap();
    let got: Vec<(String, String, serde_json::Value)> = fake.requests().into_iter().map(|r| (r.method, r.path, r.body)).collect();
    let want = [("GET", "/publications", json!(null)), ("PUT", "/publications/cloud", json!({"routes": routes})), ("DELETE", "/publications/cloud", json!(null))];
    assert_eq!(got, want.map(|(m, p, b)| (m.to_owned(), p.to_owned(), b)));
}

// Мутации: другой метод или путь; тело не уходит; ответ не разбирается → красный.
#[tokio::test]
async fn core_set_acl_call() {
    let (_s, fake, core) = setup().await;
    let set = AclSet { permit: vec![AclPair { from: "10.8.0.0/24".into(), to: "192.168.1.0/24".into() }], permit_out: Vec::new() };
    fake.rule("PUT", "/ndms/interfaces/", 200, json!({"permit":[{"from":"10.8.0.0/24","to":"192.168.1.0/24"}]}));
    assert_eq!(core.set_acl("Wireguard5", &set).await.unwrap(), set);
    let r = fake.requests().pop().unwrap();
    assert_eq!((r.method.as_str(), r.path.as_str(), r.body), ("PUT", "/ndms/interfaces/Wireguard5/acl", json!({"permit":[{"from":"10.8.0.0/24","to":"192.168.1.0/24"}]})));
    assert!(matches!(core.set_acl("a/../b?", &set).await, Err(CoreError::Transport(_))));
}

// Мутация: тело ошибки → `Transport` / потеря `details` → красный.
#[tokio::test]
async fn core_maps_error_body() {
    let (_s, fake, core) = setup().await;
    let body = json!({"code":"capability_missing","message":"m","details":{"capability":"ndms.write"}});
    fake.rule("POST", "/ndms/write", 403, body);
    let e = core.ndms_write(&WriteReq { cmds: vec![json!({})], tolerate: vec![] }).await.unwrap_err();
    let want = ErrorBody { code: "capability_missing".into(), message: "m".into(), details: Some(json!({"capability":"ndms.write"})) };
    assert_eq!(e, CoreError::Api { status: 403, body: want });
    // Без правила — 404 фейка тем же путём.
    let e = core.tunnel(&"t-zzzzzz".parse().unwrap()).await.unwrap_err();
    assert!(matches!(e, CoreError::Api { status: 404, ref body } if body.code == "not_found"), "{e:?}");
    // Тело не по контракту — `Transport`, не выдуманный код.
    fake.rule("GET", "/ndms/interfaces", 500, json!("oops"));
    assert!(matches!(core.ndms_interfaces(false).await, Err(CoreError::Transport(_))));
}

// Мутации: версия ядра вместо своей; манифест из каталога модуля не читается; без него `ready` не уходит; номер
// контракта не `CONTRACT` → красный.
#[tokio::test]
async fn core_ready_sends_own_version() {
    let (dir, fake, core) = setup().await;
    core.ready().await.unwrap();
    std::fs::write(dir.join("manifest.json"), r#"{"version": "7.1.0"}"#).unwrap();
    let env = Env::read(|k| Some(if k == "AWGM_MODULE_DIR" { dir.to_string_lossy().into_owned() } else { format!("/v/{k}") })).unwrap();
    let module = Core { sock: core.sock.clone(), ..Core::from_env(&env, "hello".parse().unwrap()) };
    module.ready().await.unwrap();
    let sent: Vec<_> = fake.requests().into_iter().map(|r| r.body).collect();
    assert_eq!(sent, [json!({ "version": "", "contract": CONTRACT }), json!({ "version": "7.1.0", "contract": CONTRACT })]);
}

// Кадры приходят и по одному, и по два в куске, и кадр — двумя кусками (в том числе по
// разделителю). Мутации: брать последний полный кадр буфера (`rposition`); чистить буфер
// после отданного события; искать с `seen` без отступа на байт — красный.
#[tokio::test]
async fn events_first_is_connected_then_emitted_in_order() {
    let (_s, fake, core) = setup().await;
    let mut ev = core.events().await.unwrap();
    let a = CoreEvent::TunnelChanged { id: "t-aaaaaa".parse().unwrap() };
    let b = CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated };
    let c = CoreEvent::TunnelDeleted { id: "t-cccccc".parse().unwrap() };
    fake.emit(a.clone());
    fake.emit_raw(&format!("event: {}\ndata: {}\n\nevent: {}\ndata: {}\n\n", b.name(), b.data(), c.name(), c.data()));
    fake.emit_raw("event: viewers\ndata: {\"pre");
    fake.emit_raw("sent\":false}\n\n");
    assert_eq!(soon(ev.next()).await, Ok(CoreEvent::Connected { core_version: VERSION.into(), instance_id: "fake".into() }));
    assert_eq!(soon(ev.next()).await, Ok(CoreEvent::Viewers { present: false }));
    assert_eq!(soon(ev.next()).await, Ok(a));
    assert_eq!(soon(ev.next()).await, Ok(b));
    assert_eq!(soon(ev.next()).await, Ok(c));
    assert_eq!(soon(ev.next()).await, Ok(CoreEvent::Viewers { present: false }));
    // Разделитель `\n\n` разрезан между кусками.
    fake.emit_raw("event: viewers\ndata: {\"present\":true}\n");
    fake.emit_raw("\n");
    assert_eq!(soon(ev.next()).await, Ok(CoreEvent::Viewers { present: true }));
}

// Мутация: цикл переподключений → `GET /events` больше на ≥ 2; без переподключения — первый
// обрыв сразу `CoreGone`, красный.
#[tokio::test]
async fn events_reconnects_once_then_gone() {
    let (_s, fake, core) = setup().await;
    let mut ev = core.events().await.unwrap();
    opened(&mut ev).await;
    fake.drop_events();
    opened(&mut ev).await;
    assert_eq!(count(&fake, "GET", "/events"), 2);
    fake.refuse_events(true);
    fake.drop_events();
    assert_eq!(soon(ev.next()).await, Err(CoreGone));
    assert_eq!(count(&fake, "GET", "/events"), 3);
    // Ответ не 200 — не поток.
    fake.refuse_events(false);
    fake.rule("GET", "/events", 503, json!({"code":"unavailable","message":"m"}));
    assert!(matches!(core.events().await, Err(CoreGone)));
    // Новый поток кончился до первого события — тоже неудача, без второго захода
    // (мутация `if false` → бесконечный цикл, срок `soon` вышел).
    fake.rule("GET", "/events", 200, json!(null));
    let mut ev = core.events().await.unwrap();
    assert_eq!(soon(ev.next()).await, Err(CoreGone));
    assert_eq!(count(&fake, "GET", "/events"), 6);
}

// Мутация (в фейке): звать хуки после выбора ответа → правило из хука не действует на этот
// запрос, `publish` вернёт Ok, красный.
#[tokio::test]
async fn fake_core_on_runs_before_reply() {
    let (_s, fake, core) = setup().await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let f = fake.clone();
    fake.on("POST", "/events", move |r| {
        f.rule("POST", "/events", 409, json!({"code":"conflict","message":"из хука"}));
        tx.send(r.body.clone()).unwrap();
    });
    let p = Publish::Stream { stream: "hello.s".into(), data: json!(1) };
    let res = core.publish(&p).await;
    assert_eq!(rx.try_recv().unwrap(), json!({"stream":"hello.s","data":1}));
    assert!(matches!(res, Err(CoreError::Api { status: 409, .. })), "{res:?}");
}

// F13. Мутация: не снимать прежнее правило и искать с начала → действует первое, красный.
#[tokio::test]
async fn fake_core_rule_replaces_same_key() {
    let (_s, fake, core) = setup().await;
    fake.rule("GET", "/tunnels", 200, json!([tunnel_json("t-aaaaaa")]));
    fake.rule("GET", "/tunnels", 200, json!([tunnel_json("t-bbbbbb")]));
    let t = core.tunnels().await.unwrap();
    assert_eq!(t.iter().map(|t| t.id.to_string()).collect::<Vec<_>>(), ["t-bbbbbb"]);
}

// Мутация: незнакомое имя или комментарий → `Transport`/конец потока → красный.
#[tokio::test]
async fn events_skip_comment_and_unknown() {
    let (_s, fake, core) = setup().await;
    let mut ev = core.events().await.unwrap();
    opened(&mut ev).await;
    fake.emit_raw(": ping\n\n");
    fake.emit_raw("event: future.thing\ndata: {\"x\":1}\n\n");
    let v = CoreEvent::Viewers { present: true };
    fake.emit(v.clone());
    assert_eq!(soon(ev.next()).await, Ok(v));
    assert_eq!(count(&fake, "GET", "/events"), 1);
    // Незнакомое имя — молча; известное с негодным телом — `W` с именем, событие пропущено.
    assert_eq!(crate::log::take_lines(), Vec::<String>::new());
    fake.emit_raw("event: viewers\ndata: {\"present\":1}\n\n");
    fake.emit(CoreEvent::Viewers { present: false });
    assert_eq!(soon(ev.next()).await, Ok(CoreEvent::Viewers { present: false }));
    let lines = crate::log::take_lines();
    assert!(matches!(lines.as_slice(), [l] if l.starts_with("W ") && l.contains("viewers")), "{lines:?}");
}

// Кадр длиннее предела без разделителя — обрыв: одно переподключение, новый `connected`.
// Мутация: снять проверку предела → конца кадра нет, срок `soon` вышел, красный.
#[tokio::test]
async fn events_oversized_frame_is_broken_stream() {
    let (_s, fake, core) = setup().await;
    let mut ev = core.events().await.unwrap();
    opened(&mut ev).await;
    fake.emit_raw(&format!("event: viewers\ndata: \"{}", "x".repeat(FRAME_MAX)));
    opened(&mut ev).await;
    assert_eq!(count(&fake, "GET", "/events"), 2);
}

// Предел — на кадр, а не на кусок. Мутация: проверять длину буфера до снятия полных
// кадров → красный.
#[tokio::test]
async fn events_many_small_frames_in_one_chunk_not_oversized() {
    let (_s, fake, core) = setup().await;
    let mut ev = core.events().await.unwrap();
    opened(&mut ev).await;
    let e = CoreEvent::TunnelChanged { id: "t-aaaaaa".parse().unwrap() };
    let frame = format!("event: {}\ndata: {}\n\n", e.name(), e.data());
    let n = FRAME_MAX / frame.len() + 2;
    fake.emit_raw(&frame.repeat(n));
    for _ in 0..n {
        assert_eq!(soon(ev.next()).await, Ok(e.clone()));
    }
    assert_eq!(count(&fake, "GET", "/events"), 1);
}

// Полный кадр длиннее предела — так же обрыв, как незаконченный. Мутация: проверять только
// незаконченный кадр → придёт `Viewers`, красный.
#[tokio::test]
async fn events_complete_oversized_frame_is_broken_stream() {
    let (_s, fake, core) = setup().await;
    let mut ev = core.events().await.unwrap();
    opened(&mut ev).await;
    fake.emit_raw(&format!("event: viewers\ndata: {{\"present\":true,\"pad\":\"{}\"}}\n\n", "x".repeat(FRAME_MAX)));
    opened(&mut ev).await;
    assert_eq!(count(&fake, "GET", "/events"), 2);
}

// Мутация: снять проверку → запрос уходит (запись в фейке), красный.
#[tokio::test]
async fn path_args_rejected_before_request() {
    let (_s, fake, core) = setup().await;
    for bad in ["", "a?b", "a#b", "a b", "a\tb", "a\u{1}b", "a\nb"] {
        assert!(matches!(core.ndms_rci(bad).await, Err(CoreError::Transport(_))), "{bad:?}");
        assert!(matches!(core.ndms_delete_iface(bad).await, Err(CoreError::Transport(_))), "{bad:?}");
    }
    assert_eq!(fake.requests(), vec![]);
}

// Мутация: пустой текст у варианта → красный.
#[test]
fn errors_display_readable() {
    let api = CoreError::Api { status: 403, body: ErrorBody { code: "not_owned".into(), message: "чужой".into(), details: None } };
    let s = api.to_string();
    assert!(s.contains("403") && s.contains("not_owned") && s.contains("чужой"), "{s}");
    assert!(CoreError::Transport("обрыв".into()).to_string().contains("обрыв"));
    assert!(!CoreGone.to_string().is_empty());
    let _: &dyn std::error::Error = &api;
    let _: &dyn std::error::Error = &CoreGone;
}

#[test]
fn from_env_takes_core_sock() {
    let e = Env::read(|k| Some(format!("/v/{k}"))).unwrap();
    let c = Core::from_env(&e, "hello".parse().unwrap());
    assert_eq!(c.sock, Path::new("/v/AWGM_CORE_SOCK"));
}

// Ядро новее модуля. Мутация: строгий разбор в `Core::json` → красный.
#[tokio::test]
async fn core_reply_with_unknown_fields_is_read() {
    let (_s, fake, core) = setup().await;
    let mut t = tunnel_json("t-abcdef");
    (t["addedLater"], t["check"]["addedLater"], t["interface"]["awg"]["addedLater"]) = (json!(1), json!(2), json!(3));
    fake.rule("GET", "/tunnels", 200, json!([t]));
    assert_eq!(core.tunnels().await.unwrap(), [serde_json::from_value(tunnel_json("t-abcdef")).unwrap()]);
}
