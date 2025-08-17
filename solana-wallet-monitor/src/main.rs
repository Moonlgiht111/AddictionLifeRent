use futures_util::stream::StreamExt;
use solana_client::{
    nonblocking::pubsub_client::PubsubClient,
    rpc_client::RpcClient,
    rpc_config::{RpcTransactionLogsConfig, RpcTransactionLogsFilter},
    rpc_response::RpcLogsResponse,
};
use solana_sdk::{commitment_config::CommitmentConfig, pubkey::Pubkey};
use solana_transaction_status::{
    EncodedConfirmedTransactionWithStatusMeta, UiTransactionEncoding,
    UiTransactionTokenBalance,
};
use std::{collections::HashMap, str::FromStr, sync::Arc};
use tokio;

// --- Configuración ---
const RPC_URL: &str = "https://api.mainnet-beta.solana.com";
const WSS_URL: &str = "wss://api.mainnet-beta.solana.com";
const WALLET_TO_WATCH: &str = "EXPtnnwBmgDrFeVorgxy3jUTv5qAh9nYAHkJxiySTtjQ";
// --- Fin de Configuración ---

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct TransactionMeta {
    pre_token_balances: Option<Vec<UiTransactionTokenBalance>>,
    post_token_balances: Option<Vec<UiTransactionTokenBalance>>,
}

#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct ParsedTransaction {
    meta: Option<TransactionMeta>,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("Iniciando monitor de wallet para: {}", WALLET_TO_WATCH);
    let wallet_pubkey = Pubkey::from_str(WALLET_TO_WATCH)?;

    let rpc_client = Arc::new(RpcClient::new_with_commitment(
        RPC_URL.to_string(),
        CommitmentConfig::confirmed(),
    ));

    let pubsub_client = PubsubClient::new(WSS_URL).await?;

    let (mut logs_stream, unsubscribe) = pubsub_client
        .logs_subscribe(
            RpcTransactionLogsFilter::Mentions(vec![WALLET_TO_WATCH.to_string()]),
            RpcTransactionLogsConfig {
                commitment: Some(CommitmentConfig::confirmed()),
            },
        )
        .await?;

    println!("Conectado y escuchando logs...");

    while let Some(log) = logs_stream.next().await {
        let RpcLogsResponse { value, .. } = log;
        if value.err.is_some() {
            continue;
        }

        let signature = value.signature;
        println!("> Log detectado para la firma: {}", signature);

        let rpc_client_clone = Arc::clone(&rpc_client);
        let wallet_pubkey_clone = wallet_pubkey.clone();

        tokio::spawn(async move {
            tokio::time::sleep(tokio::time::Duration::from_secs(2)).await;

            match get_and_process_transaction(rpc_client_clone, &signature, &wallet_pubkey_clone).await {
                Ok(Some(purchase_info)) => {
                    println!("\n✅ ¡COMPRA DETECTADA!");
                    println!("   - Wallet: {}", WALLET_TO_WATCH);
                    println!("   - Token Comprado: {}", purchase_info.token_address);
                    println!("   - Cantidad: {}", purchase_info.amount);
                    println!("   - Pagado con: {}", purchase_info.paid_with);
                    println!("   - Transacción: https://solscan.io/tx/{}\n", signature);
                }
                Ok(None) => { /* No es una compra, ignorar */ }
                Err(e) => {
                    eprintln!("[ERROR] Procesando tx {}: {:?}", signature, e);
                }
            }
        });
    }

    unsubscribe().await;
    Ok(())
}

struct PurchaseInfo {
    token_address: String,
    amount: f64,
    paid_with: String,
}

async fn get_and_process_transaction(
    rpc_client: Arc<RpcClient>,
    signature: &str,
    wallet_to_watch: &Pubkey,
) -> Result<Option<PurchaseInfo>, Box<dyn std::error::Error + Send + Sync>> {
    let tx_result = rpc_client.get_transaction(
        &solana_sdk::signature::Signature::from_str(signature)?,
        UiTransactionEncoding::JsonParsed,
    );

    let tx = match tx_result {
        Ok(tx) => tx.transaction,
        Err(_) => {
            // A veces el RPC no encuentra la tx inmediatamente. Podemos reintentar o simplemente ignorar.
            return Ok(None);
        }
    };

    let meta = match tx.meta {
        Some(m) => m,
        None => return Ok(None),
    };

    let pre_balances = meta.pre_token_balances.unwrap_or_default();
    let post_balances = meta.post_token_balances.unwrap_or_default();
    let owner_str = wallet_to_watch.to_string();

    let pre_map: HashMap<String, &UiTransactionTokenBalance> = pre_balances
        .iter()
        .filter(|b| b.owner == Some(owner_str.clone()))
        .map(|b| (b.mint.clone(), b))
        .collect();

    let post_map: HashMap<String, &UiTransactionTokenBalance> = post_balances
        .iter()
        .filter(|b| b.owner == Some(owner_str.clone()))
        .map(|b| (b.mint.clone(), b))
        .collect();

    let mut sol_or_stable_spent = ("".to_string(), 0.0);
    for (mint, pre_balance) in pre_map.iter() {
        if let Some(post_balance) = post_map.get(mint) {
            let pre_amount = pre_balance.ui_token_amount.ui_amount.unwrap_or(0.0);
            let post_amount = post_balance.ui_token_amount.ui_amount.unwrap_or(0.0);
            if post_amount < pre_amount {
                if mint == "So11111111111111111111111111111111111111112" || // WSOL
                   mint == "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v" || // USDC
                   mint == "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB" {   // USDT
                    sol_or_stable_spent = (mint.clone(), pre_amount - post_amount);
                }
            }
        }
    }

    if sol_or_stable_spent.1 == 0.0 { return Ok(None); }

    for (mint, post_balance) in post_map.iter() {
        if mint == "So11111111111111111111111111111111111111112" ||
           mint == "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v" ||
           mint == "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB" { continue; }

        let pre_amount = pre_map.get(mint).map_or(0.0, |b| b.ui_token_amount.ui_amount.unwrap_or(0.0));
        let post_amount = post_balance.ui_token_amount.ui_amount.unwrap_or(0.0);

        if post_amount > pre_amount && post_balance.ui_token_amount.decimals > 0 {
            let currency = match sol_or_stable_spent.0.as_str() {
                "So11111111111111111111111111111111111111112" => "WSOL",
                "EPjFWdd5AufqSSqeM2qN1xzybapC8G4wEGGkZwyTDt1v" => "USDC",
                "Es9vMFrzaCERmJfrF4H2FYD4KCoNkY11McCe8BenwNYB" => "USDT",
                _ => "Unknown",
            };
            return Ok(Some(PurchaseInfo {
                token_address: mint.clone(),
                amount: post_amount - pre_amount,
                paid_with: currency.to_string(),
            }));
        }
    }

    Ok(None)
}
