//! Refunds signed in advance, and the watcher that sends them.
//!
//! The problem: if a buyer never claims, the seller's asset sits in the
//! contract until the seller's own software is running again at the right
//! time. That is the one part of a swap where being away costs the seller
//! real time with their asset locked up.
//!
//! What this does: while the seller daemon runs, every sale with a deposit
//! gets a refund signed as soon as the deposit exists, written to one file
//! per sale. Those files can be copied anywhere. A second machine running
//! `--watch-config` needs nothing but an Evrmore node to read them and send
//! each one once its time comes. **It holds no keys and no seed**: a refund
//! can only pay the seller's own address, and the chain rejects it before its
//! locktime, so the watcher cannot take anything or act early.
//!
//! What it cannot do: the claim side. Collecting a Lightning payment needs
//! the seller's node and the preimage, and neither can be signed in advance.
//! The watcher is a safety net for the seller's asset, not a substitute for
//! being available.

use std::path::{Path, PathBuf};

use evrlight_core::evr::chain::ChainSource;
use evrlight_core::evr::tx;
use evrlight_core::seller::StandbyRefund;

/// One file per sale, named after it so a second write replaces the same one.
pub fn path_for(dir: &Path, swap_id: &str) -> PathBuf {
    dir.join(format!("{}.refund.json", safe_name(swap_id)))
}

/// Swap ids are hex from the application itself, but the name of a file to
/// be written is not the place to trust that.
fn safe_name(swap_id: &str) -> String {
    swap_id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').take(64).collect()
}

/// Write one, whole or not at all.
pub fn save(dir: &Path, refund: &StandbyRefund) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))?;
    let path = path_for(dir, &refund.swap_id);
    let text = serde_json::to_string_pretty(refund).map_err(|e| e.to_string())?;
    let temporary = path.with_extension("new");
    std::fs::write(&temporary, text.as_bytes()).map_err(|e| format!("could not write {}: {e}", temporary.display()))?;
    std::fs::rename(&temporary, &path).map_err(|e| format!("could not replace {}: {e}", path.display()))?;
    Ok(path)
}

/// Forget one, once the sale it belongs to is finished.
pub fn forget(dir: &Path, swap_id: &str) {
    let path = path_for(dir, swap_id);
    if path.exists() {
        match std::fs::remove_file(&path) {
            Ok(()) => tracing::info!("{} is no longer needed", path.display()),
            Err(e) => tracing::warn!("could not remove {}: {e}", path.display()),
        }
    }
}

/// Everything in a directory, with the unreadable ones named rather than
/// skipped silently: a refund that cannot be read is exactly what somebody
/// needs to know about.
pub fn load_all(dir: &Path) -> Result<(Vec<StandbyRefund>, Vec<String>), String> {
    let mut found = Vec::new();
    let mut problems = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|e| format!("could not read {}: {e}", dir.display()))?;
    for entry in entries {
        let path = match entry {
            Ok(entry) => entry.path(),
            Err(e) => {
                problems.push(format!("{}: {e}", dir.display()));
                continue;
            }
        };
        if !path.to_string_lossy().ends_with(".refund.json") {
            continue;
        }
        match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|text| {
            serde_json::from_str::<StandbyRefund>(&text).map_err(|e| e.to_string())
        }) {
            Ok(refund) => found.push(refund),
            Err(e) => problems.push(format!("{}: {e}", path.display())),
        }
    }
    found.sort_by(|a, b| a.broadcast_from_height.cmp(&b.broadcast_from_height));
    Ok((found, problems))
}

/// What the watcher decided about one refund.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Its time has not come.
    TooEarly { blocks_to_wait: u32 },
    /// The contract has already been spent: claimed by the buyer, or
    /// refunded by the seller themselves. Nothing to do, ever again.
    Settled,
    /// Due, and the contract is still there.
    Send,
    /// Something about the file does not add up. Never sent.
    Refused(String),
}

