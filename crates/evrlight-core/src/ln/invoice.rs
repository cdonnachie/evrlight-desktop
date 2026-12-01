//! Buyer-side checks on the seller's invoice.

use std::str::FromStr;
use std::time::Duration;

use lightning_invoice::Bolt11Invoice;
use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::network::Network;

/// A held payment locks the buyer's funds for up to this many Bitcoin blocks
/// if the seller disappears. Invoices asking for more are refused.
pub const MAX_ACCEPTABLE_CLTV_DELTA: u64 = 288;

/// Minimum time an invoice must remain payable when it is shown.
const MIN_REMAINING_SECS: u64 = 60;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvoiceSummary {
    pub bolt11: String,
    pub amount_sats: u64,
    pub payment_hash: String,
    /// Unix time after which the invoice can no longer be paid.
    pub expires_at: u64,
    /// Blocks the receiving node may hold the payment.
    pub min_final_cltv_delta: u64,
    /// Node the payment goes to.
    pub payee_pubkey: String,
    pub description: String,
}

impl InvoiceSummary {
    /// Rough worst-case time the buyer's payment can stay pending if the
    /// seller neither delivers nor cancels, assuming ten-minute blocks.
    pub fn max_hold_minutes(&self) -> u64 {
        self.min_final_cltv_delta * 10
    }
}

/// Verify an invoice is the one the buyer asked for.
///
/// Checks, in order: it parses and its signature is valid; it is for the
/// right Bitcoin network; it is for exactly `expected_sats`; it is locked to
/// the buyer's own payment hash (otherwise the seller could settle it without
/// the buyer's secret); it has not expired; and it does not ask to hold the
/// payment for an unreasonable time.
pub fn check_invoice(
    bolt11: &str,
    network: Network,
    expected_hash: &[u8; 32],
    expected_sats: u64,
    now: u64,
) -> Result<InvoiceSummary> {
    let invoice = Bolt11Invoice::from_str(bolt11.trim())
        .map_err(|e| Error::validation(format!("the seller sent something that is not a valid Lightning invoice ({e})")))?;
    invoice.check_signature().map_err(|_| Error::validation("the invoice signature is not valid"))?;

    if !network.accepts_bolt11_currency(invoice.currency()) {
        return Err(Error::validation(format!(
            "the invoice is for a different Bitcoin network ({:?}); refusing it",
            invoice.currency()
        )));
    }
    match invoice.amount_milli_satoshis() {
        Some(msat) if msat == expected_sats * 1000 => {}
        Some(msat) => {
            return Err(Error::validation(format!(
                "the invoice is for {} sats but the agreed price is {expected_sats} sats; refusing it",
                msat as f64 / 1000.0
            )))
        }
        None => return Err(Error::validation("the invoice has no amount; refusing it")),
    }
    let hash: &[u8] = invoice.payment_hash().as_ref();
    if hash != expected_hash {
        return Err(Error::validation(
            "the invoice is not locked to your secret, so paying it would not be protected; refusing it",
        ));
    }
    summarize(&invoice, bolt11, expected_sats, now)
}

/// An invoice this application is about to pay itself, read with the checks
/// that do not depend on a swap: it parses, it is signed, it is for the right
/// network, it names a whole number of satoshis, and it can still be paid.
///
/// There is no payment hash to compare against here, because the hash is the
/// payee's own. The caller is agreeing to pay whoever the invoice names, so
/// the amount and the payee are what it has to show before paying.
pub fn read_payable_invoice(bolt11: &str, network: Network, now: u64) -> Result<InvoiceSummary> {
    let invoice = Bolt11Invoice::from_str(bolt11.trim())
        .map_err(|e| Error::validation(format!("that is not a valid Lightning invoice ({e})")))?;
    invoice.check_signature().map_err(|_| Error::validation("the invoice signature is not valid"))?;
    if !network.accepts_bolt11_currency(invoice.currency()) {
        return Err(Error::validation(format!(
            "the invoice is for a different Bitcoin network ({:?}); refusing it",
            invoice.currency()
        )));
    }
    let msat = invoice
        .amount_milli_satoshis()
        .ok_or_else(|| Error::validation("the invoice does not say how much to pay, so the amount would have to be guessed; refusing it"))?;
    if msat % 1000 != 0 {
        return Err(Error::validation("the invoice asks for a fraction of a satoshi; refusing it"));
    }
    summarize(&invoice, bolt11, msat / 1000, now)
}

