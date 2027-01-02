//! The model as the page reads and writes it (B42).

use super::*;
use awgm_store::Changed;

use crate::config::{Secret, render};
use crate::data::{Beside, Invalid, Model};
use crate::manager::CHECK_PORT;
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
    let next = model.clone();
    apply(&st, &model, move |_| Ok(next)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// B42: `candidate` is checked whole, then what `make` gives of the data as it
/// is at the write becomes the model.
pub(super) async fn apply(
    st: &St,
    candidate: &Model,
    make: impl FnOnce(&Data) -> Result<Model, Fail> + Send + 'static,
) -> Result<(), Fail> {
    validate(st, candidate).await?;
    let set = move |data: &mut Data| {
        let model = make(data)?;
        data.knows_proxies(&model).map_err(refused)?;
        data.set_model(model);
        Ok(())
    };
    save(st, manager::MODEL, set).await?;
    // The rule by it can be new.
    st.autolist.notify_one();
    Ok(())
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
    let data = st.store.get().clone();
    let known = Exits::read_for(&st.core, &st.net, &model.named_exits()).await.map_err(Fail::from)?;
    let stored = data.model.named_exits();
    for (place, member) in model.named() {
        if let Some(exit) = member.exit().filter(|exit| !stored.contains(exit))
            && let Some(why) = known.refusal(&exit)
        {
            return Err(refused(Invalid::at(place.to_string(), why)));
        }
    }
    data.knows_proxies(model).map_err(refused)?;
    let _turn = st.validating.lock().await;
    let dir = st.run_dir.join("validate");
    let config = model
        .engine_config(
            &Beside { proxies: &data.proxies, autolist: &data.autolist, check_port: CHECK_PORT },
            &known.links(),
            "opkgtun0",
            &dir,
            &st.data_dir,
            // Cut out of what shoes says: no word of its own.
            &Secret::new("awgm-validate"),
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