/// Decide, without touching the network, as much as can be decided without
/// it. `height` is the chain's; `spent` is whether the contract output has
/// already gone (which only the chain can say).
pub fn verdict(refund: &StandbyRefund, network: evrlight_core::network::Network, height: u32, spent: Option<bool>) -> Verdict {
    if refund.network != network {
        return Verdict::Refused(format!("it is for {}, not {}", refund.network.protocol_name(), network.protocol_name()));
    }
    // A file is not a key, but it is still input: the transaction in it has
    // to be a transaction, and it has to be the one the rest of the file
    // describes. A file that disagrees with itself is not acted on.
    let tx = match tx::tx_from_hex(&refund.tx_hex) {
        Ok(tx) => tx,
        Err(e) => return Verdict::Refused(format!("the transaction cannot be read ({e})")),
    };
    if tx.compute_txid().to_string() != refund.txid {
        return Verdict::Refused("the transaction is not the one the file names".into());
    }
    let spends_the_contract = tx
        .input
        .iter()
        .any(|i| i.previous_output.txid.to_string() == refund.contract_txid && i.previous_output.vout == refund.asset_vout);
    if !spends_the_contract {
        return Verdict::Refused("the transaction does not spend the contract the file names".into());
    }
    if spent == Some(true) {
        return Verdict::Settled;
    }
    if height < refund.broadcast_from_height {
        return Verdict::TooEarly { blocks_to_wait: refund.broadcast_from_height - height };
    }
    Verdict::Send
}

