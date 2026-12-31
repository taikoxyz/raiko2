//! Serde adapters for the private SP1 metadata.
//!
//! JSON keeps the existing transport form of every field. A binary format carries the
//! canonical bytes instead: RLP execution headers, protobuf Comet headers and plain byte
//! strings. The guest pays for each byte that it parses, and headers in JSON dominate that.

use alloc::vec::Vec;
use alloy_consensus::Header;
use alloy_primitives::bytes::Bytes;
use alloy_rlp::{Decodable, Encodable};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};

struct ByteStr<'a>(&'a [u8]);

impl Serialize for ByteStr<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(self.0)
    }
}

/// One execution header.
pub mod header {
    use super::{Deserialize, Deserializer, Error, Header, Serialize, Serializer};

    /// # Errors
    /// Returns the serializer's error.
    pub fn serialize<S: Serializer>(header: &Header, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            return header.serialize(serializer);
        }
        serializer.serialize_bytes(&alloy_rlp::encode(header))
    }

    /// # Errors
    /// Rejects anything but one complete header.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Header, D::Error> {
        if deserializer.is_human_readable() {
            return Header::deserialize(deserializer);
        }
        alloy_rlp::decode_exact(<&[u8]>::deserialize(deserializer)?).map_err(D::Error::custom)
    }
}

/// Consecutive execution headers.
pub mod headers {
    use super::{
        Decodable, Deserialize, Deserializer, Encodable, Error, Header, Serialize, Serializer, Vec,
    };

    /// # Errors
    /// Returns the serializer's error.
    pub fn serialize<S: Serializer>(headers: &[Header], serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            return headers.serialize(serializer);
        }
        let mut bytes = Vec::new();
        for header in headers {
            header.encode(&mut bytes);
        }
        serializer.serialize_bytes(&bytes)
    }

    /// # Errors
    /// Rejects anything but complete headers.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Header>, D::Error> {
        if deserializer.is_human_readable() {
            return Vec::deserialize(deserializer);
        }
        let mut bytes = <&[u8]>::deserialize(deserializer)?;
        let mut headers = Vec::new();
        while !bytes.is_empty() {
            headers.push(Header::decode(&mut bytes).map_err(D::Error::custom)?);
        }
        Ok(headers)
    }
}

/// One Comet header.
pub mod comet_header {
    use super::{Deserialize, Deserializer, Error, Serialize, Serializer};
    use tendermint::block::Header;
    use tendermint_proto::{Protobuf, v0_38::types::Header as RawHeader};

    /// # Errors
    /// Returns the serializer's error.
    pub fn serialize<S: Serializer>(header: &Header, serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            return header.serialize(serializer);
        }
        let bytes = Protobuf::<RawHeader>::encode_vec(header.clone());
        serializer.serialize_bytes(&bytes)
    }

    /// # Errors
    /// Rejects an invalid protobuf header.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Header, D::Error> {
        if deserializer.is_human_readable() {
            return Header::deserialize(deserializer);
        }
        let bytes = <&[u8]>::deserialize(deserializer)?;
        Protobuf::<RawHeader>::decode(bytes).map_err(D::Error::custom)
    }
}

/// Byte strings that JSON carries as number arrays.
pub mod byte_strings {
    use super::{ByteStr, Deserialize, Deserializer, Serialize, Serializer, Vec};

    /// # Errors
    /// Returns the serializer's error.
    pub fn serialize<S: Serializer>(values: &[Vec<u8>], serializer: S) -> Result<S::Ok, S::Error> {
        if serializer.is_human_readable() {
            return values.serialize(serializer);
        }
        serializer.collect_seq(values.iter().map(|value| ByteStr(value)))
    }

    /// # Errors
    /// Returns the deserializer's error.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Vec<Vec<u8>>, D::Error> {
        if deserializer.is_human_readable() {
            return Vec::deserialize(deserializer);
        }
        let values = Vec::<&[u8]>::deserialize(deserializer)?;
        Ok(values.into_iter().map(<[u8]>::to_vec).collect())
    }
}

/// Byte strings that JSON carries as number arrays. `Bytes` alone would also accept a string.
///
/// # Errors
/// Returns the deserializer's error.
pub fn number_arrays<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<Bytes>, D::Error> {
    let values = Vec::<Vec<u8>>::deserialize(deserializer)?;
    Ok(values.into_iter().map(Bytes::from).collect())
}
