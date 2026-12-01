// Every command the frontend may call is listed here. tauri-build turns each
// into an `allow-<name>` permission, and `capabilities/default.json` grants
// exactly those to the main window. A command missing from either list cannot
// be invoked from the webview.
const COMMANDS: &[&str] = &[
    "profile_info",
    "open_profile",
    "get_status",
    "get_settings",
    "save_settings",
    "refresh_now",
    "list_offers",
    "quote_offer",
    "check_address",
    "start_purchase",
    "list_purchases",
    "get_purchase",
    "dismiss_purchase",
    "wallet_assets",
    "preflight_listing",
    "preview_listing_announcement",
    "create_listing",
    "cancel_listing",
    "list_listings",
    "list_sales",
    "selling_capacity",
    "get_sale",
    "list_price_suggestions",
    "publish_price_suggestion",
    "clear_price_suggestion",
    "get_identity",
    "create_identity",
    "import_identity",
    "reveal_identity_secret",
    "remove_identity",
    "get_own_profile",
    "publish_profile",
    "managed_lnd_status",
    "managed_lnd_install",
    "managed_lnd_create_wallet",
    "managed_lnd_reveal_seed",
    "managed_lnd_confirm_seed_backed_up",
    "managed_lnd_wallet",
    "managed_lnd_transactions",
    "managed_lnd_suggest_peers",
    "managed_lnd_connect_peer",
    "managed_lnd_open_channel",
    "managed_lnd_purchase_payment",
    "managed_lnd_pay_purchase",
    "managed_lnd_check_payout",
    "managed_lnd_pay_out",
    "reveal_seed",
    "confirm_seed_backed_up",
    "restore_seed",
    "backup_database",
];

fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(COMMANDS)),
    )
    .expect("failed to run tauri-build");
}
