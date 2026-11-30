//! The EvrLight hash-time-locked contract.
//!
//! ```text
//! OP_SIZE 32 OP_EQUALVERIFY OP_SHA256 <payment_hash> OP_EQUAL
//! OP_IF   <buyer_pubkey>
//! OP_ELSE <timelock> OP_CHECKLOCKTIMEVERIFY OP_DROP <refund_pubkey>
//! OP_ENDIF OP_CHECKSIG
//! ```
//!
//! Claim:  `<buyer_sig> <preimage> <script>`
//! Refund: `<seller_sig> <any 32 bytes that are not the preimage> <script>`, with
//! `nLockTime >= timelock` and a non-final input sequence.
//!
//! This is the script the 2026 reference code builds. It differs from the one
//! in the 2023 protocol write-up; see `docs/PLAN.md` (D1).

use bitcoin::hashes::{sha256, Hash};
use bitcoin::opcodes::all as op;
use bitcoin::script::{Builder, PushBytesBuf};
use bitcoin::secp256k1::PublicKey;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::evr::address::Address;
use crate::network::Network;

/// Block heights above this would be interpreted as Unix timestamps by
/// `OP_CHECKLOCKTIMEVERIFY`.
pub const LOCKTIME_THRESHOLD: u32 = 500_000_000;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HtlcParams {
    /// SHA-256 of the buyer's secret. Also the Lightning payment hash.
    #[serde(with = "hex_array")]
    pub payment_hash: [u8; 32],
    /// Compressed public key that can claim with the preimage.
    pub buyer_pubkey: PublicKey,
    /// Compressed public key that can refund after `timelock`.
    pub refund_pubkey: PublicKey,
    /// Absolute Evrmore block height from which a refund is valid.
    pub timelock: u32,
}

impl HtlcParams {
    pub fn redeem_script(&self) -> Result<Vec<u8>> {
        if self.timelock <= 16 || self.timelock >= LOCKTIME_THRESHOLD {
            return Err(Error::validation("timelock must be a block height"));
        }
        let push = |b: &[u8]| PushBytesBuf::try_from(b.to_vec()).expect("short push");
        let script = Builder::new()
            .push_opcode(op::OP_SIZE)
            .push_int(32)
            .push_opcode(op::OP_EQUALVERIFY)
            .push_opcode(op::OP_SHA256)
            .push_slice(push(&self.payment_hash))
            .push_opcode(op::OP_EQUAL)
            .push_opcode(op::OP_IF)
            .push_slice(push(&self.buyer_pubkey.serialize()))
            .push_opcode(op::OP_ELSE)
            .push_int(self.timelock as i64)
            .push_opcode(op::OP_CLTV)
            .push_opcode(op::OP_DROP)
            .push_slice(push(&self.refund_pubkey.serialize()))
            .push_opcode(op::OP_ENDIF)
            .push_opcode(op::OP_CHECKSIG)
            .into_script();
        Ok(script.into_bytes())
    }

    pub fn address(&self, network: Network) -> Result<Address> {
        Ok(Address::p2sh_from_script(&self.redeem_script()?, network))
    }

    /// Recover the parameters from a redeem script, accepting only the exact
    /// template above.
    pub fn from_redeem_script(script: &[u8]) -> Result<Self> {
        let bad = || Error::validation("script is not an EvrLight HTLC");
        // Fixed prefix: OP_SIZE <01 20> OP_EQUALVERIFY OP_SHA256 <20 hash> OP_EQUAL OP_IF <21 pubkey> OP_ELSE
        if script.len() < 115 || script[..6] != [0x82, 0x01, 0x20, 0x88, 0xa8, 0x20] {
            return Err(bad());
        }
        let mut payment_hash = [0u8; 32];
        payment_hash.copy_from_slice(&script[6..38]);
        if script[38..41] != [0x87, 0x63, 0x21] {
            return Err(bad());
        }
        let buyer_pubkey = PublicKey::from_slice(&script[41..74]).map_err(|_| bad())?;
        if script[74] != 0x67 {
            return Err(bad());
        }
        let n = script[75] as usize;
        if !(1..=5).contains(&n) || script.len() != 76 + n + 2 + 34 + 2 {
            return Err(bad());
        }
        let num = &script[76..76 + n];
        if num[n - 1] & 0x80 != 0 {
            return Err(bad());
        }
        let mut timelock: u64 = 0;
        for (i, b) in num.iter().enumerate() {
            timelock |= (*b as u64) << (8 * i);
        }
        if timelock > u32::MAX as u64 {
            return Err(bad());
        }
        let rest = &script[76 + n..];
        if rest[..3] != [0xb1, 0x75, 0x21] || rest[36..] != [0x68, 0xac] {
            return Err(bad());
        }
        let refund_pubkey = PublicKey::from_slice(&rest[3..36]).map_err(|_| bad())?;
        let params = HtlcParams { payment_hash, buyer_pubkey, refund_pubkey, timelock: timelock as u32 };
        // Re-encode to reject non-minimal number pushes and anything else that
        // parses but is not byte-identical to what we would build.
        if params.redeem_script()? != script {
            return Err(bad());
        }
        Ok(params)
    }

