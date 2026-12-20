//! Cheetah Schnorr checks for gifts and address changes.
//!
//! Wallets sign a UTF-8 message with `nock_signMessage`. The digest is the
//! Tip5 whole-noun hash of the message bytes packed as 32-bit belts. The
//! public key hashes to the same PKH the wallet uses as its address.

use ibig::UBig;
use nockchain_math::belt::Belt;
use nockchain_math::crypto::cheetah::{
    ch_add, ch_neg, ch_scal_big, trunc_g_order, CheetahPoint, F6lt, A_GEN, F6_ZERO, G_ORDER,
};
use nockchain_math::tip5::hash::hash_varlen;
use nockchain_types::tx_engine::common::Hash;
use serde::{Deserialize, Serialize};

const POINT_DYCK: [u64; 24] = [
    0, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 1, 0, 0, 1, 0, 1, 0, 1, 0, 1, 0, 1, 1,
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature {
    pub c: String,
    pub s: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignError {
    BadPublicKey,
    BadSignature,
    BadAddress,
}

impl std::fmt::Display for SignError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadPublicKey => write!(f, "public key is not a Cheetah point"),
            Self::BadSignature => write!(f, "signature is not valid"),
            Self::BadAddress => write!(f, "public key does not match the address"),
        }
    }
}

/// Canonical payload a gift or address change signs.
pub fn payload(kind: &str, nonce: &str, name: &str, address: &str) -> String {
    format!(
        "{{\"address\":{},\"kind\":{},\"name\":{},\"nonce\":{}}}",
        json_string(address),
        json_string(kind),
        json_string(name),
        json_string(nonce)
    )
}

fn json_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".into())
}

pub fn address_of(public_key: &str) -> Result<String, SignError> {
    let point = parse_public_key(public_key)?;
    Ok(hash_point(&point))
}

pub fn verify(
    public_key: &str,
    signature: &Signature,
    message: &str,
    expected_address: &str,
) -> Result<(), SignError> {
    let point = parse_public_key(public_key)?;
    if hash_point(&point) != expected_address {
        return Err(SignError::BadAddress);
    }
    if !verify_point(&point, signature, message) {
        return Err(SignError::BadSignature);
    }
    Ok(())
}

pub fn parse_public_key(text: &str) -> Result<CheetahPoint, SignError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(SignError::BadPublicKey);
    }
    if let Ok(bytes) = hex::decode(text.trim_start_matches("0x")) {
        if bytes.len() == 97 {
            return point_from_be_bytes(&bytes);
        }
    }
    CheetahPoint::from_base58(text).map_err(|_| SignError::BadPublicKey)
}

fn point_from_be_bytes(bytes: &[u8]) -> Result<CheetahPoint, SignError> {
    if bytes.len() != 97 || bytes[0] != 0x01 {
        return Err(SignError::BadPublicKey);
    }
    let mut y = [Belt(0); 6];
    let mut x = [Belt(0); 6];
    for i in 0..6 {
        let y_off = 1 + i * 8;
        let x_off = 49 + i * 8;
        y[5 - i] = Belt(u64::from_be_bytes(bytes[y_off..y_off + 8].try_into().unwrap()));
        x[5 - i] = Belt(u64::from_be_bytes(bytes[x_off..x_off + 8].try_into().unwrap()));
    }
    let point = CheetahPoint {
        x: F6lt(x),
        y: F6lt(y),
        inf: false,
    };
    if point.in_curve() {
        Ok(point)
    } else {
        Err(SignError::BadPublicKey)
    }
}

fn hash_point(point: &CheetahPoint) -> String {
    let mut leaves = Vec::with_capacity(13);
    leaves.extend(point.x.0.iter().map(|belt| belt.0));
    leaves.extend(point.y.0.iter().map(|belt| belt.0));
    leaves.push(if point.inf { 0 } else { 1 });
    let mut input = Vec::with_capacity(1 + leaves.len() + POINT_DYCK.len());
    input.push(Belt(leaves.len() as u64));
    input.extend(leaves.into_iter().map(Belt));
    input.extend(POINT_DYCK.iter().copied().map(Belt));
    Hash::from_limbs(&hash_varlen(&mut input)).to_base58()
}

