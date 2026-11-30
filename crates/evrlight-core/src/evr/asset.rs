//! Asset names and the asset suffix carried on output scripts.

use crate::error::{Error, Result};
use crate::evr::address::{Address, AddressKind};
use crate::evr::MAX_UNITS;
use crate::network::Network;

pub const OP_EVR_ASSET: u8 = 0xc0;
const OP_DROP: u8 = 0x75;
const OP_PUSHDATA1: u8 = 0x4c;

/// Check an asset name is one this application will buy or sell.
///
/// The character set is the one both reference programs enforce. On top of
/// that, restricted (`$`) and qualifier (`#`) assets are refused: moving them
/// depends on address tagging rules this application does not evaluate.
pub fn validate_asset_name(name: &str) -> Result<()> {
    if name.len() < 3 || name.len() > 32 {
        return Err(Error::validation("asset name must be 3 to 32 characters"));
    }
    let ok = name.bytes().all(|b| {
        b.is_ascii_alphanumeric() || b"@$%&*(){}[].?:#!_-".contains(&b)
    });
    if !ok {
        return Err(Error::validation("asset name contains characters that are not allowed"));
    }
    if name.starts_with('$') || name.starts_with('#') {
        return Err(Error::validation(
            "restricted and qualifier assets are not supported by this application",
        ));
    }
    if name == "EVR" {
        return Err(Error::validation("EVR is the base coin, not an asset"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AssetKind {
    /// `t` — an ordinary transfer.
    Transfer,
    /// `q` — the issuing output of a new asset.
    New,
    /// `r` — a reissue output.
    Reissue,
    /// `o` — an ownership token output (amount is implicitly one unit).
    Owner,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedAsset {
    pub kind: AssetKind,
    pub name: String,
    /// Quantity in base units (quantity × 10^8).
    pub amount: u64,
    /// True when bytes follow the amount (a memo, expiry, or issuance metadata).
    pub has_extra_data: bool,
}

/// A locking script split into its address part and optional asset suffix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputScript {
    pub kind: AddressKind,
    pub hash: [u8; 20],
    pub asset: Option<ParsedAsset>,
}

impl OutputScript {
    pub fn address(&self, network: Network) -> Address {
        Address { kind: self.kind, hash: self.hash, network }
    }

    /// Parse a P2PKH or P2SH locking script, with or without an asset suffix.
    ///
    /// Two encodings of the suffix exist on chain and both are accepted by
    /// consensus: Evrmore Core pushes `"evr" type ...` directly, while
    /// evrmorejs-lib emits one extra byte before `"evr"`. Both parse here.
    pub fn parse(script: &[u8]) -> Result<Self> {
        let (kind, hash, base_len) = if script.len() >= 25
            && script[..3] == [0x76, 0xa9, 0x14]
            && script[23..25] == [0x88, 0xac]
        {
            (AddressKind::P2pkh, &script[3..23], 25)
        } else if script.len() >= 23 && script[..2] == [0xa9, 0x14] && script[22] == 0x87 {
            (AddressKind::P2sh, &script[2..22], 23)
        } else {
            return Err(Error::validation("output script is neither pay-to-pubkey-hash nor pay-to-script-hash"));
        };
        let mut h = [0u8; 20];
        h.copy_from_slice(hash);
        let rest = &script[base_len..];
        if rest.is_empty() {
            return Ok(OutputScript { kind, hash: h, asset: None });
        }
        Ok(OutputScript { kind, hash: h, asset: Some(parse_suffix(rest)?) })
    }
}

fn parse_suffix(rest: &[u8]) -> Result<ParsedAsset> {
    let bad = |m: &str| Error::validation(format!("malformed asset script: {m}"));
    if rest[0] != OP_EVR_ASSET {
        return Err(bad("unexpected bytes after the address script"));
    }
    if rest.len() < 3 {
        return Err(bad("truncated"));
    }
    let (len, start) = match rest[1] {
        n @ 1..=75 => (n as usize, 2),
        OP_PUSHDATA1 => (rest[2] as usize, 3),
        _ => return Err(bad("unsupported push opcode")),
    };
    let end = start + len;
    if rest.len() != end + 1 || rest[end] != OP_DROP {
        return Err(bad("asset data must be followed by exactly one OP_DROP"));
    }
    let data = &rest[start..end];
    let idx = if data.starts_with(b"evr") {
        3
    } else if data.len() > 4 && &data[1..4] == b"evr" {
        4
    } else {
        return Err(bad("missing asset marker"));
    };
    let kind = match data.get(idx) {
        Some(b't') => AssetKind::Transfer,
        Some(b'q') => AssetKind::New,
        Some(b'r') => AssetKind::Reissue,
        Some(b'o') => AssetKind::Owner,
        _ => return Err(bad("unknown asset script type")),
    };
    // Evrmore 2.0 (the "tolls" upgrade, live on testnet) prefixes issuance and
    // reissuance data with a 4-byte little-endian version, 0xABCDEF01 or
    // later. A legacy record has the name length here instead, and a name
    // cannot contain those bytes, so the two cannot be confused.
    let mut field = idx + 1;
    if matches!(kind, AssetKind::New | AssetKind::Reissue) {
        if let Some([version, 0xef, 0xcd, 0xab]) = data.get(field..field + 4) {
            if *version >= 1 {
                field += 4;
            }
        }
    }
    let name_len = *data.get(field).ok_or_else(|| bad("truncated name"))? as usize;
    let name_start = field + 1;
    let name_end = name_start + name_len;
    let name_bytes = data.get(name_start..name_end).ok_or_else(|| bad("truncated name"))?;
    let name = std::str::from_utf8(name_bytes).map_err(|_| bad("name is not text"))?.to_string();
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(bad("name contains invalid characters"));
    }
    if kind == AssetKind::Owner {
        return Ok(ParsedAsset {
            kind,
            name,
            amount: crate::evr::COIN,
            has_extra_data: data.len() > name_end,
        });
    }
    let amount_bytes = data.get(name_end..name_end + 8).ok_or_else(|| bad("truncated amount"))?;
    let amount = i64::from_le_bytes(amount_bytes.try_into().unwrap());
    if amount <= 0 || amount as u64 > MAX_UNITS {
        return Err(bad("amount out of range"));
    }
    Ok(ParsedAsset {
        kind,
        name,
        amount: amount as u64,
        has_extra_data: data.len() > name_end + 8,
    })
}

/// Append a transfer suffix for `amount` base units of `name` to `base_script`,
/// using Evrmore Core's canonical encoding.
pub fn transfer_script(base_script: &[u8], name: &str, amount: u64) -> Result<Vec<u8>> {
    validate_asset_name(name)?;
    if amount == 0 || amount > MAX_UNITS {
        return Err(Error::validation("asset amount out of range"));
    }
    let mut data = Vec::with_capacity(13 + name.len());
    data.extend_from_slice(b"evrt");
    data.push(name.len() as u8);
    data.extend_from_slice(name.as_bytes());
    data.extend_from_slice(&(amount as i64).to_le_bytes());
    debug_assert!(data.len() <= 75);
    let mut script = Vec::with_capacity(base_script.len() + data.len() + 3);
    script.extend_from_slice(base_script);
    script.push(OP_EVR_ASSET);
    script.push(data.len() as u8);
    script.extend_from_slice(&data);
    script.push(OP_DROP);
    Ok(script)
}

/// Serialized size of the suffix produced by [`transfer_script`].
pub fn transfer_suffix_len(name: &str) -> usize {
    name.len() + 16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_names() {
        assert!(validate_asset_name("SWAPASSET").is_ok());
        assert!(validate_asset_name("TICKET.2026_A").is_ok());
        assert!(validate_asset_name("ART#0001").is_ok());
        assert!(validate_asset_name("AB").is_err());
        assert!(validate_asset_name("EVR").is_err());
        assert!(validate_asset_name("$RESTRICTED").is_err());
        assert!(validate_asset_name("#QUALIFIER").is_err());
        assert!(validate_asset_name("HAS SPACE").is_err());
        assert!(validate_asset_name("NAME/SUB").is_err());
        assert!(validate_asset_name(&"A".repeat(33)).is_err());
        assert!(validate_asset_name("<script>").is_err());
    }

    #[test]
    fn parses_evrmorejs_encoding_from_real_htlc_output() {
        // vout 1 of testnet tx fe6e26b0…fdf2ed (the asset leg of a real HTLC).
        let script = hex::decode(
            "a9141f5ffe173d1e3fe49fbd98d438bf4848ed37867a87c01713657672740953574150415353455400daf89a0000000075",
        )
        .unwrap();
        let parsed = OutputScript::parse(&script).unwrap();
        assert_eq!(parsed.kind, AddressKind::P2sh);
        let asset = parsed.asset.unwrap();
        assert_eq!(asset.kind, AssetKind::Transfer);
        assert_eq!(asset.name, "SWAPASSET");
        assert_eq!(asset.amount, 2_600_000_000);
        assert!(!asset.has_extra_data);
    }

    #[test]
    fn parses_core_encoding_and_roundtrips() {
        // Evrmore Core's own encoding, from a real testnet UTXO.
        let script = hex::decode(
            "76a914e8cd52685d9b34bd1038efe4144991bcd9516c5a88acc016657672740953574150415353455400b8fb050109000075",
        )
        .unwrap();
        let parsed = OutputScript::parse(&script).unwrap();
        let asset = parsed.asset.clone().unwrap();
        assert_eq!(asset.name, "SWAPASSET");
        assert_eq!(asset.amount, 9_900_000_000_000);
        // Our builder must reproduce Core's bytes exactly.
        let base = parsed.address(Network::Testnet).script_pubkey();
        assert_eq!(transfer_script(&base, &asset.name, asset.amount).unwrap(), script);
        assert_eq!(script.len(), base.len() + transfer_suffix_len("SWAPASSET"));
    }

    #[test]
    fn parses_new_asset_output_from_regtest() {
        let script = hex::decode(
            "76a914beadacb0ec6a44585b75f331e21a4d528cc538a888acc01865767271084556524c5445535400e876481700000000010075",
        )
        .unwrap();
        let asset = OutputScript::parse(&script).unwrap().asset.unwrap();
        assert_eq!(asset.kind, AssetKind::New);
        assert_eq!(asset.name, "EVRLTEST");
        assert_eq!(asset.amount, 1000 * crate::evr::COIN);
        assert!(asset.has_extra_data);
    }

    #[test]
    fn parses_version_2_issuance_output_from_evrmore_2() {
        // A freshly issued asset on Evrmore 2.0.0 regtest with tolls active.
        let script = hex::decode(
            "76a91434fddd8e3287d42d9509fa3028cb40d23908bf9d88acc0296576727101efcdab084556524c5445535400e87648170000000001000000000000000000000001010175",
        )
        .unwrap();
        let asset = OutputScript::parse(&script).unwrap().asset.unwrap();
        assert_eq!(asset.kind, AssetKind::New);
        assert_eq!(asset.name, "EVRLTEST");
        assert_eq!(asset.amount, 1000 * crate::evr::COIN);
        assert!(asset.has_extra_data);
        // Transfers are unchanged by the upgrade (also from Evrmore 2.0.0).
        let transfer = hex::decode("76a91437df0861a727d7df455d8268731663c85bbc399c88acc01565767274084556524c5445535400ca9a3b0000000075").unwrap();
        let asset = OutputScript::parse(&transfer).unwrap().asset.unwrap();
        assert_eq!((asset.kind, asset.name.as_str(), asset.amount), (AssetKind::Transfer, "EVRLTEST", 10 * crate::evr::COIN));
        assert!(!asset.has_extra_data);
        // A version marker is not accepted on a transfer, where it has no meaning.
        let mut odd = transfer.clone();
        odd.splice(31..31, [0x01, 0xef, 0xcd, 0xab]);
        odd[26] += 4;
        assert!(OutputScript::parse(&odd).is_err());
    }

    #[test]
    fn rejects_malformed_suffixes() {
        let base = hex::decode("a9141f5ffe173d1e3fe49fbd98d438bf4848ed37867a87").unwrap();
        let good = transfer_script(&base, "SWAPASSET", 5).unwrap();
        assert!(OutputScript::parse(&good).is_ok());

        // Missing OP_DROP.
        assert!(OutputScript::parse(&good[..good.len() - 1]).is_err());
        // Trailing garbage after OP_DROP.
        let mut extra = good.clone();
        extra.push(0x51);
        assert!(OutputScript::parse(&extra).is_err());
        // Wrong opcode where OP_EVR_ASSET should be.
        let mut wrong = good.clone();
        wrong[base.len()] = 0x6a;
        assert!(OutputScript::parse(&wrong).is_err());
        // Zero and negative amounts.
        let mut zero = good.clone();
        let n = zero.len();
        zero[n - 9..n - 1].copy_from_slice(&0i64.to_le_bytes());
        assert!(OutputScript::parse(&zero).is_err());
        zero[n - 9..n - 1].copy_from_slice(&(-5i64).to_le_bytes());
        assert!(OutputScript::parse(&zero).is_err());
        // Not an address script at all.
        assert!(OutputScript::parse(&[0x6a, 0x01, 0x00]).is_err());
        assert!(OutputScript::parse(&[]).is_err());
    }
}
