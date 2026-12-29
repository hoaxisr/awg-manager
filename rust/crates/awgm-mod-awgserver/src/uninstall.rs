//! Хук удаления (BEHAVIOR.md L5). Пока модуль на роутере ничего не заводит — снимать нечего.

pub async fn run() -> u8 {
    awgm_proto::exit::OK
}
