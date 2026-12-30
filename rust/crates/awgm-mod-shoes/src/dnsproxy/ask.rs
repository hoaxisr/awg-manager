//! One query put to shoes over its two sockets (B93).

use std::io;
use std::path::Path;

use awgm_net::{read_message, write_message};
use tokio::net::UnixStream;

use super::wire::judged;

/// The sockets of shoes in `AWGM_RUN_DIR`: the judging group and the one that
/// shares the pool of the TUN.
pub const JUDGE: &str = "judge.sock";
pub const FAKE: &str = "fake.sock";

/// shoes gave no answer at all.
#[derive(Debug, PartialEq, Eq)]
pub enum Lost {
    /// Nobody listens.
    Absent,
    /// The connection ended: shoes did, or it cannot read the query.
    Closed,
}

/// What the client gets for `query`: the judgement itself, or the answer of
/// `fake.sock` when a rule names the query. `None`: shoes answered with what no
/// client may get, a message of another id, an unreadable one or an address of
/// the judging pool.
pub async fn ask(run_dir: &Path, query: &[u8]) -> Result<Option<Vec<u8>>, Lost> {
    let mut reply = exchange(&run_dir.join(JUDGE), query).await?;
    if verdict(query, &reply) == Some(true) {
        reply = exchange(&run_dir.join(FAKE), query).await?;
    }
    Ok((verdict(query, &reply) == Some(false)).then_some(reply))
}

fn verdict(query: &[u8], reply: &[u8]) -> Option<bool> {
    if reply.get(..2) == query.get(..2) { judged(reply) } else { None }
}

/// A connection for each query: on one shoes answers strictly in turn, and a
/// name whose resolver is silent would hold up all the others.
async fn exchange(socket: &Path, query: &[u8]) -> Result<Vec<u8>, Lost> {
    let mut stream = UnixStream::connect(socket).await.map_err(|_| Lost::Absent)?;
    let answer = async {
        write_message(&mut stream, query).await?;
        read_message(&mut stream, usize::from(u16::MAX)).await
    };
    answer.await.map_err(|_: io::Error| Lost::Closed)
}
