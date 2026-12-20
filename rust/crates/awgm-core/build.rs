// Версия — из файла VERSION репозитория (единый источник), если сборщик не
// задал AWGM_VERSION явно: `cargo run` и build-rust.sh печатают одно и то же.
fn main() {
    println!("cargo:rerun-if-env-changed=AWGM_VERSION");
    println!("cargo:rerun-if-changed=../../../VERSION");
    if std::env::var("AWGM_VERSION").is_err() {
        let v = std::fs::read_to_string("../../../VERSION").expect("read VERSION");
        let v = v.trim();
        assert!(!v.is_empty(), "VERSION is empty");
        println!("cargo:rustc-env=AWGM_VERSION={v}");
    }
}
