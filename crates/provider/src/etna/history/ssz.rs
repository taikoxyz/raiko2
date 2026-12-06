//! Private JSON-to-SSZ witness production; acceptance remains in protocol-etna.
use alloy_primitives::B256;
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Result, fail};

/// Fixed declarations only. No endpoint-selected or request-selected schema is accepted.
#[derive(Clone, Copy)]
pub(super) enum Type {
    UInt(usize),
    Bool,
    Bytes(u64),
    ByteList(u64),
    BitVector(u64),
    BitList(u64),
    Vector(&'static Type, u64),
    List(&'static Type, u64),
    Container(&'static [(&'static str, &'static Type)]),
}

pub(super) fn pair(left: B256, right: B256) -> B256 {
    B256::from(<[u8; 32]>::from(
        Sha256::new()
            .chain_update(left)
            .chain_update(right)
            .finalize(),
    ))
}

pub(super) fn scalar(value: u64) -> B256 {
    let mut bytes = [0; 32];
    bytes[..8].copy_from_slice(&value.to_le_bytes());
    B256::from(bytes)
}

fn zero(depth: u32) -> B256 {
    (0..depth).fold(B256::ZERO, |root, _| pair(root, root))
}

const fn depth(limit: u64) -> u32 {
    limit.saturating_sub(1).bit_width()
}

/// Work and storage depend on actual input, never the SSZ declared maximum capacity.
pub(super) fn merkleize(chunks: &[B256], limit: u64) -> Result<B256> {
    let count = u64::try_from(chunks.len()).map_err(|_| fail("SSZ chunk count overflow"))?;
    if count > limit {
        return Err(fail("SSZ chunks exceed Merkle capacity"));
    }
    let depth = depth(limit);
    let mut frontier = [None; 65];
    for chunk in chunks {
        let mut node = *chunk;
        let mut level = 0;
        while let Some(left) = frontier[level].take() {
            node = pair(left, node);
            level += 1;
        }
        frontier[level] = Some(node);
    }
    if count == 0 {
        return Ok(zero(depth));
    }
    if 1u64.checked_shl(depth) == Some(count) {
        return frontier[depth as usize].ok_or_else(|| fail("invalid SSZ frontier"));
    }
    let mut node = B256::ZERO;
    let mut size = count;
    let mut padding = B256::ZERO;
    for level in 0..depth {
        node = if size & 1 == 1 {
            pair(
                frontier[level as usize].ok_or_else(|| fail("invalid SSZ frontier"))?,
                node,
            )
        } else {
            pair(node, padding)
        };
        size >>= 1;
        padding = pair(padding, padding);
    }
    Ok(node)
}

/// Leaf-to-root branch, using only actual nodes plus logarithmic zero padding.
pub(super) fn branch(chunks: &[B256], mut index: usize, limit: u64) -> Result<Vec<B256>> {
    if index >= chunks.len() || u64::try_from(chunks.len()).unwrap_or(u64::MAX) > limit {
        return Err(fail("SSZ branch index or capacity mismatch"));
    }
    let mut values = chunks.to_vec();
    let mut siblings = Vec::with_capacity(depth(limit) as usize);
    let mut padding = B256::ZERO;
    for _ in 0..depth(limit) {
        siblings.push(values.get(index ^ 1).copied().unwrap_or(padding));
        if !values.len().is_multiple_of(2) {
            values.push(padding);
        }
        values = values
            .as_chunks::<2>()
            .0
            .iter()
            .map(|nodes| pair(nodes[0], nodes[1]))
            .collect();
        index >>= 1;
        padding = pair(padding, padding);
    }
    Ok(siblings)
}

pub(super) fn uint_bytes(value: &Value, width: usize) -> Result<Vec<u8>> {
    let decimal = match value {
        Value::String(text) => text.clone(),
        Value::Number(number) if number.is_u64() => number.to_string(),
        _ => {
            return Err(fail(
                "SSZ unsigned integer must be an exact decimal integer",
            ));
        }
    };
    if decimal.is_empty() || !decimal.bytes().all(|b| b.is_ascii_digit()) {
        return Err(fail("invalid SSZ unsigned decimal integer"));
    }
    // The largest fixed integer is uint256. Reject excessively long source scalars early.
    let decimal = decimal.trim_start_matches('0');
    if width == 0 || width > 32 || decimal.len() > width * 3 {
        return Err(fail("SSZ unsigned integer exceeds width"));
    }
    let mut bytes = vec![0u8; width];
    for digit in decimal.bytes() {
        let mut carry = u16::from(digit - b'0');
        for byte in &mut bytes {
            let word = u16::from(*byte) * 10 + carry;
            *byte = word.to_le_bytes()[0];
            carry = word >> 8;
        }
        if carry != 0 {
            return Err(fail("SSZ unsigned integer exceeds width"));
        }
    }
    Ok(bytes)
}

pub(super) fn uint64(value: &Value) -> Result<u64> {
    let bytes = uint_bytes(value, 8)?;
    Ok(u64::from_le_bytes(
        bytes.try_into().map_err(|_| fail("invalid uint64 width"))?,
    ))
}

fn nibble(byte: u8) -> Result<u8> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(fail("invalid SSZ hex digit")),
    }
}

pub(super) fn hex_bytes(value: &Value) -> Result<Vec<u8>> {
    let text = value
        .as_str()
        .and_then(|v| v.strip_prefix("0x"))
        .ok_or_else(|| fail("SSZ bytes require a 0x-prefixed hex string"))?;
    if !text.len().is_multiple_of(2) {
        return Err(fail("SSZ hex string has an odd length"));
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|digits| Ok(nibble(digits[0])? * 16 + nibble(digits[1])?))
        .collect()
}

pub(super) fn root(value: &Value) -> Result<B256> {
    let bytes = hex_bytes(value)?;
    B256::try_from(bytes.as_slice()).map_err(|_| fail("SSZ root must contain 32 bytes"))
}

fn chunks(bytes: &[u8]) -> Vec<B256> {
    bytes
        .chunks(32)
        .map(|chunk| {
            let mut node = [0; 32];
            node[..chunk.len()].copy_from_slice(chunk);
            B256::from(node)
        })
        .collect()
}

fn mix_length(root: B256, length: u64) -> B256 {
    pair(root, scalar(length))
}

pub(super) fn field_roots(ty: &Type, value: &Value) -> Result<Vec<B256>> {
    let Type::Container(fields) = ty else {
        return Err(fail("SSZ type is not a container"));
    };
    let object = value
        .as_object()
        .ok_or_else(|| fail("SSZ container must be a JSON object"))?;
    if object.len() != fields.len() || fields.iter().any(|(name, _)| !object.contains_key(*name)) {
        return Err(fail("SSZ container JSON fields mismatch"));
    }
    fields
        .iter()
        .map(|(name, ty)| {
            hash_json(ty, &object[*name])
                .map_err(|error| fail(format!("SSZ field {name}: {error}")))
        })
        .collect()
}

fn hash_bytes(ty: &Type, value: &Value, size: u64) -> Result<B256> {
    let mut bytes = hex_bytes(value)?;
    let byte_len = u64::try_from(bytes.len()).map_err(|_| fail("SSZ byte length overflow"))?;
    match *ty {
        Type::Bytes(_) if byte_len == size => merkleize(&chunks(&bytes), size.div_ceil(32)),
        Type::ByteList(_) if byte_len <= size => Ok(mix_length(
            merkleize(&chunks(&bytes), size.div_ceil(32))?,
            byte_len,
        )),
        Type::BitVector(_) if byte_len == size.div_ceil(8) => {
            if !size.is_multiple_of(8) && bytes.last().is_some_and(|b| b >> (size % 8) != 0) {
                return Err(fail("SSZ bitvector has nonzero padding"));
            }
            merkleize(&chunks(&bytes), size.div_ceil(256))
        }
        Type::BitList(_) => {
            let last = *bytes
                .last()
                .filter(|b| **b != 0)
                .ok_or_else(|| fail("SSZ bitlist lacks termination bit"))?;
            let top = last.ilog2();
            let bit_len = (byte_len - 1)
                .checked_mul(8)
                .and_then(|v| v.checked_add(u64::from(top)))
                .ok_or_else(|| fail("SSZ bitlist length overflow"))?;
            if bit_len > size {
                return Err(fail("SSZ bitlist exceeds limit"));
            }
            if top == 0 {
                bytes.pop();
            } else if let Some(last) = bytes.last_mut() {
                *last ^= 1 << top;
            }
            Ok(mix_length(
                merkleize(&chunks(&bytes), size.div_ceil(256))?,
                bit_len,
            ))
        }
        _ => Err(fail("SSZ byte or bit length mismatch")),
    }
}

pub(super) fn hash_json(ty: &Type, value: &Value) -> Result<B256> {
    match *ty {
        Type::UInt(width) => merkleize(&chunks(&uint_bytes(value, width)?), 1),
        Type::Bool => {
            let value = value
                .as_bool()
                .ok_or_else(|| fail("SSZ Boolean requires a JSON Boolean"))?;
            Ok(scalar(u64::from(value)))
        }
        Type::Bytes(size) | Type::ByteList(size) | Type::BitVector(size) | Type::BitList(size) => {
            hash_bytes(ty, value, size)
        }
        Type::Container(_) => {
            let roots = field_roots(ty, value)?;
            merkleize(&roots, roots.len() as u64)
        }
        Type::Vector(element, limit) | Type::List(element, limit) => {
            let values = value
                .as_array()
                .ok_or_else(|| fail("SSZ sequence must be a JSON array"))?;
            let count =
                u64::try_from(values.len()).map_err(|_| fail("SSZ sequence length overflow"))?;
            if count > limit || matches!(ty, Type::Vector(..)) && count != limit {
                return Err(fail(
                    "SSZ sequence length exceeds limit or vector length differs",
                ));
            }
            let root = if let Type::UInt(_) | Type::Bool = *element {
                let width = if let Type::UInt(width) = *element {
                    width
                } else {
                    1
                };
                let actual_bytes = values
                    .len()
                    .checked_mul(width)
                    .ok_or_else(|| fail("SSZ packed length overflow"))?;
                let mut bytes = Vec::with_capacity(actual_bytes);
                for value in values {
                    if let Type::UInt(_) = *element {
                        bytes.extend_from_slice(&uint_bytes(value, width)?);
                    } else {
                        bytes.push(u8::from(
                            value
                                .as_bool()
                                .ok_or_else(|| fail("SSZ Boolean list requires JSON Booleans"))?,
                        ));
                    }
                }
                let byte_limit = limit
                    .checked_mul(width as u64)
                    .ok_or_else(|| fail("SSZ packed capacity overflow"))?;
                merkleize(&chunks(&bytes), byte_limit.div_ceil(32))?
            } else {
                let roots = values
                    .iter()
                    .map(|value| hash_json(element, value))
                    .collect::<Result<Vec<_>>>()?;
                merkleize(&roots, limit)?
            };
            Ok(if matches!(ty, Type::List(..)) {
                mix_length(root, count)
            } else {
                root
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn scalar_decimal_is_exact_at_uint256_boundary() {
        assert_eq!(
            uint_bytes(&json!("18446744073709551615"), 8).unwrap(),
            vec![255; 8]
        );
        assert_eq!(
            uint_bytes(
                &json!(
                    "115792089237316195423570985008687907853269984665640564039457584007913129639935"
                ),
                32
            )
            .unwrap(),
            vec![255; 32]
        );
        for value in [
            json!(true),
            json!(1.5),
            json!("-1"),
            json!("+1"),
            json!("0x10"),
            json!(""),
            json!("18446744073709551616"),
        ] {
            assert!(uint_bytes(&value, 8).is_err(), "{value}");
        }
        assert!(
            uint_bytes(
                &json!(
                    "115792089237316195423570985008687907853269984665640564039457584007913129639936"
                ),
                32
            )
            .is_err()
        );
    }

    #[test]
    fn merkle_padding_is_sparse_and_capacity_is_enforced() {
        let a = B256::repeat_byte(1);
        let b = B256::repeat_byte(2);
        let z = B256::ZERO;
        assert_eq!(merkleize(&[a, b], 2).unwrap(), pair(a, b));
        assert_eq!(
            merkleize(&[a, b, a], 4).unwrap(),
            pair(pair(a, b), pair(a, z))
        );
        assert!(merkleize(&[a, b], 1).is_err());
        let mut empty = z;
        for _ in 0..40 {
            empty = pair(empty, empty);
        }
        assert_eq!(merkleize(&[], 1 << 40).unwrap(), empty);
    }

    #[test]
    fn bitlists_remove_the_termination_bit_and_mix_the_bit_length() {
        let ty = Type::BitList(8);
        for (encoded, expected) in [
            (
                "0x01",
                "f5a5fd42d16a20302798ef6ed309979b43003d2320d9f0e8ea9831a92759fb4b",
            ),
            (
                "0xff01",
                "017d2fa0f6934ed2354e4cdb7a2230ccf8f31fe758c7a47442e37fdea1d68bfe",
            ),
            (
                "0x06",
                "0e01f8d9a6720610a44a70c2c91bbe750ec6cd67892d92b1016394abfc382cf9",
            ),
        ] {
            assert_eq!(
                hash_json(&ty, &json!(encoded)).unwrap(),
                expected.parse::<B256>().unwrap()
            );
        }
        for encoded in ["0x", "0x00", "0x0000", "0xff02", "0xgg"] {
            assert!(hash_json(&ty, &json!(encoded)).is_err(), "{encoded}");
        }
        assert!(hash_json(&Type::BitVector(4), &json!("0x10")).is_err());
        assert!(hash_json(&Type::BitVector(4), &json!("0x0000")).is_err());
    }

    #[test]
    fn basic_lists_are_packed_before_merkleization_and_mix_element_count() {
        static ELEMENT: Type = Type::UInt(8);
        let ty = Type::List(&ELEMENT, 8);
        assert_eq!(
            hash_json(&ty, &json!(["1", "2", "3"])).unwrap(),
            "7e0adeccea8b17f07c3d1531a414d0b1f25543d5ddd519604ce30d5af83b1859"
                .parse::<B256>()
                .unwrap()
        );
        assert!(hash_json(&Type::Vector(&ELEMENT, 3), &json!([1, 2])).is_err());
        assert!(hash_json(&Type::List(&ELEMENT, 1), &json!([1, 2])).is_err());
        static BOOL: Type = Type::Bool;
        assert!(hash_json(&Type::List(&BOOL, 8), &json!([1])).is_err());
        assert!(hash_json(&Type::ByteList(2), &json!("0x010203")).is_err());
    }

    #[test]
    fn composite_lists_use_child_roots_and_large_empty_limits_stay_sparse() {
        static ELEMENT: Type = Type::Bytes(32);
        let empty = Type::List(&ELEMENT, 1 << 40);
        assert_eq!(
            hash_json(&empty, &json!([])).unwrap(),
            "ea569bcb4fbb2ed26d30e997d7337e7e12a43ac115793e9cbe25da401fcbb725"
                .parse::<B256>()
                .unwrap()
        );
        assert!(hash_json(&Type::Bytes(32), &json!("0x00")).is_err());
    }

    #[test]
    fn container_fields_are_exact_and_branch_depth_follows_declared_capacity() {
        static U64: Type = Type::UInt(8);
        static FIELDS: &[(&str, &Type)] = &[("slot", &U64)];
        let container = Type::Container(FIELDS);
        for value in [json!({}), json!({"slot":1,"extra":2}), json!([])] {
            assert!(hash_json(&container, &value).is_err());
        }
        let nodes = [scalar(1), scalar(2), scalar(3)];
        for limit in [3, 4, 8, 1 << 40] {
            let root = merkleize(&nodes, limit).unwrap();
            for index in 0..nodes.len() {
                let siblings = branch(&nodes, index, limit).unwrap();
                assert_eq!(siblings.len(), depth(limit) as usize);
                let mut node = nodes[index];
                let mut position = index;
                for sibling in siblings {
                    node = if position.is_multiple_of(2) {
                        pair(node, sibling)
                    } else {
                        pair(sibling, node)
                    };
                    position >>= 1;
                }
                assert_eq!(node, root);
            }
        }
        assert!(branch(&nodes, 3, 4).is_err());
        assert!(branch(&nodes, 0, 2).is_err());
    }
}
