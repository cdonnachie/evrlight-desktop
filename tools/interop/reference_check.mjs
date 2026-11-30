// Cross-implementation check: run the *reference* EvrLight JavaScript against
// data produced by this application's Rust code.
//
// Nothing from the reference repositories is copied into this project. This
// script loads functions out of local clones at run time:
//
//   node tools/interop/reference_check.mjs <seller_repo> <buyer_repo> <vectors.json> <reply_out.json>
//
// <seller_repo> must have had `npm ci --ignore-scripts` run in it.
// It checks, using the reference's own code:
//   1. verifyEvent()            accepts an offer event we signed
//   2. the buyer page's offer validation block accepts our offer content
//   3. the buyer page's price formula gives the invoice amount we would issue
//   4. decrypt()                reads an acceptance message we encrypted
//   5. getSwapAddress()         derives the same contract address we did
//   6. generateHtlc()           builds the same contract script we did
// and writes a message encrypted with the reference encrypt() for the Rust
// side to decrypt.

import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";
import vm from "node:vm";

const [sellerRepo, buyerRepo, vectorsPath, replyOut] = process.argv.slice(2);
if (!replyOut) {
  console.error("usage: reference_check.mjs <seller_repo> <buyer_repo> <vectors.json> <reply_out.json>");
  process.exit(2);
}
const requireFromSeller = createRequire(path.join(path.resolve(sellerRepo), "seller.js"));
const sellerSrc = readFileSync(path.join(sellerRepo, "seller.js"), "utf8");
const buyerSrc = readFileSync(path.join(buyerRepo, "index.html"), "utf8");
const vectors = JSON.parse(readFileSync(vectorsPath, "utf8"));

function slice(src, startMarker, endMarker) {
  const a = src.indexOf(startMarker);
  const b = src.indexOf(endMarker, a);
  if (a < 0 || b < 0) throw new Error("marker not found: " + startMarker);
  return src.slice(a, b);
}

// --- load reference functions from seller.js into a sandbox -----------------
const sandbox = {
  require: requireFromSeller,
  Buffer,
  BigInt,
  console,
  crypto: requireFromSeller("crypto"),
  evrmorejs: requireFromSeller("evrmorejs-lib"),
  nobleSecp256k1: requireFromSeller("noble-secp256k1"),
  network: null,
};
sandbox.network = sandbox.evrmorejs.networks.evrmoreTestnet;
{
  const { chacha20 } = requireFromSeller("@noble/ciphers/chacha");
  const { extract, expand } = requireFromSeller("@noble/hashes/hkdf");
  const { hmac } = requireFromSeller("@noble/hashes/hmac");
  const { sha256 } = requireFromSeller("@noble/hashes/sha256");
  const { equalBytes } = requireFromSeller("@noble/ciphers/utils");
  Object.assign(sandbox, { chacha20, hkdfExtract: extract, hkdfExpand: expand, hmac, nobleSha256: sha256, equalBytes });
}
vm.createContext(sandbox);
const referenceCode = [
  slice(sellerSrc, "function generateHtlc(", "var DUST_THRESHOLD"),
  slice(sellerSrc, "var NIP44_VERSION = 2;", "function isValidJson("),
].join("\n");
vm.runInContext(referenceCode, sandbox);

const results = [];
const check = (name, ok, detail = "") => {
  results.push({ name, ok });
  console.log(`${ok ? "PASS" : "FAIL"}  ${name}${detail ? "  " + detail : ""}`);
};

// 1. event signature
check("reference verifyEvent() accepts our signed offer event", await sandbox.verifyEvent(vectors.offer_event));
const tampered = { ...vectors.offer_event, content: vectors.offer_event.content.replace("SWAPASSET", "SWAPASSEX") };
check("reference verifyEvent() rejects a tampered copy", !(await sandbox.verifyEvent(tampered)));

// 2. the buyer page's own validation of an asset offer
const isHexSrc = slice(buyerSrc, "    function isHex(h) {", "    function checkHeartbeat()");
const nameSrc = slice(buyerSrc, "    var ASSET_NAME_CHARSET", "    function offerMatchesCoinFilter");
const blockStart = buyerSrc.indexOf("if (Object.keys(parsedEvent).length !== 13) return;");
const blockEnd = buyerSrc.indexOf("} else {", blockStart);
const validationBlock = buyerSrc.slice(blockStart, blockEnd);
const validate = vm.runInNewContext(
  `(function (parsedEvent, config) { var BUYER_PROTOCOL_VERSION = 3; ${isHexSrc} ${nameSrc} ${validationBlock} return "accepted"; })`,
  { BigInt },
);
const offer = JSON.parse(vectors.offer_event.content);
check("reference buyer page accepts our offer content", validate(offer, { network: "testnet" }) === "accepted");
check("reference buyer page rejects it for another network", validate(offer, { network: "mainnet" }) !== "accepted");
check("reference buyer page drops a zero-fee offer (documented quirk D6)", validate({ ...offer, fee: 0 }, { network: "testnet" }) !== "accepted");

// 3. the buyer page's price formula (copied expression by expression from index.html)
const formula = slice(buyerSrc, "var baseLsats = jsonAssetAmount", "service_fee = total - baseLsats;");
const price = vm.runInNewContext(`(function (content, jsonAssetAmount) { var total; ${formula} return Number(total.toFixed(0)); })`);
const total = price(offer, vectors.quantity);
check("reference price formula equals ours", total === vectors.expected_total_sats, `(${total} vs ${vectors.expected_total_sats})`);

// 4. NIP-44: reference decrypts what we encrypted
const plaintext = sandbox.decrypt(vectors.listing_secret_hex, vectors.buyer_pubkey, vectors.accept_event.content);
check("reference decrypt() reads our encrypted acceptance", plaintext === vectors.accept_plaintext);

// 5 & 6. contract script and address from the acceptance, as seller.js leaseUtxos() derives them
const accept = JSON.parse(plaintext);
const address = sandbox.getSwapAddress(offer.pubkey, accept.pubkey, accept.hash, accept.timelock);
check("reference getSwapAddress() equals the address we derived", address === accept.script_address && address === vectors.htlc_address, `(${address})`);
const script = Buffer.from(sandbox.generateHtlc(offer.pubkey, accept.pubkey, accept.hash, accept.timelock)).toString("hex");
check("reference generateHtlc() equals the script we built", script === vectors.redeem_script_hex);

// Give the Rust side something encrypted by the reference to decrypt.
const reply = "lntb1referenceencryptedthisstring";
writeFileSync(replyOut, JSON.stringify({ payload: sandbox.encrypt(vectors.listing_secret_hex, vectors.buyer_pubkey, reply), expected: reply }));

const failed = results.filter((r) => !r.ok).length;
console.log(`\n${results.length - failed}/${results.length} checks passed`);
process.exit(failed ? 1 : 0);