fn message_digest(message: &str) -> [u64; 5] {
    let belts = belts_from_bytes(message.as_bytes());
    hash_noun(&list_noun(&belts))
}

fn belts_from_bytes(bytes: &[u8]) -> Vec<u64> {
    bytes
        .chunks(4)
        .map(|chunk| {
            let mut value = 0u64;
            for (i, byte) in chunk.iter().enumerate() {
                value |= u64::from(*byte) << (8 * i);
            }
            value
        })
        .collect()
}

enum Noun {
    Atom(u64),
    Cell(Box<Noun>, Box<Noun>),
}

fn list_noun(belts: &[u64]) -> Noun {
    let mut noun = Noun::Atom(0);
    for belt in belts.iter().rev() {
        noun = Noun::Cell(Box::new(Noun::Atom(*belt)), Box::new(noun));
    }
    noun
}

fn hash_noun(noun: &Noun) -> [u64; 5] {
    let mut leaves = Vec::new();
    let mut dyck = Vec::new();
    visit(noun, &mut leaves, &mut dyck);
    let mut input = Vec::with_capacity(1 + leaves.len() + dyck.len());
    input.push(Belt(leaves.len() as u64));
    input.extend(leaves.into_iter().map(Belt));
    input.extend(dyck.into_iter().map(Belt));
    hash_varlen(&mut input)
}

fn visit(noun: &Noun, leaves: &mut Vec<u64>, dyck: &mut Vec<u64>) {
    match noun {
        Noun::Atom(value) => leaves.push(*value),
        Noun::Cell(head, tail) => {
            dyck.push(0);
            visit(head, leaves, dyck);
            dyck.push(1);
            visit(tail, leaves, dyck);
        }
    }
}

fn scalar_from_le_hex(text: &str) -> Option<UBig> {
    let bytes = hex::decode(text.trim().trim_start_matches("0x")).ok()?;
    if bytes.is_empty() || bytes.len() > 32 {
        return None;
    }
    Some(UBig::from_le_bytes(&bytes))
}

fn verify_point(point: &CheetahPoint, signature: &Signature, message: &str) -> bool {
    let Some(chal) = scalar_from_le_hex(&signature.c) else {
        return false;
    };
    let Some(sig) = scalar_from_le_hex(&signature.s) else {
        return false;
    };
    let zero = UBig::from(0u8);
    if chal == zero || sig == zero || chal >= *G_ORDER || sig >= *G_ORDER {
        return false;
    }
    let Ok(sg) = ch_scal_big(&sig, &A_GEN) else {
        return false;
    };
    let Ok(c_pk) = ch_scal_big(&chal, point) else {
        return false;
    };
    let Ok(sum) = ch_add(&sg, &ch_neg(&c_pk)) else {
        return false;
    };
    if sum.x == F6_ZERO {
        return false;
    }
    let digest = message_digest(message);
    let mut transcript = Vec::with_capacity(6 * 4 + 5);
    transcript.extend(sum.x.0.iter().map(|belt| belt.0));
    transcript.extend(sum.y.0.iter().map(|belt| belt.0));
    transcript.extend(point.x.0.iter().map(|belt| belt.0));
    transcript.extend(point.y.0.iter().map(|belt| belt.0));
    transcript.extend(digest);
    let mut belts: Vec<Belt> = transcript.into_iter().map(Belt).collect();
    trunc_g_order(&hash_varlen(&mut belts)) == chal
}

/// Sign `message` with a 32-byte big-endian private key. Tests use this to
/// stand in for a wallet. Production signing stays in the wallet.
pub fn sign_with_key(private_key: &[u8; 32], message: &str) -> (String, Signature) {
    let scalar = UBig::from_be_bytes(private_key);
    let point = ch_scal_big(&scalar, &A_GEN).expect("test private key");
    let digest = message_digest(message);
    let nonce = nonce_for(&scalar, &point, &digest);
    let signature = sign_digest(&scalar, &digest, &nonce, &point);
    (hex::encode(point_to_be_bytes(&point)), signature)
}

