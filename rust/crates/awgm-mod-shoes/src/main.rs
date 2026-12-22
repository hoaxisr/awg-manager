//! The `shoes` module of AWG Manager (BEHAVIOR.md).

fn main() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("a tokio runtime");
    let code = rt.block_on(async {
        // Set up before the start: SIGTERM during it ends the module in order.
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("a SIGTERM handler");
        awgm_mod_shoes::run(|k| std::env::var(k).ok(), async move {
            term.recv().await;
        })
        .await
    });
    std::process::exit(code.into());
}
