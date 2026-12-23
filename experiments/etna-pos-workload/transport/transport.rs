// Native fixture converter for trusted, already accepted ETN9 inputs.
use anyhow::{ensure, Context, Result};
use raiko2_guest_common::etna::wire::{Raiko2EtnaRequest, RAIKO2_ETNA_MAX_REQUEST_BYTES};
use std::{env, fs, io::Write, mem, path::Path};

fn encode(mut request: Raiko2EtnaRequest, aligned: bool) -> Result<Vec<u8>> {
    let input = &mut request.payload.input;
    let source = &mut request.payload.data_source;
    let blocks = mem::take(&mut input.consensus.original_blocks);
    let blobs = mem::take(&mut source.tx_data_from_blob);
    ensure!(blocks.len() == input.range.blocks.len(), "block count");
    ensure!(blobs.len() == source.blob_commitments.len(), "blob count");
    let mut packet = if aligned {
        let packet = request.encode_sp1()?;
        ensure!(packet.starts_with(b"ETP9"), "expected aligned fixture");
        packet
    } else {
        request.encode()?
    };
    packet[..4].copy_from_slice(if aligned { b"EPX1" } else { b"ETX1" });
    let offset = 8 + u32::from_le_bytes(packet[4..8].try_into()?) as usize;
    let tail = packet.split_off(offset);
    for frame in blocks.into_iter().chain(blobs) {
        packet.extend_from_slice(&u32::try_from(frame.len())?.to_le_bytes());
        packet.extend_from_slice(&frame);
        let padding = 4usize.wrapping_sub(frame.len()) & 7;
        packet.extend_from_slice(&[0; 7][..padding]);
    }
    packet.extend_from_slice(&tail);
    ensure!(
        packet.len() <= RAIKO2_ETNA_MAX_REQUEST_BYTES,
        "packet limit"
    );
    Ok(packet)
}

fn write(path: &Path, bytes: &[u8]) -> Result<()> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(bytes)?;
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [action, path, other] = args.as_slice() else {
        anyhow::bail!("usage: transport pack REF.etn9 DIR | transport check REF.etn9 GO.etx1");
    };
    let bytes = fs::read(path)?;
    ensure!(bytes.starts_with(b"ETN9"), "expected v9");
    let request = Raiko2EtnaRequest::decode(&bytes)?;
    let other = Path::new(other);
    if action == "check" {
        let go = fs::read(other)?;
        ensure!(go.starts_with(b"ETX1"), "expected ETX1");
        ensure!(
            Raiko2EtnaRequest::decode_owned(go)?.encode()? == request.encode()?,
            "roundtrip"
        );
    } else {
        ensure!(action == "pack", "unknown action");
        let stem = Path::new(path).file_stem().context("fixture name")?;
        let output = other.join(stem);
        // Witness deserialization can sort nodes and indices. Give both encoders the same input.
        let canonical = request.encode()?;
        let baseline = request.encode_sp1()?;
        ensure!(baseline.starts_with(b"ETP9"), "expected aligned fixture");
        let external = encode(request.clone(), false)?;
        ensure!(
            Raiko2EtnaRequest::decode(&external)?.encode()? == canonical,
            "roundtrip"
        );
        let aligned = encode(request, true)?;
        write(&output.with_extension("etn9"), &canonical)?;
        write(&output.with_extension("etp9"), &baseline)?;
        write(&output.with_extension("etx1"), &external)?;
        write(&output.with_extension("epx1"), &aligned)?;
    }
    Ok(())
}
