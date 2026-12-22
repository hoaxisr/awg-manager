//! The `shoes` module of AWG Manager (BEHAVIOR.md).

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a tokio runtime");
    let code = rt.block_on(async {
        // The hook of the core: the module is stopped, this run only cleans up.
        if std::env::args().nth(1).as_deref() == Some("uninstall") {
            return awgm_mod_shoes::uninstall(|k| std::env::var(k).ok()).await;
        }
        // Set up before the start: SIGTERM during it ends the module in order.
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("a SIGTERM handler");
        let firc = awgm_mod_shoes::Firc::default();
        awgm_mod_shoes::run(|k| std::env::var(k).ok(), firc, async move {
            term.recv().await;
        })
        .await
    });
    std::process::exit(code.into());
}
