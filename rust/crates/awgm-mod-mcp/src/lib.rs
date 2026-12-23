//! Логика модуля `mcp`, не зависящая от сокета ядра: ключи, данные, допуск запроса,
//! каталог инструментов. Процесс модуля — в `main.rs`.
//! Поведение — `BEHAVIOR.md`; пункты `B<n>` в тестах — оттуда.

pub mod access;
pub mod catalogue;
pub mod data;
pub mod keys;
