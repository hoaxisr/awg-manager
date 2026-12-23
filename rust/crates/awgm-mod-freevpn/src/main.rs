//! Бинарь модуля `freevpn`: тонкая точка входа, логика — в библиотеке `awgm_mod_freevpn`.

fn main() {
    // MODULES.md §4: вне своих каталогов модуль ничего не создаёт, туннели пользователя не трогает.
    if std::env::args().nth(1).as_deref() == Some("uninstall") {
        return;
    }
    awgm_mod_freevpn::module::entry();
}