    pub fn matches_preimage(&self, candidate: &[u8]) -> bool {
        candidate.len() == 32 && sha256::Hash::hash(candidate).to_byte_array() == self.payment_hash
    }
}

pub fn payment_hash_of(preimage: &[u8; 32]) -> [u8; 32] {
    sha256::Hash::hash(preimage).to_byte_array()
}

pub(crate) mod hex_array {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        let bytes = hex::decode(&s).map_err(serde::de::Error::custom)?;
        bytes.try_into().map_err(|_| serde::de::Error::custom("expected 32 bytes"))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::str::FromStr;

    pub fn real_params() -> HtlcParams {
        HtlcParams {
            payment_hash: hex::decode("e8991d07ce1d100ff8a67bdf7435411bf4395c500cbe9ebced9712dc61e68da4")
                .unwrap()
                .try_into()
                .unwrap(),
            buyer_pubkey: PublicKey::from_str(
                "02bc2ee02c6833575ea9039e49ea68196fd0f6fd42a7ef1f988888b65a2d57fb63",
            )
            .unwrap(),
            refund_pubkey: PublicKey::from_str(
                "03b0e2631a427966fd7a1186c6465d11b1c160289482352e6e0202bd291cbc2b4e",
            )
            .unwrap(),
            timelock: 1_723_424,
        }
    }

    const REAL_SCRIPT: &str = "82012088a820e8991d07ce1d100ff8a67bdf7435411bf4395c500cbe9ebced9712dc61e68da487632102bc2ee02c6833575ea9039e49ea68196fd0f6fd42a7ef1f988888b65a2d57fb636703204c1ab1752103b0e2631a427966fd7a1186c6465d11b1c160289482352e6e0202bd291cbc2b4e68ac";

    #[test]
    fn builds_the_script_used_on_testnet() {
        let p = real_params();
        assert_eq!(hex::encode(p.redeem_script().unwrap()), REAL_SCRIPT);
        assert_eq!(p.address(Network::Testnet).unwrap().to_string(), "2Mv77vuhdm8QidPfNqvZD7dxTeJk1AUpFZg");
    }

    #[test]
    fn parses_the_script_used_on_testnet() {
        let p = HtlcParams::from_redeem_script(&hex::decode(REAL_SCRIPT).unwrap()).unwrap();
        assert_eq!(p, real_params());
        let preimage = hex::decode("46cc41a98b71faf84e0b42f66b1d0657960960f49834a59f66dd4eedbb623f02").unwrap();
        assert!(p.matches_preimage(&preimage));
        assert!(!p.matches_preimage(&[0u8; 32]));
        assert!(!p.matches_preimage(&preimage[..31]));
    }

    #[test]
    fn rejects_lookalike_scripts() {
        let good = hex::decode(REAL_SCRIPT).unwrap();
        // Swap OP_SHA256 for OP_HASH256.
        let mut s = good.clone();
        s[4] = 0xaa;
        assert!(HtlcParams::from_redeem_script(&s).is_err());
        // Swap OP_CHECKLOCKTIMEVERIFY for OP_NOP.
        let mut s = good.clone();
        let cltv = s.iter().rposition(|b| *b == 0xb1).unwrap();
        s[cltv] = 0x61;
        assert!(HtlcParams::from_redeem_script(&s).is_err());
        // Truncated and extended.
        assert!(HtlcParams::from_redeem_script(&good[..good.len() - 1]).is_err());
        let mut s = good.clone();
        s.push(0x51);
        assert!(HtlcParams::from_redeem_script(&s).is_err());
        // Non-minimal timelock push (03 204c1a -> 04 204c1a00).
        let mut s = good[..75].to_vec();
        s.extend_from_slice(&[0x04, 0x20, 0x4c, 0x1a, 0x00]);
        s.extend_from_slice(&good[79..]);
        assert!(HtlcParams::from_redeem_script(&s).is_err());
        assert!(HtlcParams::from_redeem_script(&[]).is_err());
    }

    #[test]
    fn refuses_timestamp_timelocks() {
        let mut p = real_params();
        p.timelock = 1_800_000_000;
        assert!(p.redeem_script().is_err());
        p.timelock = 0;
        assert!(p.redeem_script().is_err());
    }
}