fn nonce_for(scalar: &UBig, point: &CheetahPoint, digest: &[u64; 5]) -> UBig {
    let mut transcript = Vec::new();
    transcript.extend(point.x.0.iter().map(|belt| belt.0));
    transcript.extend(point.y.0.iter().map(|belt| belt.0));
    transcript.extend(digest.iter().copied());
    let mut scalar_bytes = scalar.to_le_bytes();
    scalar_bytes.resize(32, 0);
    transcript.extend(belts_from_bytes(&scalar_bytes));
    let mut belts: Vec<Belt> = transcript.into_iter().map(Belt).collect();
    trunc_g_order(&hash_varlen(&mut belts))
}

fn sign_digest(
    scalar: &UBig,
    digest: &[u64; 5],
    nonce: &UBig,
    point: &CheetahPoint,
) -> Signature {
    let nonce_point = ch_scal_big(nonce, &A_GEN).expect("nonce");
    let mut transcript = Vec::new();
    transcript.extend(nonce_point.x.0.iter().map(|belt| belt.0));
    transcript.extend(nonce_point.y.0.iter().map(|belt| belt.0));
    transcript.extend(point.x.0.iter().map(|belt| belt.0));
    transcript.extend(point.y.0.iter().map(|belt| belt.0));
    transcript.extend(digest.iter().copied());
    let mut belts: Vec<Belt> = transcript.into_iter().map(Belt).collect();
    let chal = trunc_g_order(&hash_varlen(&mut belts));
    let chal_mul = (&chal * scalar) % &*G_ORDER;
    let s = (nonce + chal_mul) % &*G_ORDER;
    Signature {
        c: le_hex(&chal),
        s: le_hex(&s),
    }
}

fn le_hex(value: &UBig) -> String {
    let mut bytes = value.to_le_bytes();
    bytes.resize(32, 0);
    hex::encode(bytes)
}

fn point_to_be_bytes(point: &CheetahPoint) -> [u8; 97] {
    let mut out = [0u8; 97];
    out[0] = 0x01;
    for i in 0..6 {
        let y = point.y.0[5 - i].0.to_be_bytes();
        let x = point.x.0[5 - i].0.to_be_bytes();
        out[1 + i * 8..1 + i * 8 + 8].copy_from_slice(&y);
        out[49 + i * 8..49 + i * 8 + 8].copy_from_slice(&x);
    }
    out
}

pub fn test_key(tag: u8) -> [u8; 32] {
    let mut key = [0u8; 32];
    key[31] = tag;
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rose_ts_vector_verifies() {
        let public_key = "01582a30ab70e088fa05d4b10af82b62993770f4a79b213a99b3e45866d513c8a7adaf020c94c36183bde6a03ca4daeb5e572408fbe805fee10b395b01601e07efa0dbeef617fcf3fec75a50325d35db45ca8f58338725b46150f817d98e3ed08d";
        let address = "9UNuRRuwNQxdipN44SD5LeMeBndtbxpXXrRCVTFEmdgZLrP7GGhGoJB";
        let message = "{\"kind\":\"set-address\",\"nonce\":\"n1\",\"name\":\"ab.nock\",\"address\":\"bbbb11111111111111111111111111111111111111111111111111\"}";
        let signature = Signature {
            c: "264c4fbc47c343a150837c7faf2af7e62dbd85d7279585ebc3f33a144d67dc1d".into(),
            s: "9a5b0825c73dfac76d66025fac7109c902d9dfc844a0299a03afb2426637ba14".into(),
        };
        assert_eq!(address_of(public_key).unwrap(), address);
        verify(public_key, &signature, message, address).unwrap();
        let (signed_key, signed) = sign_with_key(&test_key(7), message);
        assert_eq!(signed_key, public_key);
        assert_eq!(signed, signature);
    }

    #[test]
    fn payload_sorts_keys() {
        assert_eq!(
            payload("gift", "n1", "ab.nock", "alice"),
            "{\"address\":\"alice\",\"kind\":\"gift\",\"name\":\"ab.nock\",\"nonce\":\"n1\"}"
        );
    }
}
