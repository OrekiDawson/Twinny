use std::{net::SocketAddr, path::Path, sync::Arc};
use tokio::task::JoinSet;

use crate::{
    agent_lan_discovery::connect_paired,
    agent_lan_pairing::{LanPairingEndpoint, open_device_trust, require_private_address},
    agent_lan_query::{QueryReply, RemoteQuery, query},
};

/// Use DNS-SD only to find a previously authorized identity. Each request may
/// try multiple interfaces to connect, then uses exactly one verified peer.
pub async fn query_paired(
    directory: &Path,
    device_id: &str,
    request: &RemoteQuery,
) -> Result<QueryReply, &'static str> {
    let peer: iroh::PublicKey = device_id.parse().map_err(|_| "invalid_device")?;
    let directory = directory.to_owned();
    let (directory, addresses) = tokio::task::spawn_blocking(move || {
        let trust = open_device_trust(&directory).map_err(|_| "trust_unavailable")?;
        let matched = trust
            .已配对设备()
            .map_err(|_| "trust_unavailable")?
            .iter()
            .any(|(key, _)| key == peer.as_bytes());
        if !matched {
            return Err("device_not_paired");
        }
        let mut addresses = if_addrs::get_if_addrs()
            .map_err(|_| "lan_unavailable")?
            .into_iter()
            .map(|interface| SocketAddr::new(interface.ip(), 0))
            .filter(|address| {
                !address.ip().is_loopback() && require_private_address(*address).is_ok()
            })
            .collect::<Vec<_>>();
        addresses.sort_unstable();
        addresses.dedup();
        Ok((directory, addresses))
    })
    .await
    .map_err(|_| "lan_unavailable")??;

    let mut connections = JoinSet::new();
    for address in addresses.into_iter().take(8) {
        let directory = directory.clone();
        connections.spawn(async move {
            let (endpoint, trust) = LanPairingEndpoint::bind_persistent(&directory, address)
                .await
                .map_err(|_| "lan_unavailable")?;
            match connect_paired(&endpoint, Arc::new(trust), peer, &[address.ip()]).await {
                Ok(connection) => Ok((endpoint, connection)),
                Err(_) => {
                    endpoint.close().await;
                    Err("peer_unavailable")
                }
            }
        });
    }

    while let Some(result) = connections.join_next().await {
        if let Ok(Ok((endpoint, connection))) = result {
            // Never replay a mutating request on another connection after sending it.
            connections.abort_all();
            let result = query(&connection, request)
                .await
                .map_err(|_| "request_unconfirmed");
            endpoint.close().await;
            return result;
        }
    }
    Err("peer_unavailable")
}
