use std::{collections::BTreeMap, net::SocketAddr, path::Path, sync::Arc, time::Duration};

use tokio::{sync::Mutex, task::JoinSet};

use crate::{
    agent_lan_discovery::resolve_paired,
    agent_lan_pairing::{LanPairingEndpoint, open_device_trust, require_private_address},
    agent_lan_query::{QueryReply, RemoteQuery, query},
};

type Route = (SocketAddr, SocketAddr);

#[derive(Default)]
pub struct LanClient {
    routes: Mutex<BTreeMap<iroh::PublicKey, Route>>,
}

impl LanClient {
    /// Cached addresses only shorten discovery. Every connection verifies the paired key
    /// and checks current trust before dispatching any operation.
    pub async fn query(
        &self,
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
        let cached = self.routes.lock().await.get(&peer).copied();
        if let Some((local, remote)) = cached.filter(|(local, _)| addresses.contains(local))
            && let Ok((endpoint, trust)) =
                LanPairingEndpoint::bind_persistent(&directory, local).await
        {
            if let Ok(Ok(connection)) = tokio::time::timeout(
                Duration::from_secs(3),
                endpoint.connect_trusted(Arc::new(trust), peer, remote),
            )
            .await
            {
                let response = query(&connection, request)
                    .await
                    .map_err(|_| "request_unconfirmed");
                endpoint.close().await;
                if response.is_err() {
                    self.routes.lock().await.remove(&peer);
                }
                // A lost reply might follow a mutation: never replay it.
                return response;
            }
            endpoint.close().await;
        }

        let mut connections = JoinSet::new();
        for local in addresses.into_iter().take(8) {
            let directory = directory.clone();
            connections.spawn(async move {
                let (endpoint, trust) = LanPairingEndpoint::bind_persistent(&directory, local)
                    .await
                    .map_err(|_| "lan_unavailable")?;
                match resolve_paired(&endpoint, Arc::new(trust), peer, &[local.ip()]).await {
                    Ok((connection, remote)) => Ok((endpoint, connection, (local, remote))),
                    Err(_) => {
                        endpoint.close().await;
                        Err("peer_unavailable")
                    }
                }
            });
        }

        while let Some(result) = connections.join_next().await {
            if let Ok(Ok((endpoint, connection, route))) = result {
                connections.abort_all();
                let response = query(&connection, request)
                    .await
                    .map_err(|_| "request_unconfirmed");
                endpoint.close().await;
                if response.is_ok() {
                    let mut routes = self.routes.lock().await;
                    if routes.len() >= 64 {
                        routes.clear();
                    }
                    routes.insert(peer, route);
                }
                return response;
            }
        }
        Err("peer_unavailable")
    }
}
