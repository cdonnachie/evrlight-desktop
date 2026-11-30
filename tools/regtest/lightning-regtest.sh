#!/usr/bin/env bash
# Local Lightning test bed: a regtest Bitcoin node + two LND nodes with a channel.
#
#   buyer LND  --(channel, all funds on the buyer side)-->  seller LND
#
# so the seller node can receive and the buyer node can pay. Nothing here
# touches a public network. Used by the `lnd_regtest` integration tests; see
# docs/TESTING.md.
#
# The Bitcoin node is Bitcoin Core if BITCOIND_BIN is set, otherwise btcd:
#
#   BITCOIND_BIN=/path/to/bitcoin/bin LND_BIN=/path/to/lnd-dir DATA=/path/to/empty-dir \
#     tools/regtest/lightning-regtest.sh start
#   BTCD_BIN=/path/to/btcd-dir        LND_BIN=/path/to/lnd-dir DATA=/path/to/empty-dir \
#     tools/regtest/lightning-regtest.sh start
#   ... mine [blocks]
#   ... stop
#
# Use a separate DATA directory per backend. Works in Git Bash on Windows and
# in bash on Linux/macOS.
set -euo pipefail

: "${LND_BIN:?set LND_BIN to the directory containing lnd and lncli}"
: "${DATA:?set DATA to a scratch directory}"
if [ -n "${BITCOIND_BIN:-}" ]; then
  BACKEND=bitcoind
elif [ -n "${BTCD_BIN:-}" ]; then
  BACKEND=btcd
else
  echo "set BITCOIND_BIN (directory with bitcoind, bitcoin-cli) or BTCD_BIN (directory with btcd, btcctl)" >&2
  exit 2
fi

EXE=""
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) EXE=".exe" ;; esac
native() { if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else echo "$1"; fi; }

RPC_USER=evrlight
RPC_PASS=evrlight-regtest
BITCOIND_RPC=127.0.0.1:18443
ZMQ_BLOCK=tcp://127.0.0.1:28332
ZMQ_TX=tcp://127.0.0.1:28333
BTCD_RPC=127.0.0.1:18334
SELLER_P2P=127.0.0.1:19735
SELLER_RPC=127.0.0.1:11009
SELLER_REST=127.0.0.1:18081
BUYER_P2P=127.0.0.1:19736
BUYER_RPC=127.0.0.1:11010
BUYER_REST=127.0.0.1:18082

lncli_seller() { "$LND_BIN/lncli$EXE" --lnddir="$(native "$DATA/lnd-seller")" --rpcserver=$SELLER_RPC --network=regtest "$@"; }
lncli_buyer() { "$LND_BIN/lncli$EXE" --lnddir="$(native "$DATA/lnd-buyer")" --rpcserver=$BUYER_RPC --network=regtest "$@"; }
json_field() { python -c "import sys,json; print(json.load(sys.stdin)$1)"; }

# ------------------------------------------------------------- Bitcoin Core ---

bitcoin_cli() {
  "$BITCOIND_BIN/bitcoin-cli$EXE" -regtest -rpcconnect=127.0.0.1 -rpcport=18443 \
    -rpcuser=$RPC_USER -rpcpassword=$RPC_PASS "$@"
}

start_bitcoind() {
  mkdir -p "$DATA/bitcoind"
  "$BITCOIND_BIN/bitcoind$EXE" -regtest -datadir="$(native "$DATA/bitcoind")" -server -listen=0 \
    -rpcbind=127.0.0.1 -rpcallowip=127.0.0.1 -rpcport=18443 -rpcuser=$RPC_USER -rpcpassword=$RPC_PASS \
    -zmqpubrawblock=$ZMQ_BLOCK -zmqpubrawtx=$ZMQ_TX -txindex=1 -fallbackfee=0.0002 \
    >"$DATA/bitcoind/stdout.log" 2>&1 &
  echo $! >"$DATA/bitcoind.pid"
  for _ in $(seq 1 60); do
    if bitcoin_cli getblockcount >/dev/null 2>&1; then
      bitcoin_cli loadwallet miner >/dev/null 2>&1 || bitcoin_cli createwallet miner >/dev/null 2>&1 || true
      return 0
    fi
    sleep 0.5
  done
  echo "bitcoind did not start; see $DATA/bitcoind/stdout.log" >&2
  return 1
}

# --------------------------------------------------------------------- btcd ---

btcctl() {
  "$BTCD_BIN/btcctl$EXE" --regtest --rpcuser=$RPC_USER --rpcpass=$RPC_PASS --rpcserver=$BTCD_RPC \
    --rpccert="$(native "$DATA/btcd/rpc.cert")" "$@"
}

