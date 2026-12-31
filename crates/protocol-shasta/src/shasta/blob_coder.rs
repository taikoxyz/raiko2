//! Shasta blob sidecar coder from taiko-client-rs, with a decoder for verifiers.

use alloy_eips::eip4844::BYTES_PER_BLOB;
pub use taiko_client_protocol::shasta::BlobCoder;

/// Bytes of a group of four field elements.
const GROUP: usize = 128;
/// Payload bytes of a group. The first group also holds the version and the payload length.
const GROUP_PAYLOAD: usize = 127;
const HEADER: usize = 4;
/// Payload bytes of a full blob.
const MAX_PAYLOAD: usize = BYTES_PER_BLOB / GROUP * GROUP_PAYLOAD - HEADER;

/// Appends the payload of a blob to `payload` and returns its length.
///
/// Accepts the same blobs as [`BlobCoder::decode_blob`] and returns the same bytes. `None` means
/// that the encoding is invalid. `payload` then ends with unspecified bytes.
///
/// Each group holds four chunks of 31 bytes. The low six bits before each chunk hold the three
/// bytes that go between the chunks.
#[must_use]
pub fn decode_blob(blob: &[u8; BYTES_PER_BLOB], payload: &mut Vec<u8>) -> Option<usize> {
    let [_, version, a, b, c, ..] = *blob;
    let len = u32::from_be_bytes([0, a, b, c]) as usize;
    if version != 0 || len > MAX_PAYLOAD {
        return None;
    }
    let start = payload.len();
    let used = (len + HEADER).div_ceil(GROUP_PAYLOAD) * GROUP;
    let (groups, padding) = blob.split_at(used);
    payload.reserve(used);
    for (i, group) in groups.as_chunks::<GROUP>().0.iter().enumerate() {
        let [h0, h1, h2, h3] = [group[0], group[32], group[64], group[96]];
        // Like `BlobCoder`, this does not check the high bits of the first field element.
        let (first, checked) = if i == 0 { (1 + HEADER, 0) } else { (1, h0) };
        if (checked | h1 | h2 | h3) >= 0x40 {
            return None;
        }
        payload.extend_from_slice(&group[first..32]);
        payload.push((h0 & 0x3f) | ((h1 & 0x30) << 2));
        payload.extend_from_slice(&group[33..64]);
        payload.push((h1 & 0x0f) | ((h3 & 0x0f) << 4));
        payload.extend_from_slice(&group[65..96]);
        payload.push(h2 | ((h3 & 0x30) << 2));
        payload.extend_from_slice(&group[97..]);
    }
    let end = start + len;
    if payload[end..].iter().any(|&byte| byte != 0) || !is_zero(padding) {
        return None;
    }
    payload.truncate(end);
    Some(len)
}

fn is_zero(bytes: &[u8]) -> bool {
    // SAFETY: Every bit pattern is a valid `u64`.
    #[allow(unsafe_code)]
    let (head, words, tail) = unsafe { bytes.align_to::<u64>() };
    let (chunks, rest) = words.as_chunks::<8>();
    head.iter().chain(tail).all(|&byte| byte == 0)
        && rest.iter().all(|&word| word == 0)
        && chunks
            .iter()
            .all(|chunk| chunk.iter().fold(0, |bits, word| bits | word) == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloy_eips::eip4844::{Blob, builder::SidecarBuilder};

    fn check(blob: &Blob) -> Option<Vec<u8>> {
        let mut payload = b"prefix".to_vec();
        let len = decode_blob(&blob.0, &mut payload);
        let expected = BlobCoder::decode_blob(blob);
        assert_eq!(len, expected.as_ref().map(Vec::len));
        if let Some(expected) = &expected {
            assert_eq!(&payload[..6], b"prefix");
            assert_eq!(&payload[6..], expected);
        }
        expected
    }

    fn encode(len: usize) -> Blob {
        let payload: Vec<u8> = (0..len).map(|i| (i * 167 % 255) as u8 + 1).collect();
        if len == 0 {
            return Blob::ZERO;
        }
        SidecarBuilder::<BlobCoder>::from_slice(&payload).take()[0]
    }

    #[test]
    fn decodes_the_same_payloads() {
        let near_groups = [1, 2, 3, 512, 1023, 1024]
            .into_iter()
            .flat_map(|groups| (groups * GROUP_PAYLOAD - HEADER - 2)..=groups * GROUP_PAYLOAD)
            .filter(|&len| len <= MAX_PAYLOAD);
        for len in (0..=260).chain(near_groups) {
            assert_eq!(check(&encode(len)).unwrap().len(), len);
        }
    }

    #[test]
    fn rejects_the_same_blobs() {
        let mut rejected = 0;
        for len in [
            0,
            1,
            26,
            27,
            28,
            100,
            122,
            123,
            124,
            250,
            251,
            MAX_PAYLOAD - 200,
            MAX_PAYLOAD,
        ] {
            let blob = encode(len);
            let used = (len + HEADER).div_ceil(GROUP_PAYLOAD) * GROUP;
            // All bytes of the first two groups, and some at both ends of the last group and of the
            // padding.
            let positions = (0..2 * GROUP)
                .chain(used - GROUP..used)
                .chain(used..used + 20)
                .chain([used + 1001, 70_003, BYTES_PER_BLOB - 9])
                .chain(BYTES_PER_BLOB - 8..BYTES_PER_BLOB)
                .filter(|&i| i < BYTES_PER_BLOB);
            for i in positions {
                for bit in [0x01, 0x10, 0x20, 0x40, 0x80] {
                    let mut blob = blob;
                    blob[i] ^= bit;
                    rejected += usize::from(check(&blob).is_none());
                }
            }
        }
        assert!(rejected > 1000);
    }
}
