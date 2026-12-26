//! Бинарь модуля `freevpn`: тонкая точка входа, логика — в библиотеке `awgm_mod_freevpn`.

use awgm_proto::{exit, start};

fn main() {
    // MODULES.md §4: вне своих каталогов модуль ничего не создаёт, туннели пользователя не трогает.
    start::main(async { exit::OK }, |stop| awgm_mod_freevpn::run(|k| std::env::var(k).ok(), stop))
}
