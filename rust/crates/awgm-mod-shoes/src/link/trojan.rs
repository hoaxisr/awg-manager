//! `trojan://`, a password and the layers; TLS unless the link says otherwise.

use super::spec::*;
use super::stream::password_layers;
use super::uri::Params;

pub(crate) fn from_params(password: String, params: Params) -> Result<(Proto, Vec<Note>), LinkError> {
    let (password, layers, notes) = password_layers(password, params)?;
    Ok((Proto::Trojan(Trojan { password, layers }), notes))
}
