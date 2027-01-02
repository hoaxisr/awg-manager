//! The streams of the controller: JSON notices over a WebSocket, which a thread
//! of its own follows.

use std::io::BufReader;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use serde::de::DeserializeOwned;

use super::{Client, ControllerError, PATIENCE};
use crate::http::{self, Message};

/// The notices of one stream; after an error it is over.
#[derive(Debug)]
pub(crate) struct Notices {
    reader: BufReader<UnixStream>,
}

impl Notices {
    /// Waits for the next notice; the first comes at once.
    pub(crate) fn next<T: DeserializeOwned>(&mut self) -> Result<T, ControllerError> {
        let mut message = Message::next(&mut self.reader)?;
        Ok(serde_json::from_reader(&mut message)?)
    }
}

/// Ends a stream from another thread, a waiting read included.
#[derive(Debug)]
pub struct StreamCloser(UnixStream);

impl StreamCloser {
    pub fn close(self) {
        // Fails only when the connection is gone already.
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

impl Client {
    pub(crate) fn notices(&self, target: &str) -> Result<(Notices, StreamCloser), ControllerError> {
        let reader = http::websocket(&self.socket, &self.secret, target, PATIENCE)?;
        let closer = reader.get_ref().try_clone().map_err(ControllerError::Lost)?;
        Ok((Notices { reader }, StreamCloser(closer)))
    }
}

/// Follows the stream `target` of one shoes: `told` gets what `next` makes of
/// the notices, and at last why the stream ended. It ends when `next` fails, the
/// closer is used or shoes goes.
pub(crate) fn follow<T>(
    client: Arc<Client>,
    target: &str,
    mut next: impl FnMut(&Client, &mut Notices) -> Result<T, ControllerError> + Send + 'static,
    told: impl Fn(Result<T, ControllerError>) + Send + 'static,
) -> Result<StreamCloser, ControllerError> {
    let (mut notices, closer) = client.notices(target)?;
    std::thread::Builder::new()
        .name("shoes-stream".to_owned())
        .spawn(move || {
            loop {
                let said = next(&client, &mut notices);
                let over = said.is_err();
                told(said);
                if over {
                    return;
                }
            }
        })
        .map_err(ControllerError::Lost)?;
    Ok(closer)
}
