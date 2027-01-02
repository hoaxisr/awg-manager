//! Доказательство права модуля (П14): методы фасада для модулей принимают `&Granted<C>`, а
//! построить его можно только из манифеста с этим правом — вызов без права не компилируется.

use std::marker::PhantomData;

use awgm_proto::manifest::{Capability, Manifest};

pub struct NdmsRead;
pub struct NdmsWrite;
pub struct TunnelsRead;
pub struct TunnelsWrite;
pub struct Ports;
pub struct Publications;
pub struct Policies;
pub struct Backup;

pub trait Cap {
    const CAP: Capability;
}

impl Cap for NdmsRead {
    const CAP: Capability = Capability::NdmsRead;
}

impl Cap for NdmsWrite {
    const CAP: Capability = Capability::NdmsWrite;
}

impl Cap for TunnelsRead {
    const CAP: Capability = Capability::TunnelsRead;
}

impl Cap for TunnelsWrite {
    const CAP: Capability = Capability::TunnelsWrite;
}

impl Cap for Ports {
    const CAP: Capability = Capability::Ports;
}

impl Cap for Publications {
    const CAP: Capability = Capability::Publications;
}

impl Cap for Policies {
    const CAP: Capability = Capability::Policies;
}

impl Cap for Backup {
    const CAP: Capability = Capability::Backup;
}

/// Поле приватное: вне этого модуля значение строит только `from_manifest`.
pub struct Granted<C: Cap>(PhantomData<C>);

impl<C: Cap> Granted<C> {
    pub fn from_manifest(m: &Manifest) -> Option<Granted<C>> {
        let barred = C::CAP.catalog_only() && m.name.is_third_party();
        (m.capabilities.contains(&C::CAP) && !barred).then_some(Granted(PhantomData))
    }
}

/// Манифест с этими правами — для тестов ручек модулей.
#[cfg(test)]
pub(crate) fn manifest(caps: &[&str]) -> Manifest {
    serde_json::from_value(serde_json::json!({
        "name": "hello", "version": crate::VERSION, "contract": awgm_proto::CONTRACT,
        "title": {"ru": "П", "en": "H"}, "description": {"ru": "", "en": ""},
        "bin": "awgm-mod-hello", "executors": [], "requires": {"modules": [], "kmod": false},
        "capabilities": caps, "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
    }))
    .unwrap()
}

/// Право для тестов фасада: из манифеста со всеми правами.
#[cfg(test)]
pub(crate) fn granted<C: Cap>() -> Granted<C> {
    Granted::from_manifest(&manifest(&["tunnels.read", "tunnels.write", "ndms.read", "ndms.write", "ports", "publications", "policies"])).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутация: `from_manifest` всегда `Some` → красный.
    #[test]
    fn granted_only_from_manifest_with_capability() {
        let m = manifest(&["tunnels.read"]);
        assert!(Granted::<TunnelsRead>::from_manifest(&m).is_some());
        assert!(Granted::<TunnelsWrite>::from_manifest(&m).is_none());
        assert!(Granted::<NdmsWrite>::from_manifest(&m).is_none());
        assert!(Granted::<NdmsRead>::from_manifest(&m).is_none());
        assert!(Granted::<Ports>::from_manifest(&m).is_none());
        assert!(Granted::<Ports>::from_manifest(&manifest(&["ports"])).is_some());
        assert!(Granted::<Publications>::from_manifest(&m).is_none());
        assert!(Granted::<Publications>::from_manifest(&manifest(&["publications"])).is_some());
        assert!(Granted::<Policies>::from_manifest(&m).is_none());
        assert!(Granted::<Policies>::from_manifest(&manifest(&["policies"])).is_some());
        let m = manifest(&["ndms.read", "ndms.write"]);
        assert!(Granted::<NdmsRead>::from_manifest(&m).is_some() && Granted::<NdmsWrite>::from_manifest(&m).is_some());
        assert!(Granted::<TunnelsRead>::from_manifest(&m).is_none());
    }
}
