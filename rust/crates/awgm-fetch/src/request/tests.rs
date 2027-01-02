use awgm_proto::fetch::{HttpResponseHead, exit};

use super::*;

mod cli;
mod dns;
mod failures;
mod parse;
mod redirects;
mod response;
mod via;

fn split_stdout(raw: &[u8]) -> (HttpResponseHead, &[u8]) {
    let nl = raw.iter().position(|&b| b == b'\n').expect("newline after head");
    let head: HttpResponseHead = serde_json::from_slice(&raw[..nl]).expect("valid head JSON");
    (head, &raw[nl + 1..])
}

/// Запрос из строки до успешного ответа: заголовок и тело из stdout.
async fn answer(line: &str, cfg: &RunConfig) -> (HttpResponseHead, Vec<u8>) {
    let mut out = Vec::new();
    run(parse_request_line(line.as_bytes()).unwrap(), cfg, &mut out).await.unwrap();
    let (head, body) = split_stdout(&out);
    (head, body.to_vec())
}

/// Запрос из строки, кончающийся отказом.
async fn refusal(line: &str, cfg: &RunConfig) -> RequestError {
    run(parse_request_line(line.as_bytes()).unwrap(), cfg, &mut Vec::new()).await.unwrap_err()
}

/// Отказ с кодом сети.
async fn assert_no_download(line: &str, cfg: &RunConfig) {
    let err = refusal(line, cfg).await;
    assert_eq!(err.code(), exit::DOWNLOAD, "{err:?}");
}

/// Ответ 200 без тела.
async fn assert_empty_200(line: &str, cfg: &RunConfig) {
    let (head, body) = answer(line, cfg).await;
    assert_eq!(head.status, 200);
    assert!(body.is_empty());
}
