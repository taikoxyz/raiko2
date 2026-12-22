//! Versioned local channel between the HTTP relay and its single SGX worker.
//! Framing detects loss of synchronization. It gives no authority to the peer.

pub mod config;

use anyhow::{Result, ensure};
use config::{RuntimeMode, ServiceConfig};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

const MAGIC: &[u8; 4] = b"RSG1";
const MAX_REPLY: usize = 1024 * 1024;

/// Only these operations can cross the worker boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Operation {
    /// One proposal.
    Shasta = 1,
    /// Aggregate a contiguous group of proposals.
    Aggregate = 2,
    /// An Etna range, only when that profile was selected.
    Etna = 3,
}

impl Operation {
    /// Per-frame byte ceiling, enforced independently on each side.
    #[must_use]
    pub const fn max_bytes(self) -> usize {
        match self {
            Self::Shasta => 256 * 1024 * 1024,
            Self::Aggregate => 64 * 1024 * 1024,
            Self::Etna => 512 * 1024 * 1024,
        }
    }
}

/// A complete, length-bounded request.
pub struct Request {
    /// Per-connection serial number.
    pub id: u64,
    /// Worker operation.
    pub op: Operation,
    /// Unchanged HTTP body.
    pub body: Vec<u8>,
}

/// Response serialized by the worker, for forwarding without interpretation.
#[derive(Debug)]
pub struct Reply {
    /// One of the explicitly supported response classes.
    pub status: u16,
    /// Encoded proof envelope.
    pub body: Vec<u8>,
}

// The fixed prefix identifies the protocol, mode, route set, instance and budget.
// The public address that follows is diagnostic. It cannot authenticate a proof.
fn hello(mode: RuntimeMode, config: &ServiceConfig) -> [u8; 18] {
    let mut bytes = [0; 18];
    bytes[..4].copy_from_slice(MAGIC);
    bytes[4] = u8::from(mode == RuntimeMode::Tee);
    bytes[5] = u8::from(config.fork.eq_ignore_ascii_case("etna"));
    bytes[6..10].copy_from_slice(&config.instance_id.to_be_bytes());
    bytes[10..].copy_from_slice(&(config.etna_max_blocks as u64).to_be_bytes());
    bytes
}

/// Announce the worker after loading the signing identity.
///
/// # Errors
/// Returns an error if the connection fails.
pub async fn announce(
    stream: &mut (impl AsyncWrite + Unpin),
    mode: RuntimeMode,
    config: &ServiceConfig,
    signer: &[u8; 20],
) -> Result<()> {
    stream.write_all(&hello(mode, config)).await?;
    stream.write_all(signer).await?;
    stream.flush().await?;
    Ok(())
}

/// Check local protocol and configuration agreement before opening HTTP.
///
/// # Errors
/// Rejects missing, incomplete or incompatible worker announcements.
pub async fn check_hello(
    stream: &mut (impl AsyncRead + Unpin),
    mode: RuntimeMode,
    config: &ServiceConfig,
) -> Result<[u8; 20]> {
    let mut bytes = [0; 18];
    stream.read_exact(&mut bytes).await?;
    ensure!(bytes == hello(mode, config), "incompatible SGX worker");
    let mut address = [0; 20];
    stream.read_exact(&mut address).await?;
    ensure!(address != [0; 20], "missing SGX worker identity");
    Ok(address)
}

// Network byte order: magic/version, operation, status (0 for request), id, length.
async fn send(
    stream: &mut (impl AsyncWrite + Unpin),
    op: Operation,
    status: u16,
    id: u64,
    body: &[u8],
) -> Result<()> {
    let limit = payload_limit(op, status)?;
    ensure!(body.len() <= limit, "SGX frame exceeds limit");
    let mut header = [0; 19];
    header[..4].copy_from_slice(MAGIC);
    header[4] = op as u8;
    header[5..7].copy_from_slice(&status.to_be_bytes());
    header[7..15].copy_from_slice(&id.to_be_bytes());
    header[15..].copy_from_slice(&u32::try_from(body.len())?.to_be_bytes());
    stream.write_all(&header).await?;
    stream.write_all(body).await?;
    stream.flush().await?;
    Ok(())
}

fn payload_limit(op: Operation, status: u16) -> Result<usize> {
    match status {
        0 => Ok(op.max_bytes()),
        200 | 400 | 413 | 500 => Ok(MAX_REPLY),
        _ => anyhow::bail!("unknown worker result class"),
    }
}

async fn header(stream: &mut (impl AsyncRead + Unpin)) -> Result<Option<(Operation, u16, u64)>> {
    let mut magic = [0; 4];
    // EOF is clean only between frames. A partial prefix is a transport failure.
    if stream.read(&mut magic[..1]).await? == 0 {
        return Ok(None);
    }
    stream.read_exact(&mut magic[1..]).await?;
    ensure!(magic == *MAGIC, "incompatible SGX frame");
    let op = match stream.read_u8().await? {
        1 => Operation::Shasta,
        2 => Operation::Aggregate,
        3 => Operation::Etna,
        _ => anyhow::bail!("unknown worker operation"),
    };
    Ok(Some((
        op,
        stream.read_u16().await?,
        stream.read_u64().await?,
    )))
}

async fn payload(stream: &mut (impl AsyncRead + Unpin), limit: usize) -> Result<Vec<u8>> {
    let length = stream.read_u32().await? as usize;
    ensure!(length <= limit, "SGX frame exceeds limit");
    let mut bytes = vec![0; length];
    stream.read_exact(&mut bytes).await?;
    Ok(bytes)
}

/// Read one request or return None on a clean disconnect between frames.
///
/// # Errors
/// Rejects replies, unknown operations and oversized or partial frames.
pub async fn receive(stream: &mut (impl AsyncRead + Unpin)) -> Result<Option<Request>> {
    let Some((op, status, id)) = header(stream).await? else {
        return Ok(None);
    };
    ensure!(status == 0, "expected worker request");
    Ok(Some(Request {
        op,
        id,
        body: payload(stream, op.max_bytes()).await?,
    }))
}

/// Write one complete worker response.
///
/// # Errors
/// Fails on unsupported result classes, excessive length or transport errors.
pub async fn respond(
    stream: &mut (impl AsyncWrite + Unpin),
    op: Operation,
    id: u64,
    reply: &Reply,
) -> Result<()> {
    ensure!(reply.status != 0, "expected worker reply");
    send(stream, op, reply.status, id, &reply.body).await
}

/// Run one request, with no pipelining or retries. Discard the stream on failure.
///
/// # Errors
/// Rejects mismatches, invalid result classes, oversized or partial responses.
pub async fn exchange(
    stream: &mut (impl AsyncRead + AsyncWrite + Unpin),
    op: Operation,
    id: u64,
    body: &[u8],
) -> Result<Reply> {
    send(stream, op, 0, id, body).await?;
    let (echo_op, status, echo_id) = header(stream)
        .await?
        .ok_or_else(|| anyhow::anyhow!("missing worker reply"))?;
    ensure!(
        status != 0 && echo_op == op && echo_id == id,
        "mismatched SGX reply"
    );
    Ok(Reply {
        status,
        body: payload(stream, payload_limit(op, status)?).await?,
    })
}

#[cfg(test)]
mod tests;
