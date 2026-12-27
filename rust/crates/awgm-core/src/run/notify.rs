//! Что процессы запуска говорят тому, кто их запустил: строка JSON в stdout, который у обоих — труба
//! родителя. Своего вывода в stdout у ядра и надзора нет, а дети ядра его stdout не наследуют.

use std::io::Write;

use serde::{Deserialize, Serialize};

/// Есть в окружении — stdout ядра читает надзор.
pub const SUPERVISED: &str = "AWGM_SUPERVISED";

/// Ядро → надзор.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Notice {
    /// Замки групп взаимоисключения взяты (B10), панель слушает `127.0.0.1:<port>`.
    Locked { port: u16 },
    Ready,
}

/// Надзор → `start`: чем кончился запуск; `Err` — причина для человека.
pub type Started = Result<Up, String>;

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Up {
    New { port: u16 },
    Already,
}

/// Есть кому поднять ядро снова и кому читать его сообщения.
pub fn supervised() -> bool {
    std::env::var_os(SUPERVISED).is_some()
}

/// Сообщение ядра; без надзора — ничего.
pub fn send(n: Notice) {
    if supervised() {
        tell(&n);
    }
}

/// Не `println!`: тот паникует, когда читателя трубы нет.
pub fn tell(msg: &impl Serialize) {
    if let Ok(mut line) = serde_json::to_vec(msg) {
        line.push(b'\n');
        let _ = std::io::stdout().write_all(&line);
    }
}
