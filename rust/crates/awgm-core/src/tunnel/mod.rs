//! Туннели (P3): запись в core.json, связь с системой (`link`), метка владения (ADR-0010).

#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — проверка в задаче туннеля"))]
pub mod check;
#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — проверка в задаче туннеля"))]
pub mod checks;
pub mod conf;
pub mod events;
pub mod kernel;
pub mod link;
pub mod native;
pub mod observe;
pub mod own;
#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — проверка в задаче туннеля"))]
pub mod probe;
pub mod reason;
pub mod record;
pub mod route;
pub mod supervisor;
mod task;
pub mod wan;
mod window;
pub mod world;

#[cfg(test)]
mod tests {
    use crate::testutil::prod_sources;

    fn iptables_in(code: &str) -> bool {
        code.contains("iptables")
    }

    // Q10: TCPMSS ставит сам NDMS по `ip tcp adjust-mss pmtu` (стенд 20.12) — своих
    // правил iptables у ядра нет (F1019 ушла вместе с ними).
    #[test]
    fn tunnels_q10_no_iptables_in_core() {
        assert!(iptables_in(r#"Command::new("iptables")"#));
        assert!(!iptables_in(r#"Command::new("ip")"#));
        let bad: Vec<String> = prod_sources().into_iter().filter(|(_, c)| iptables_in(c)).map(|(rel, _)| rel).collect();
        assert!(bad.is_empty(), "iptables в прод-коде ядра (Q10): {bad:?}");
    }
}