/// Send the ones that are due. Returns a line per refund for the log.
pub async fn send_due(
    chain: &dyn ChainSource,
    network: evrlight_core::network::Network,
    refunds: &[StandbyRefund],
    dir: &Path,
    dry_run: bool,
) -> Result<Vec<String>, String> {
    let height = chain.block_height().await.map_err(|e| format!("the Evrmore node did not give a height: {e}"))?;
    let mut lines = Vec::new();
    for refund in refunds {
        // Whether the contract is still there is asked only when the answer
        // could change what happens, which keeps a directory of old refunds
        // from hammering the node.
        let spent = match verdict(refund, network, height, None) {
            Verdict::Send => {
                let outpoint = bitcoin::OutPoint {
                    txid: match refund.contract_txid.parse() {
                        Ok(txid) => txid,
                        Err(_) => {
                            lines.push(format!("{}: the contract transaction id is not valid", refund.swap_id));
                            continue;
                        }
                    },
                    vout: refund.asset_vout,
                };
                match chain.is_unspent(&outpoint).await {
                    Ok(unspent) => Some(!unspent),
                    Err(e) => {
                        lines.push(format!("{}: could not check the contract ({e}); not sent", refund.swap_id));
                        continue;
                    }
                }
            }
            _ => None,
        };
        match verdict(refund, network, height, spent) {
            Verdict::TooEarly { blocks_to_wait } => {
                lines.push(format!("{}: {blocks_to_wait} more blocks", refund.swap_id));
            }
            Verdict::Settled => {
                lines.push(format!("{}: the contract was already spent; the file is no longer needed", refund.swap_id));
                if !dry_run {
                    forget(dir, &refund.swap_id);
                }
            }
            Verdict::Refused(why) => lines.push(format!("{}: refused: {why}", refund.swap_id)),
            Verdict::Send => {
                let tx = tx::tx_from_hex(&refund.tx_hex).map_err(|e| e.to_string())?;
                if dry_run {
                    lines.push(format!("{}: would send {} now", refund.swap_id, refund.txid));
                    continue;
                }
                match chain.broadcast(&tx).await {
                    Ok(outcome) => lines.push(format!(
                        "{}: sent {} ({} {}, {:?})",
                        refund.swap_id,
                        refund.txid,
                        evrlight_core::evr::format_units(refund.asset_amount),
                        refund.asset_name,
                        outcome
                    )),
                    Err(e) => lines.push(format!("{}: could not send {} ({e}); will try again", refund.swap_id, refund.txid)),
                }
            }
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    use super::*;
    use evrlight_core::network::Network;

    fn refund() -> StandbyRefund {
        // A real signed refund from the scenario tests would need the whole
        // engine; what is tested here is the deciding, which needs only a
        // transaction that spends a named output. This one spends a
        // coinbase-shaped input, which is enough to be read back.
        let tx = bitcoin::Transaction {
            version: bitcoin::transaction::Version::TWO,
            lock_time: bitcoin::absolute::LockTime::from_height(1_000_500).unwrap(),
            input: vec![bitcoin::TxIn {
                previous_output: bitcoin::OutPoint {
                    txid: "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b".parse().unwrap(),
                    vout: 1,
                },
                script_sig: bitcoin::ScriptBuf::new(),
                sequence: bitcoin::Sequence(0xffff_fffe),
                witness: bitcoin::Witness::new(),
            }],
            output: vec![],
        };
        StandbyRefund {
            swap_id: "abc123".into(),
            network: Network::Testnet,
            asset_name: "TICKET".into(),
            asset_amount: 4 * evrlight_core::evr::COIN,
            evr_amount: 100_000_000,
            contract_txid: "4a5e1e4baab89f3a32518a88c31bc87f618f76673e2cc77ab2127b7afdeda33b".into(),
            asset_vout: 1,
            evr_vout: 0,
            valid_from_height: 1_000_500,
            broadcast_from_height: 1_000_510,
            txid: tx.compute_txid().to_string(),
            tx_hex: tx::tx_to_hex(&tx),
            fee: 3_500_000,
            made_at: 1_795_000_000,
        }
    }

    #[test]
    fn nothing_is_sent_before_its_time() {
        let r = refund();
        assert_eq!(verdict(&r, Network::Testnet, 1_000_000, None), Verdict::TooEarly { blocks_to_wait: 510 });
        assert_eq!(verdict(&r, Network::Testnet, 1_000_509, None), Verdict::TooEarly { blocks_to_wait: 1 });
        assert_eq!(verdict(&r, Network::Testnet, 1_000_510, None), Verdict::Send);
    }

    #[test]
    fn a_contract_that_has_already_been_spent_is_left_alone() {
        let r = refund();
        assert_eq!(verdict(&r, Network::Testnet, 1_000_600, Some(true)), Verdict::Settled);
        assert_eq!(verdict(&r, Network::Testnet, 1_000_600, Some(false)), Verdict::Send);
        // Being spent settles it even before the locktime, so a claimed
        // contract stops being watched at once.
        assert_eq!(verdict(&r, Network::Testnet, 1_000_000, Some(true)), Verdict::Settled);
    }

    #[test]
    fn a_file_that_disagrees_with_itself_is_never_sent() {
        let good = refund();
        let cases = [
            (StandbyRefund { network: Network::Regtest, ..good.clone() }, "it is for regtest"),
            (StandbyRefund { tx_hex: "not hex".into(), ..good.clone() }, "cannot be read"),
            (StandbyRefund { txid: "00".repeat(32), ..good.clone() }, "not the one the file names"),
            (StandbyRefund { asset_vout: 7, ..good.clone() }, "does not spend the contract"),
            (StandbyRefund { contract_txid: "11".repeat(32), ..good.clone() }, "does not spend the contract"),
        ];
        for (refund, expected) in cases {
            match verdict(&refund, Network::Testnet, 1_000_600, Some(false)) {
                Verdict::Refused(why) => assert!(why.contains(expected), "{why} should mention {expected}"),
                other => panic!("{expected}: got {other:?}"),
            }
        }
    }

    #[test]
    fn a_directory_of_them_is_read_oldest_deadline_first_and_bad_files_are_named() {
        let dir = tempfile::tempdir().unwrap();
        let first = refund();
        let mut second = refund();
        second.swap_id = "def456".into();
        second.broadcast_from_height = 1_000_400;
        save(dir.path(), &first).unwrap();
        save(dir.path(), &second).unwrap();
        std::fs::write(dir.path().join("broken.refund.json"), b"{ not json").unwrap();
        // Not one of ours, so not even looked at.
        std::fs::write(dir.path().join("notes.txt"), b"hello").unwrap();

        let (found, problems) = load_all(dir.path()).unwrap();
        assert_eq!(found.iter().map(|r| r.swap_id.as_str()).collect::<Vec<_>>(), vec!["def456", "abc123"]);
        assert_eq!(problems.len(), 1, "{problems:?}");
        assert!(problems[0].contains("broken.refund.json"));

        forget(dir.path(), "abc123");
        let (found, _) = load_all(dir.path()).unwrap();
        assert_eq!(found.len(), 1);
        // Nothing left over from writing.
        assert!(!dir.path().join("abc123.refund.new").exists());
    }

    #[test]
    fn a_swap_id_cannot_choose_where_the_file_goes() {
        let path = path_for(Path::new("/refunds"), "../../etc/passwd");
        assert_eq!(path, Path::new("/refunds").join("etcpasswd.refund.json"));
    }
}
