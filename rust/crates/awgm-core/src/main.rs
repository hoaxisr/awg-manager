/// Версия выпуска: `AWGM_VERSION` при сборке (из файла VERSION), иначе версия крейта.
const VERSION: &str = match option_env!("AWGM_VERSION") {
    Some(v) => v,
    None => env!("CARGO_PKG_VERSION"),
};

fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--version") => println!("{VERSION}"),
        _ => {
            eprintln!("usage: awgm-core --version");
            std::process::exit(2);
        }
    }
}
