//! Хук удаления, когда вместо FIRC ставится другой движок (`AWGM_REPLACED_BY`, B36, ADR-0025).

use super::*;

impl Fx {
    async fn replaced(name: &str, owner: Owner, pending: Option<Pending>) -> Fx {
        let mut fx = Fx::new(name, owner, pending).await;
        fx.env.insert(ev::REPLACED_BY, "shoes".to_owned());
        fx.set_holder(Some("firc"));
        fx.default_s99(true);
        fx
    }

    fn s99_calls(&self) -> String {
        fs::read_to_string(&self.s99).unwrap_or_default()
    }
}

// Мутации: `uninstall_owner` вместо `uninstall_replaced` → владелец сменился, служба запущена; без
// `ensure_flag`, `quiet` или `free_right` → красный.
#[tokio::test]
async fn replaced_firc_stops_and_stays_owned_and_disabled() {
    let fx = Fx::replaced("un-repl", Owner::Awgm, None).await;
    awgm_proto::log::take_lines();
    assert_eq!(fx.run().await, exit::OK);
    assert!(fx.flag());
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "awgm"}));
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert!(fs::read_to_string(&fx.args).unwrap().contains("--release"));
    assert_eq!(fx.s99_calls(), "stop\n");
    assert!(awgm_proto::log::take_lines().contains(&"I FIRC остановлен: вместо него ставится shoes".to_owned()));
}

// Отказ — прежний движок остаётся установленным, право за ним. Мутация: отказ `quiet` проглочен → красный.
#[tokio::test]
async fn replaced_firc_release_failure_is_fatal() {
    let fx = Fx::replaced("un-repl-fail", Owner::Awgm, None).await;
    fx.d.script("root/opt/bin/fircd", "exit 1");
    assert_eq!(fx.run().await, FAILED);
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "awgm"}));
}

// FIRC пользователя модуль не касается. Мутация: `ensure_flag` раньше проверки владельца → красный.
#[tokio::test]
async fn replaced_user_firc_is_left_alone() {
    let fx = Fx::replaced("un-repl-user", Owner::User, None).await;
    assert_eq!(fx.run().await, exit::OK);
    assert_eq!((fx.flag(), fx.args.exists(), fx.s99.exists()), (false, false, false));
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "user"}));
}

// Незавершённая смена владельца доводится, служба не запускается. Мутация: `true` вместо `false` в
// `uninstall_replaced` → свой случай красный.
#[tokio::test]
async fn replaced_firc_finishes_pending_without_service() {
    for (owner, pending) in [(Owner::User, Pending::AdoptStarted), (Owner::Awgm, Pending::Return), (Owner::User, Pending::Return)] {
        let fx = Fx::replaced("un-repl-pending", owner, Some(pending)).await;
        if owner == Owner::User && pending == Pending::Return {
            fx.set_holder(None);
        }
        fx.run_user_ok(&format!("{owner:?} {pending:?}")).await;
        assert!(!fx.flag());
        assert!(!fx.s99_calls().contains("start"), "{owner:?} {pending:?}: {}", fx.s99_calls());
    }
}