/// The checks and fields common to both readers: still payable, not asking to
/// hold the payment for an unreasonable time, and nothing in its text that
/// could matter when displayed.
fn summarize(invoice: &Bolt11Invoice, bolt11: &str, amount_sats: u64, now: u64) -> Result<InvoiceSummary> {
    let expires_at = invoice
        .duration_since_epoch()
        .checked_add(invoice.expiry_time())
        .unwrap_or(Duration::MAX)
        .as_secs();
    if expires_at < now + MIN_REMAINING_SECS {
        return Err(Error::validation("the invoice has already expired"));
    }
    let cltv = invoice.min_final_cltv_expiry_delta();
    if cltv > MAX_ACCEPTABLE_CLTV_DELTA {
        return Err(Error::validation(format!(
            "the invoice could keep your payment pending for about {} hours; refusing it",
            cltv / 6
        )));
    }
    let description = match invoice.description() {
        lightning_invoice::Bolt11InvoiceDescriptionRef::Direct(d) => {
            crate::protocol::messages::sanitize_remote_text(&d.to_string())
        }
        lightning_invoice::Bolt11InvoiceDescriptionRef::Hash(_) => String::new(),
    };
    let hash: &[u8] = invoice.payment_hash().as_ref();
    Ok(InvoiceSummary {
        bolt11: bolt11.trim().to_ascii_lowercase(),
        amount_sats,
        payment_hash: hex::encode(hash),
        expires_at,
        min_final_cltv_delta: cltv,
        payee_pubkey: invoice.recover_payee_pub_key().to_string(),
        description,
    })
}

/// Build a signed invoice with a throwaway node key. For mocks and tests only.
#[cfg(any(test, feature = "mock"))]
pub fn make_test_invoice(
    network: Network,
    payment_hash: &[u8; 32],
    amount_msat: Option<u64>,
    created_at: u64,
    expiry_secs: u64,
    cltv_delta: u64,
) -> String {
    use lightning_invoice::Currency;

    let currency = match network {
        Network::Testnet => Currency::BitcoinTestnet,
        Network::Regtest => Currency::Regtest,
    };
    make_test_invoice_for_currency(currency, payment_hash, amount_msat, created_at, expiry_secs, cltv_delta)
}

