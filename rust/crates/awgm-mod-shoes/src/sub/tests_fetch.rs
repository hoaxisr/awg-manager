//! A subscription asked for and answered (B77).

use awgm_devkit::TmpDir;
use awgm_devkit::fetch::{FakeReply, FetchServer};
use awgm_proto::fail::Fail;
use awgm_proto::fetch::client::FetchClient;
use awgm_proto::fetch::{CERT_NOT_YET_VALID, exit};
use serde_json::{Value, json};

use super::fetch::SubError;
use super::{Fetched, fetch};
use crate::config::Secret;
use crate::data::{HeaderModel, Profile, Subscription};

const LIST: &str = "trojan://s3cret@192.0.2.1:443#a\nprose\n";

/// What comes of `reply`, and what was asked for.
async fn ask(subscription: &Subscription, reply: FakeReply) -> (Result<Fetched, SubError>, Value) {
    let d = TmpDir::new("sub-fetch");
    let server = FetchServer::start(&d, move |_| reply.clone());
    let client = FetchClient::new(Some(server.script.clone()), None);
    let got = fetch(&client, subscription).await;
    (got, server.calls().remove(0))
}

fn subscription() -> Subscription {
    Subscription::new("https://sub.example/s3cret")
}

// B77, P16: the limits, no tunnel, and the body read.
#[tokio::test]
async fn b77_a_list_is_downloaded() {
    let usage = json!({"subscription-userinfo": "upload=1; download=2"});
    let (got, asked) = ask(&subscription(), FakeReply::with_headers(200, usage, LIST)).await;
    let Fetched { body, usage } = got.unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!((body.entries.len(), body.skipped, usage.map(|u| u.used)), (1, 1, Some(3)));
    let want = json!({"method": "GET", "url": "https://sub.example/s3cret", "max": 16 << 20, "timeoutSec": 30,
                      "redirects": 5, "headers": {"User-Agent": "clash.meta/v1.19.36"}});
    assert_eq!(asked, want);
}

// B77, P16: every failure has its code, and quotes nothing. Mutations: the
// reason of the fetcher in the refusal; the clock not told from the rest: red.
#[tokio::test]
async fn b77_a_failure_has_a_code() {
    let clock = format!("{CERT_NOT_YET_VALID}: s3cret");
    for (reply, code) in [
        (FakeReply::refused(exit::DOWNLOAD, "s3cret"), "shoes.sub_unavailable"),
        (FakeReply::refused(exit::TLS, "s3cret"), "shoes.sub_tls"),
        (FakeReply::refused(exit::TLS, &clock), "shoes.sub_clock"),
        (FakeReply::ok(404, "s3cret"), "shoes.sub_status"),
        (FakeReply::ok(302, LIST), "shoes.sub_status"),
        (FakeReply::ok(200, "<html>s3cret</html>"), "shoes.sub_format"),
        (FakeReply::ok(200, "proxies: []\n"), "shoes.sub_empty"),
    ] {
        let Err(error) = ask(&subscription(), reply).await.0 else { panic!("{code}: taken") };
        let Fail(status, body) = Fail::from(error);
        assert_eq!((status.as_u16(), body.code.as_str()), (502, code));
        let shown = format!("{error:?} {}", serde_json::to_string(&body).expect("serializes"));
        assert!(!shown.contains("s3cret") && !shown.contains("sub.example"), "{shown}");
    }
    let none = fetch(&FetchClient::new(None, None), &subscription()).await;
    assert!(matches!(none, Err(SubError::Unavailable)));
}

// B77, P56: the headers of a profile, those of the user over them whatever the
// case. Mutation: the case minded: red.
#[tokio::test]
async fn b77_the_headers_are_those_of_the_profile() {
    let mut of = subscription();
    of.hwid = Some(Secret::new("d3vice".to_owned()));
    let asked = async |of: &Subscription| ask(of, FakeReply::ok(200, LIST)).await.1["headers"].clone();
    // The device is for Happ alone.
    of.profile = Profile::V2rayN;
    assert_eq!(asked(&of).await, json!({"User-Agent": "v2rayN/6.42 (Windows NT 10.0; Win64; x64)"}));
    of.profile = Profile::Happ;
    let happ = json!({"User-Agent": "Happ/4.6.0/ios/1766000000", "X-Device-OS": "iOS", "X-Device-Locale": "ru",
                      "X-Ver-OS": "18.1", "X-App-Version": "4.6.0", "X-Device-Model": "iPhone 16 Pro",
                      "X-HWID": "d3vice"});
    assert_eq!(asked(&of).await, happ);
    let own = |name: &str, value: &str| HeaderModel { name: name.to_owned(), value: Secret::new(value.to_owned()) };
    of.headers = vec![own("user-agent", "mine"), own("X-Hwid", "own"), own("X-Key", "k")];
    let mut want = happ;
    for (gone, name, value) in [("User-Agent", "user-agent", "mine"), ("X-HWID", "X-Hwid", "own"), ("", "X-Key", "k")] {
        want.as_object_mut().expect("an object").remove(gone);
        want[name] = json!(value);
    }
    assert_eq!(asked(&of).await, want);
}
