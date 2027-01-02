//! Ends a connection in shoes (B103).

use super::*;
use crate::controller::encoded;

/// An entry of `/connections` by its id; `None` for one that has no [`Ends`].
#[derive(Deserialize)]
#[serde(from = "Entry")]
struct Open(Option<(Box<str>, Ends)>);

#[derive(Deserialize)]
struct Entry {
    id: Box<str>,
    metadata: Metadata,
}

impl From<Entry> for Open {
    fn from(Entry { id, metadata }: Entry) -> Open {
        Open(metadata.ends().map(|ends| (id, ends)))
    }
}

impl Client {
    /// Ends the connections with these `ends`; none is a success. They are looked
    /// up now: shoes answers the same to an id it does not know, and one that was
    /// read before can be of a connection opened anew since.
    pub(crate) fn close(&self, ends: Ends, patience: Duration) -> Result<(), ControllerError> {
        #[derive(Deserialize)]
        struct Body {
            connections: Vec<Open>,
        }
        let body: Body = self.get("/connections", patience)?;
        for (id, _) in body.connections.into_iter().filter_map(|open| open.0).filter(|(_, of)| *of == ends) {
            self.send("DELETE", &format!("/connections/{}", encoded(&id)), "", patience)?;
        }
        Ok(())
    }
}
