//! Что сейчас с поиском сервера туннеля: страница и карточка берут это отсюда (B70).

use crate::autoswap::Book;

impl Book {
    /// `idle`, `queued` или `running`. Тихий поиск ([`Book::is_quiet`]) человеку не показывают.
    pub(crate) fn phase(&self, id: &str) -> &'static str {
        if self.is_quiet(id) {
            "idle"
        } else if self.is_active(id) {
            "running"
        } else if self.is_queued(id) {
            "queued"
        } else {
            "idle"
        }
    }

    /// Поиск идёт, и его показывают.
    pub(crate) fn searching(&self, id: &str) -> bool {
        self.phase(id) == "running"
    }
}
