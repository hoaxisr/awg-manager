//! Запускаемый бинарь модуля `telegram` (`awgm-mod-telegram`).

fn main() {
    // MODULES.md §4: хук удаления идемпотентно снимает внешние правила WAN-файрвола.
    if std::env::args().nth(1).as_deref() == Some("uninstall") {
        let code = awgm_mod_telegram::module::uninstall(|key| std::env::var(key).ok());
        std::process::exit(code.into());
    }
    awgm_proto::start::main(|stop| {
        awgm_mod_telegram::module::run(|key| std::env::var(key).ok(), stop)
    })
}