start_btcd() {
  local mining_addr="$1"
  mkdir -p "$DATA/btcd"
  "$BTCD_BIN/btcd$EXE" --regtest \
    --datadir="$(native "$DATA/btcd/data")" --logdir="$(native "$DATA/btcd/logs")" \
    --rpccert="$(native "$DATA/btcd/rpc.cert")" --rpckey="$(native "$DATA/btcd/rpc.key")" \
    --rpcuser=$RPC_USER --rpcpass=$RPC_PASS --rpclisten=$BTCD_RPC --listen=127.0.0.1:18555 \
    --txindex --miningaddr="$mining_addr" >"$DATA/btcd/stdout.log" 2>&1 &
  echo $! >"$DATA/btcd.pid"
  for _ in $(seq 1 60); do
    if btcctl getblockcount >/dev/null 2>&1; then return 0; fi
    sleep 0.5
  done
  echo "btcd did not start; see $DATA/btcd/stdout.log" >&2
  return 1
}

# ------------------------------------------------------------------- shared ---

# Mine N blocks on whichever backend is in use.
mine() {
  if [ "$BACKEND" = bitcoind ]; then
    bitcoin_cli -rpcwallet=miner generatetoaddress "$1" "$(cat "$DATA/miner-address")" >/dev/null
  else
    btcctl generate "$1" >/dev/null
  fi
}

stop_pid() {
  local f="$DATA/$1.pid"
  if [ -f "$f" ]; then
    kill "$(cat "$f")" 2>/dev/null || true
    rm -f "$f"
  fi
}

start_lnd() {
  local name="$1" p2p="$2" rpc="$3" rest="$4"
  local backend_args
  if [ "$BACKEND" = bitcoind ]; then
    backend_args=(--bitcoin.node=bitcoind --bitcoind.rpchost=$BITCOIND_RPC
      --bitcoind.rpcuser=$RPC_USER --bitcoind.rpcpass=$RPC_PASS
      --bitcoind.zmqpubrawblock=$ZMQ_BLOCK --bitcoind.zmqpubrawtx=$ZMQ_TX)
  else
    backend_args=(--bitcoin.node=btcd --btcd.rpchost=$BTCD_RPC
      --btcd.rpcuser=$RPC_USER --btcd.rpcpass=$RPC_PASS
      --btcd.rpccert="$(native "$DATA/btcd/rpc.cert")")
  fi
  "$LND_BIN/lnd$EXE" --lnddir="$(native "$DATA/lnd-$name")" --noseedbackup \
    --bitcoin.regtest "${backend_args[@]}" \
    --listen=$p2p --rpclisten=$rpc --restlisten=$rest \
    --alias="evrlight-$name" --debuglevel=info >"$DATA/lnd-$name.log" 2>&1 &
  echo $! >"$DATA/lnd-$name.pid"
}

wait_rpc() {
  local cli="$1"
  for _ in $(seq 1 120); do
    if $cli getinfo >/dev/null 2>&1; then return 0; fi
    sleep 1
  done
  echo "$cli did not come up" >&2
  return 1
}

wait_synced() {
  local cli="$1"
  for _ in $(seq 1 120); do
    if $cli getinfo 2>/dev/null | grep -q '"synced_to_chain": *true'; then return 0; fi
    sleep 1
  done
  echo "$cli did not sync" >&2
  return 1
}

stop_all() {
  lncli_seller stop >/dev/null 2>&1 || true
  lncli_buyer stop >/dev/null 2>&1 || true
  sleep 3
  if [ "$BACKEND" = bitcoind ]; then
    bitcoin_cli stop >/dev/null 2>&1 || true
  else
    btcctl stop >/dev/null 2>&1 || true
  fi
  sleep 2
  stop_pid lnd-seller
  stop_pid lnd-buyer
  stop_pid "$BACKEND"
}

# Give the buyer's LND wallet coins to open a channel with.
fund_buyer() {
  if [ "$BACKEND" = bitcoind ]; then
    # Bitcoin Core mines to its own wallet and simply pays the buyer.
    if [ ! -f "$DATA/miner-address" ]; then
      bitcoin_cli -rpcwallet=miner getnewaddress >"$DATA/miner-address"
    fi
    if [ "$(bitcoin_cli getblockcount)" -lt 110 ]; then mine 110; fi
    wait_synced lncli_seller
    wait_synced lncli_buyer
    if [ "$(lncli_buyer walletbalance | json_field '["confirmed_balance"]')" -lt 10000000 ]; then
      local addr
      addr=$(lncli_buyer newaddress p2wkh | json_field '["address"]')
      bitcoin_cli -rpcwallet=miner sendtoaddress "$addr" 1 >/dev/null
      mine 6
    fi
  else
    # btcd pays block rewards to a fixed address chosen at startup, so it is
    # started mining straight into the buyer's wallet (see `start`).
    if [ "$(btcctl getblockcount)" -lt 500 ]; then
      # Enough blocks to activate segwit/taproot and mature the coinbases,
      # mined while both nodes are connected so they follow along.
      for _ in 1 2 3 4 5; do
        mine 100
        sleep 1
      done
    fi
    mine 1
  fi
  wait_synced lncli_seller
  wait_synced lncli_buyer
}

