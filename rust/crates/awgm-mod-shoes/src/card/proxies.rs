//! A row per proxy (R105): the node it uses, or why it has none.

use awgm_proto::card::{Row, Tone, cut, l10n};

use super::{NAME_SHOWN, served};
use crate::api::NodesOut;
use crate::data::{Model, ProxyModel};

/// `found` is what shoes told of its nodes, when it did.
pub(super) fn rows(proxies: &[ProxyModel], model: &Model, found: Option<&NodesOut>) -> Vec<Row> {
    proxies
        .iter()
        .map(|proxy| {
            let title = cut(&proxy.title, NAME_SHOWN);
            let label = l10n(format!("Прокси «{title}»"), format!("Proxy “{title}”"));
            if !proxy.enabled {
                return Row::new(label, l10n("Выключен", "Off")).tone(Tone::Off);
            }
            if proxy.usable_keys(model).is_empty() {
                return Row::new(label, l10n("Нет узлов", "No nodes")).tone(Tone::Warn);
            }
            let told = found.and_then(|f| f.proxies.iter().find(|p| p.id == proxy.id));
            let node = told.and_then(|p| p.nodes.iter().find(|n| p.now.as_ref() == Some(&n.key)));
            match node {
                Some(node) => served(label, &node.name, node.delay_ms),
                None => Row::new(label, "—"),
            }
        })
        .collect()
}
