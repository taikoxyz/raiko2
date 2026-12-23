// Compiled only in the disposable SP1 experiment.
use super::{read_frame, Raiko2EtnaRequest};
use anyhow::{ensure, Context, Result};

fn read_group(input: &mut &[u8], count: usize) -> Result<Vec<Vec<u8>>> {
    ensure!(count <= input.len() / 8, "missing raw frames");
    let mut output = Vec::new();
    for _ in 0..count {
        let frame = read_frame(input)?;
        let pad = 4usize.wrapping_sub(frame.len()) & 7;
        let (padding, rest) = input.split_at_checked(pad).context("missing padding")?;
        ensure!(padding.iter().all(|&b| b == 0), "nonzero padding");
        output.push(frame.to_vec());
        *input = rest;
    }
    Ok(output)
}

pub(super) fn restore(request: &mut Raiko2EtnaRequest, input: &mut &[u8]) -> Result<()> {
    let payload = &mut request.payload;
    let source = &mut payload.data_source;
    let consensus = &mut payload.input.consensus;
    ensure!(
        consensus.original_blocks.is_empty() && source.tx_data_from_blob.is_empty(),
        "mixed inline and framed data"
    );
    consensus.original_blocks = read_group(input, payload.input.range.blocks.len())?;
    source.tx_data_from_blob = read_group(input, source.blob_commitments.len())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_boundaries() {
        let packet = [1, 0, 0, 0, 255, 0, 0, 0, 4, 0, 0, 0, 1, 2, 3, 4, 77];
        let mut buf = packet.as_slice();
        assert_eq!(
            read_group(&mut buf, 2).unwrap(),
            [vec![255], vec![1, 2, 3, 4]]
        );
        assert_eq!(buf, &[77]);
        for end in 0..16 {
            assert!(read_group(&mut &packet[..end], 2).is_err());
        }
        for index in [0, 3, 5, 7, 8, 11] {
            let mut bad = packet;
            bad[index] = 255;
            assert!(read_group(&mut bad.as_slice(), 2).is_err());
        }
    }
}