case "${1:-}" in
start)
  mkdir -p "$DATA"
  echo "Bitcoin backend: $BACKEND"
  if [ "$BACKEND" = bitcoind ]; then
    start_bitcoind
  else
    if [ ! -f "$DATA/mining-address" ]; then
      # btcd needs its mining address at startup, and the address has to come
      # from an LND wallet, which needs btcd. So: bring everything up once
      # with a placeholder (mining nothing), ask for an address, start over.
      start_btcd "bcrt1qw508d6qejxtdg4y5r3zarvary0c5xw7kygt080"
      start_lnd buyer $BUYER_P2P $BUYER_RPC $BUYER_REST
      wait_rpc lncli_buyer
      lncli_buyer newaddress p2wkh | json_field '["address"]' >"$DATA/mining-address"
      stop_all
    fi
    start_btcd "$(cat "$DATA/mining-address")"
  fi
  start_lnd seller $SELLER_P2P $SELLER_RPC $SELLER_REST
  start_lnd buyer $BUYER_P2P $BUYER_RPC $BUYER_REST
  wait_rpc lncli_seller
  wait_rpc lncli_buyer
  fund_buyer

  if ! lncli_seller listchannels | grep -q '"active": *true'; then
    for _ in $(seq 1 60); do
      BAL=$(lncli_buyer walletbalance | json_field '["confirmed_balance"]')
      if [ "$BAL" -gt 10000000 ]; then break; fi
      sleep 1
    done
    echo "buyer on-chain balance: $BAL sats"
    SELLER_PUB=$(lncli_seller getinfo | json_field '["identity_pubkey"]')
    lncli_buyer connect "$SELLER_PUB@$SELLER_P2P" >/dev/null 2>&1 || true
    lncli_buyer openchannel --node_key "$SELLER_PUB" --local_amt 5000000 >/dev/null
    for _ in $(seq 1 90); do
      mine 1
      if lncli_seller listchannels | grep -q '"active": *true'; then break; fi
      sleep 1
    done
  fi
  lncli_seller listchannels | grep -q '"active": *true' || { echo "channel did not become active" >&2; exit 1; }

  # The restricted credential the application actually needs.
  rm -f "$DATA/seller-evrlight.macaroon"
  lncli_seller bakemacaroon invoices:read invoices:write info:read \
    --save_to "$(native "$DATA/seller-evrlight.macaroon")" >/dev/null

  hexfile() { python -c "import sys; print(open(sys.argv[1],'rb').read().hex())" "$1"; }
  {
    echo "export EVRLIGHT_LND_SELLER_REST=https://$SELLER_REST"
    echo "export EVRLIGHT_LND_SELLER_TLS_CERT='$(native "$DATA/lnd-seller/tls.cert")'"
    echo "export EVRLIGHT_LND_SELLER_MACAROON_HEX=$(hexfile "$DATA/seller-evrlight.macaroon")"
    echo "export EVRLIGHT_LND_BUYER_REST=https://$BUYER_REST"
    echo "export EVRLIGHT_LND_BUYER_TLS_CERT='$(native "$DATA/lnd-buyer/tls.cert")'"
    echo "export EVRLIGHT_LND_BUYER_MACAROON_HEX=$(hexfile "$DATA/lnd-buyer/data/chain/bitcoin/regtest/admin.macaroon")"
    if [ "$BACKEND" = bitcoind ]; then
      # Lets a test mine Bitcoin blocks itself (the hold-timeout test needs to).
      echo "export EVRLIGHT_BITCOIND_RPC_URL=http://$BITCOIND_RPC/wallet/miner"
      echo "export EVRLIGHT_BITCOIND_RPC_USER=$RPC_USER"
      echo "export EVRLIGHT_BITCOIND_RPC_PASSWORD=$RPC_PASS"
      # For the built-in ("managed") Lightning node tests, which start a
      # third LND of their own against this Bitcoin Core.
      echo "export EVRLIGHT_LND_BINARY='$(native "$LND_BIN/lnd$EXE")'"
      echo "export EVRLIGHT_LND_BUYER_P2P=$BUYER_P2P"
      echo "export EVRLIGHT_MANAGED_BITCOIND_RPCHOST=$BITCOIND_RPC"
      echo "export EVRLIGHT_MANAGED_BITCOIND_RPCUSER=$RPC_USER"
      echo "export EVRLIGHT_MANAGED_BITCOIND_RPCPASS=$RPC_PASS"
      echo "export EVRLIGHT_MANAGED_BITCOIND_ZMQBLOCK=$ZMQ_BLOCK"
      echo "export EVRLIGHT_MANAGED_BITCOIND_ZMQTX=$ZMQ_TX"
    fi
  } >"$DATA/lightning.env"
  echo "ready. Environment for the tests written to $DATA/lightning.env"
  ;;
mine)
  mine "${2:-1}"
  ;;
stop)
  stop_all
  echo "stopped"
  ;;
*)
  echo "usage: $0 start|stop|mine [blocks]" >&2
  exit 2
  ;;
esac