#[cfg(any(test, feature = "mock"))]
pub fn make_test_invoice_for_currency(
    currency: lightning_invoice::Currency,
    payment_hash: &[u8; 32],
    amount_msat: Option<u64>,
    created_at: u64,
    expiry_secs: u64,
    cltv_delta: u64,
) -> String {
    use bitcoin::hashes::{sha256, Hash};
    use bitcoin::secp256k1::{Secp256k1, SecretKey};
    use lightning_invoice::{InvoiceBuilder, PaymentSecret};

    let secp = Secp256k1::signing_only();
    let node_key = SecretKey::from_slice(&[0x42; 32]).unwrap();
    let mut builder = InvoiceBuilder::new(currency)
        .description("EvrLight test".to_string())
        .payment_hash(sha256::Hash::from_byte_array(*payment_hash))
        .payment_secret(PaymentSecret([0x24; 32]))
        .duration_since_epoch(Duration::from_secs(created_at))
        .min_final_cltv_expiry_delta(cltv_delta)
        .expiry_time(Duration::from_secs(expiry_secs));
    if let Some(msat) = amount_msat {
        builder = builder.amount_milli_satoshis(msat);
    }
    builder
        .build_signed(|hash| secp.sign_ecdsa_recoverable(hash, &node_key))
        .expect("test invoice")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_795_000_000;
    const HASH: [u8; 32] = [7u8; 32];

    fn invoice(msat: Option<u64>, created: u64, expiry: u64, cltv: u64) -> String {
        make_test_invoice(Network::Testnet, &HASH, msat, created, expiry, cltv)
    }

    #[test]
    fn accepts_the_expected_invoice() {
        let inv = invoice(Some(135_000), NOW, 3600, 40);
        assert!(inv.starts_with("lntb"));
        let s = check_invoice(&inv, Network::Testnet, &HASH, 135, NOW).unwrap();
        assert_eq!(s.amount_sats, 135);
        assert_eq!(s.expires_at, NOW + 3600);
        assert_eq!(s.min_final_cltv_delta, 40);
        assert_eq!(s.max_hold_minutes(), 400);
        assert_eq!(s.payment_hash, hex::encode(HASH));
        assert_eq!(s.description, "EvrLight test");
        // Uppercase (as some QR encoders produce) is accepted too.
        check_invoice(&inv.to_ascii_uppercase(), Network::Testnet, &HASH, 135, NOW).unwrap();
    }

    /// Reading an invoice the seller pastes in to pay out of the built-in
    /// node: the amount comes from the invoice, never from the caller.
    #[test]
    fn an_invoice_to_pay_out_is_read_but_not_told_what_to_say() {
        let inv = invoice(Some(25_000_000), NOW, 3600, 40);
        let s = read_payable_invoice(&inv, Network::Testnet, NOW).unwrap();
        assert_eq!(s.amount_sats, 25_000);
        assert_eq!(s.payment_hash, hex::encode(HASH));
        assert_eq!(s.description, "EvrLight test");

        // No amount means the application would have to guess one.
        let err = read_payable_invoice(&invoice(None, NOW, 3600, 40), Network::Testnet, NOW).unwrap_err().to_string();
        assert!(err.contains("how much to pay"), "{err}");
        // Fractions of a satoshi would make the figure shown a rounded one.
        let err = read_payable_invoice(&invoice(Some(1_500), NOW, 3600, 40), Network::Testnet, NOW).unwrap_err().to_string();
        assert!(err.contains("fraction of a satoshi"), "{err}");
        // And the same refusals as any other invoice.
        assert!(read_payable_invoice(&inv, Network::Regtest, NOW).is_err(), "wrong network");
        assert!(read_payable_invoice(&inv, Network::Testnet, NOW + 3600).is_err(), "expired");
        assert!(read_payable_invoice("not an invoice", Network::Testnet, NOW).is_err());
    }

    #[test]
    fn rejects_wrong_amount() {
        let inv = invoice(Some(136_000), NOW, 3600, 40);
        let err = check_invoice(&inv, Network::Testnet, &HASH, 135, NOW).unwrap_err().to_string();
        assert!(err.contains("136") && err.contains("135"), "{err}");
        // Sub-satoshi differences count.
        let inv = invoice(Some(135_001), NOW, 3600, 40);
        assert!(check_invoice(&inv, Network::Testnet, &HASH, 135, NOW).is_err());
        // Amountless invoices would let the payer be talked into any amount.
        let inv = invoice(None, NOW, 3600, 40);
        assert!(check_invoice(&inv, Network::Testnet, &HASH, 135, NOW).is_err());
    }

    #[test]
    fn rejects_wrong_payment_hash() {
        let inv = invoice(Some(135_000), NOW, 3600, 40);
        let err = check_invoice(&inv, Network::Testnet, &[8u8; 32], 135, NOW).unwrap_err().to_string();
        assert!(err.contains("not locked to your secret"), "{err}");
    }

    #[test]
    fn rejects_wrong_network() {
        use lightning_invoice::Currency;
        // Mainnet above all, and a private-chain invoice, are never accepted on testnet.
        for currency in [Currency::Bitcoin, Currency::Regtest] {
            let inv = make_test_invoice_for_currency(currency, &HASH, Some(135_000), NOW, 3600, 40);
            let err = check_invoice(&inv, Network::Testnet, &HASH, 135, NOW).unwrap_err().to_string();
            assert!(err.contains("different Bitcoin network"), "{err}");
        }
        // Signet is one of the Bitcoin test networks a testnet seller may use.
        let signet = make_test_invoice_for_currency(Currency::Signet, &HASH, Some(135_000), NOW, 3600, 40);
        assert!(signet.starts_with("lntbs"));
        check_invoice(&signet, Network::Testnet, &HASH, 135, NOW).unwrap();
        let regtest = make_test_invoice(Network::Regtest, &HASH, Some(135_000), NOW, 3600, 40);
        check_invoice(&regtest, Network::Regtest, &HASH, 135, NOW).unwrap();
        // And a private chain accepts nothing but its own.
        for currency in [Currency::Bitcoin, Currency::BitcoinTestnet, Currency::Signet] {
            let inv = make_test_invoice_for_currency(currency, &HASH, Some(135_000), NOW, 3600, 40);
            assert!(check_invoice(&inv, Network::Regtest, &HASH, 135, NOW).is_err());
        }
    }

    #[test]
    fn rejects_expired_and_long_hold_invoices() {
        let inv = invoice(Some(135_000), NOW - 7200, 3600, 40);
        assert!(check_invoice(&inv, Network::Testnet, &HASH, 135, NOW).unwrap_err().to_string().contains("expired"));
        // About to expire is treated as expired.
        let inv = invoice(Some(135_000), NOW - 3590, 3600, 40);
        assert!(check_invoice(&inv, Network::Testnet, &HASH, 135, NOW).is_err());
        let inv = invoice(Some(135_000), NOW, 3600, 2016);
        assert!(check_invoice(&inv, Network::Testnet, &HASH, 135, NOW).unwrap_err().to_string().contains("hours"));
    }

    #[test]
    fn rejects_garbage_and_tampering() {
        assert!(check_invoice("", Network::Testnet, &HASH, 135, NOW).is_err());
        assert!(check_invoice("lntb1notaninvoice", Network::Testnet, &HASH, 135, NOW).is_err());
        // Flip one character in the data part: the bech32 checksum fails.
        let inv = invoice(Some(135_000), NOW, 3600, 40);
        let mut chars: Vec<char> = inv.chars().collect();
        let i = chars.len() / 2;
        chars[i] = if chars[i] == 'q' { 'p' } else { 'q' };
        let tampered: String = chars.into_iter().collect();
        assert!(check_invoice(&tampered, Network::Testnet, &HASH, 135, NOW).is_err());
    }
}
