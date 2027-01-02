//! Фильтр ядра роутера (B2): classic BPF, который видит каждый пакет моста раньше модуля. Состояния у него нет,
//! поэтому начало соединения узнаётся по самому пакету. Полная загрузка канала — это данные от сервера и пустые
//! подтверждения клиента: они не проходят.
//!
//! Сокет снимает заголовок Ethernet, пакет начинается с заголовка IP. Числа ядро читает в порядке сети само, так
//! что программа одна для mipsel и mips.

use std::collections::HashMap;

use libc::{
    BPF_ABS, BPF_ADD, BPF_ALU, BPF_AND, BPF_B, BPF_H, BPF_IMM, BPF_IND, BPF_JEQ, BPF_JGT, BPF_JMP, BPF_JSET, BPF_K, BPF_LD, BPF_LDX, BPF_MEM,
    BPF_MSH, BPF_RET, BPF_RSH, BPF_ST, BPF_SUB, BPF_W, BPF_X, sock_filter,
};

/// Сколько байт пакета отдаёт ядро: приветствие TLS с постквантовым ключом занимает около 1,8 КиБ.
pub const SNAP: usize = 4096;
/// Данные клиента до этого размера проходят: второй кусок приветствия и мелкие повторы. Отдача файла идёт полными
/// пакетами и не проходит.
const SMALL: u32 = 1000;

const TCP: u32 = 6;
const UDP: u32 = 17;
const FIN_SYN_RST: u32 = 0x07;
/// Записи TLS: приветствие и отказ. Первый байт — вид записи, второй — старший байт версии.
const HANDSHAKE: u32 = 0x1603;
const ALERT: u32 = 0x1503;
/// Ячейки памяти программы: длина пакета и где начинаются данные TCP.
const TOTAL: u32 = 0;
const DATA: u32 = 1;

/// Строка программы; переход — по имени метки, пустое имя — к следующей строке.
enum Op {
    Do(u32, u32),
    If(u32, u32, &'static str, &'static str),
    At(&'static str),
}

use Op::{At, Do, If};

/// Из X — начало TCP. После этих строк X — начало данных, A — их длина.
fn payload() -> [Op; 8] {
    [
        Do(BPF_LD | BPF_B | BPF_IND, 12),
        Do(BPF_ALU | BPF_RSH | BPF_K, 2),
        Do(BPF_ALU | BPF_AND | BPF_K, 0x3c),
        Do(BPF_ALU | BPF_ADD | BPF_X, 0),
        Do(BPF_ST, DATA),
        Do(BPF_LDX | BPF_W | BPF_MEM, DATA),
        Do(BPF_LD | BPF_W | BPF_MEM, TOTAL),
        Do(BPF_ALU | BPF_SUB | BPF_X, 0),
    ]
}

pub fn program() -> Vec<sock_filter> {
    let byte = BPF_LD | BPF_B;
    let half = BPF_LD | BPF_H;
    let (is, above, any) = (BPF_JMP | BPF_JEQ | BPF_K, BPF_JMP | BPF_JGT | BPF_K, BPF_JMP | BPF_JSET | BPF_K);
    let mut ops = vec![
        Do(byte | BPF_ABS, 0),
        Do(BPF_ALU | BPF_RSH | BPF_K, 4),
        If(is, 4, "v4", ""),
        If(is, 6, "", "drop"),
        // IPv6: фиксированный заголовок, цепочку расширений программа без циклов не пройдёт.
        Do(half | BPF_ABS, 4),
        Do(BPF_ALU | BPF_ADD | BPF_K, 40),
        Do(BPF_ST, TOTAL),
        Do(BPF_LDX | BPF_W | BPF_IMM, 40),
        Do(byte | BPF_ABS, 6),
        If(is, TCP, "tcp", "other"),
        At("v4"),
        Do(half | BPF_ABS, 6),
        If(any, 0x3fff, "drop", ""),
        Do(half | BPF_ABS, 2),
        Do(BPF_ST, TOTAL),
        Do(BPF_LDX | BPF_B | BPF_MSH, 0),
        Do(byte | BPF_ABS, 9),
        If(is, TCP, "tcp", ""),
        At("other"),
        If(is, UDP, "", "drop"),
        Do(half | BPF_IND, 0),
        If(is, 53, "take", "drop"),
        At("tcp"),
        Do(half | BPF_IND, 2),
        If(is, 443, "client", ""),
        Do(half | BPF_IND, 0),
        If(is, 443, "", "drop"),
        Do(byte | BPF_IND, 13),
        If(any, FIN_SYN_RST, "take", ""),
    ];
    ops.extend(payload());
    ops.extend([
        If(is, 0, "drop", ""),
        Do(half | BPF_IND, 0),
        If(is, HANDSHAKE, "take", ""),
        If(is, ALERT, "take", "drop"),
        At("client"),
        Do(byte | BPF_IND, 13),
        If(any, FIN_SYN_RST, "take", ""),
    ]);
    ops.extend(payload());
    ops.extend([
        If(is, 0, "drop", ""),
        If(above, SMALL, "", "take"),
        Do(half | BPF_IND, 0),
        If(is, HANDSHAKE, "take", "drop"),
        At("take"),
        Do(BPF_RET | BPF_K, SNAP as u32),
        At("drop"),
        Do(BPF_RET | BPF_K, 0),
    ]);
    assemble(&ops)
}

fn assemble(ops: &[Op]) -> Vec<sock_filter> {
    let (mut labels, mut lines) = (HashMap::new(), 0);
    for op in ops {
        match op {
            At(name) => drop(labels.insert(*name, lines)),
            _ => lines += 1,
        }
    }
    let mut out = Vec::with_capacity(lines);
    for op in ops {
        let next = out.len() + 1;
        let skip = |name: &str| if name.is_empty() { 0 } else { u8::try_from(labels[name] - next).expect("переход не дальше 255 строк") };
        let (code, k, jt, jf) = match op {
            At(_) => continue,
            Do(code, k) => (code, k, 0, 0),
            If(code, k, yes, no) => (code, k, skip(yes), skip(no)),
        };
        out.push(sock_filter { code: *code as u16, jt, jf, k: *k });
    }
    out
}

#[cfg(test)]
mod tests;
