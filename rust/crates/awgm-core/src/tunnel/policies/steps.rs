//! Что послать, чтобы список разрешённых стал нужным: только разница.

/// Из `live` в `want`: что и на какое место поставить (место — среди стоящих, без самого выхода) и что потом снять.
/// Самый длинный ряд уже стоящих в нужном порядке не трогается.
pub(super) fn steps(live: &[String], want: &[String]) -> (Vec<(String, usize)>, Vec<String>) {
    let at: Vec<Option<usize>> = want.iter().map(|w| live.iter().position(|l| l == w)).collect();
    // `rows[i]` — самый длинный ряд, кончающийся на `want[i]`.
    let mut rows: Vec<Vec<usize>> = Vec::new();
    for (i, p) in at.iter().enumerate() {
        let before = rows.iter().filter(|r| r.last().is_some_and(|last| at[*last] < *p)).max_by_key(|r| r.len());
        rows.push(if p.is_some() { [before.map_or(&[][..], |r| r), &[i]].concat() } else { Vec::new() });
    }
    let stay = rows.into_iter().max_by_key(Vec::len).unwrap_or_default();
    let (mut now, mut put) = (live.to_vec(), Vec::new());
    for (i, w) in want.iter().enumerate().filter(|(i, _)| !stay.contains(i)) {
        now.retain(|n| n != w);
        // Сразу за предыдущим: он уже на месте.
        let to = i.checked_sub(1).and_then(|p| now.iter().position(|n| *n == want[p])).map_or(0, |p| p + 1);
        now.insert(to, w.clone());
        put.push((w.clone(), to));
    }
    (put, live.iter().filter(|l| !want.contains(l)).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(s: &str) -> Vec<String> {
        s.chars().map(String::from).collect()
    }

    /// Применить как роутер: выход вынут и вставлен на место; место больше числа стоящих — отказ.
    fn applied(live: &str, want: &str) -> (usize, String) {
        let (put, cut) = steps(&list(live), &list(want));
        let mut now = list(live);
        for (w, at) in &put {
            assert!(*at <= now.len(), "{live} → {want}: {w} на {at}");
            now.retain(|n| n != w);
            now.insert(*at, w.clone());
        }
        assert!(cut.iter().all(|c| now.contains(c)));
        now.retain(|n| !cut.contains(n));
        (put.len() + cut.len(), now.concat())
    }

    // Мутации: место без учёта снимаемых; ряд не самый длинный; снимать и оставшихся → красный.
    #[test]
    fn steps_reach_the_wanted_list_with_least_commands() {
        let cases = [
            ("ABC", "ABC", 0),
            ("", "ABC", 3),
            ("ABC", "", 3),
            ("ABC", "CAB", 1),
            ("ABC", "BCA", 1),
            ("ABCD", "ACBD", 1),
            ("XAYB", "BAC", 4),
            ("ABCDE", "EDCBA", 4),
            ("XY", "A", 3),
        ];
        for (live, want, n) in cases {
            assert_eq!(applied(live, want), (n, want.to_owned()), "{live} → {want}");
        }
    }
}
