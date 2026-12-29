//! The model as the page reads and writes it (B42).

use super::*;
use awgm_store::Changed;

use crate::config::{Secret, render};
use crate::data::{Invalid, Model, links};
use crate::process::{CheckError, ConfigFile, LaunchSpec};

pub(super) async fn get(State(st): State<St>) -> Json<Model> {
    Json(st.store.get().model.clone())
}

/// B42: checked whole, then written.
pub(super) async fn put(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Fail> {
    let model = body::json(raw)?;
    whole(&st.clone(), set_model(st, model)).await
}

async fn set_model(st: St, model: Model) -> Result<StatusCode, Fail> {
    validate(&st, &model).await?;
    let set = move |data: &mut Data| {
        data.knows_proxies(&model).map_err(refused)?;
        data.model = model;
        Ok(())
    };
    save(&st, manager::MODEL, set).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Writes what `change` makes of the data. What it changed is published as
/// `resource` and sent on to shoes.
pub(super) async fn save(
    st: &St,
    resource: &str,
    change: impl FnOnce(&mut Data) -> Result<(), Fail> + Send + 'static,
) -> Result<(), Fail> {
    let written = write(st, change).await?;
    tell(st, resource, written).await;
    Ok(())
}

/// The first half of [`save`]: for one who has more to note before it is told.
pub(super) async fn write(
    st: &St,
    change: impl FnOnce(&mut Data) -> Result<(), Fail> + Send + 'static,
) -> Result<Changed, Fail> {
    st.store.update(change).await.map_err(|e| match e {
        UpdateError::Rejected(e) => e,
        UpdateError::Io(e) => Fail::common(Code::Internal, e.to_string()),
        UpdateError::Closed => manager::gone(),
    })
}

/// The second half of [`save`].
pub(super) async fn tell(st: &St, resource: &str, written: Changed) {
    if written == Changed::Written {
        manager::publish_change(&st.core, resource).await;
        st.downloads.wake();
        // Without a manager the module is stopping: the next start converges.
        let _ = st.tx.send(Msg::Converge);
    }
}

fn refused(e: Invalid) -> Fail {
    e.fail("shoes.invalid_model")
}

async fn validate(st: &St, model: &Model) -> Result<(), Fail> {
    let known = st.core.tunnels().await.map_err(Fail::from)?;
    let data = st.store.get().clone();
    let stored = data.model.tunnels();
    for (field, member) in model.named() {
        if let Member::Tunnel(id) = member
            && !stored.contains(&id)
            && !known.iter().any(|t| t.id == id)
        {
            return Err(refused(Invalid::at(field, format!("there is no tunnel {id}"))));
        }
    }
    data.knows_proxies(model).map_err(refused)?;
    let _turn = st.validating.lock().await;
    let dir = st.run_dir.join("validate");
    let config = model
        .engine_config(
            &data.proxies,
            &links(known),
            "opkgtun0",
            &dir,
            &st.data_dir,
            &Secret::new("check"),
        )
        .map_err(refused)?;
    let Ok(engine @ EngineInfo::Ready { .. }) = engine(st).await? else {
        return Ok(());
    };
    let executable = st.engine.executable().to_path_buf();
    let checked = blocking(move || {
        std::fs::create_dir_all(&dir).map_err(CheckError::Io)?;
        let file = ConfigFile::in_dir(&dir);
        file.stage(&render(&config).expect("it has just rendered"))
            .map_err(CheckError::Io)?;
        LaunchSpec::authorize(executable, file, &engine)
            .expect("the engine is ready")
            .check(&config.controller.secret)
    })
    .await?;
    match checked {
        Ok(()) => Ok(()),
        // shoes names no place in the model.
        Err(e @ CheckError::Rejected { .. }) => {
            let fail = Fail::module(400, "shoes.invalid_model", e.to_string());
            Err(fail.with_details(json!({ "stage": "check" })))
        }
        Err(e) => Err(Fail::common(Code::Internal, e.to_string())),
    }
}
