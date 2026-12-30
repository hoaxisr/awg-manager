//! What there is to bind to now: the tunnels of the core and the connections of
//! the router (B47, B89).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::ndms::IfaceOut;
use awgm_proto::tunnel::Tunnel;
use serde::Serialize;

use crate::data::Exit;

/// The devices of the kernel, with their flags.
pub const NET: &str = "/sys/class/net";

/// `IFF_POINTOPOINT` and `IFF_NOARP`. shoes binds a UDP socket to the device, and
/// the kernel then takes the address itself for a neighbour of it: a device that
/// asks for neighbours, as Ethernet does, sends nothing.
const NO_NEIGHBOURS: u32 = 0x10 | 0x80;

pub struct Exits {
    tunnels: Vec<Tunnel>,
    ifaces: Vec<IfaceOut>,
    net: PathBuf,
}

/// A connection of the router as the page shows it.
#[derive(Debug, PartialEq, Serialize)]
pub struct IfaceView {
    pub id: String,
    /// Its description in the router, else its id.
    pub name: String,
    /// In the words of the core for a tunnel: `running`, `starting`, `stopped`,
    /// `error`.
    pub state: &'static str,
}

impl Exits {
    /// Both kinds, or the tunnels alone for one who uses no other (`None`): what
    /// does not need the router does not wait for it. `Some(true)`: the router's
    /// list is read anew, for a person who is looking.
    pub async fn read(core: &Core, net: &Path, ifaces: Option<bool>) -> Result<Exits, CoreError> {
        Ok(Exits {
            tunnels: core.tunnels().await?,
            ifaces: match ifaces {
                Some(fresh) => core.ndms_interfaces(fresh).await?,
                None => Vec::new(),
            },
            net: net.to_owned(),
        })
    }

    /// What `used` needs of [`Exits::read`].
    pub async fn read_for(core: &Core, net: &Path, used: &BTreeSet<Exit>) -> Result<Exits, CoreError> {
        let ifaces = used.iter().any(|exit| matches!(exit, Exit::Iface(_)));
        Exits::read(core, net, ifaces.then_some(false)).await
    }

    /// The device of everything that has one and can be bound to it.
    pub fn links(&self) -> BTreeMap<Exit, String> {
        let tunnels = self.tunnels.iter().filter_map(|t| Some((Exit::Tunnel(t.id.clone()), t.link.as_ref()?.kernel.clone())));
        let ifaces = self.ifaces.iter().filter_map(|i| {
            let id = i.id.clone().try_into().ok()?;
            Some((Exit::Iface(id), self.device(i)?.to_owned()))
        });
        tunnels.chain(ifaces).collect()
    }

    /// The device of `iface`, when a socket bound to it sends without a gateway.
    fn device<'a>(&self, iface: &'a IfaceOut) -> Option<&'a str> {
        let kernel = iface.kernel.as_deref()?;
        let flags = fs::read_to_string(self.net.join(kernel).join("flags")).ok()?;
        let flags = u32::from_str_radix(flags.trim().strip_prefix("0x")?, 16).ok()?;
        (flags & NO_NEIGHBOURS != 0).then_some(kernel)
    }

    fn iface(&self, id: &str) -> Option<&IfaceOut> {
        self.ifaces.iter().find(|i| i.id == id)
    }

    /// The name the user gave it.
    pub fn name(&self, exit: &Exit) -> Option<String> {
        match exit {
            Exit::Tunnel(id) => self.tunnels.iter().find(|t| t.id == *id).map(|t| t.name.clone()),
            Exit::Iface(id) => self.iface(id.as_str()).map(name),
        }
    }

    /// Why `exit` cannot be chosen; `None`: it can.
    pub fn refusal(&self, exit: &Exit) -> Option<String> {
        let id = match exit {
            Exit::Tunnel(id) => {
                let known = self.tunnels.iter().any(|t| t.id == *id);
                return (!known).then(|| format!("there is no tunnel {id}"));
            }
            Exit::Iface(id) => id.as_str(),
        };
        let Some(iface) = self.iface(id) else {
            return Some(format!("the router has no interface {id}"));
        };
        if iface.own {
            Some(format!("{id} is an interface of AWG Manager, not a connection of the router"))
        } else if !iface.global {
            Some(format!("{id} is not a connection to the internet"))
        } else if iface.kernel.is_none() {
            Some(format!("{id} has no device now"))
        } else if self.device(iface).is_none() {
            Some(format!("{id} needs a gateway, and shoes cannot send through it"))
        } else {
            None
        }
    }

    /// The connections that can be chosen, and those of `used` that the router
    /// has, whatever became of them.
    pub fn shown(&self, used: &BTreeSet<Exit>) -> Vec<IfaceView> {
        let shown = |i: &&IfaceOut| {
            let exit = i.id.clone().try_into().map(Exit::Iface);
            exit.is_ok_and(|exit| used.contains(&exit) || self.refusal(&exit).is_none())
        };
        let view = |i: &IfaceOut| IfaceView { id: i.id.clone(), name: name(i), state: self.state(i) };
        self.ifaces.iter().filter(shown).map(view).collect()
    }

    fn state(&self, iface: &IfaceOut) -> &'static str {
        if iface.conf == "disabled" {
            "stopped"
        } else if iface.kernel.is_some() && self.device(iface).is_none() {
            "error"
        } else if iface.kernel.is_some() && iface.link_up {
            "running"
        } else {
            "starting"
        }
    }
}

fn name(iface: &IfaceOut) -> String {
    let given = iface.description.trim();
    if given.is_empty() { iface.id.clone() } else { given.to_owned() }
}
