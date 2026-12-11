use std::{
    collections::BTreeMap,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use iroh::PublicKey;
use tokio::{sync::Mutex, task::JoinSet};

use crate::{
    agent_lan_discovery::resolve_paired,
    agent_lan_pairing::{
        LanPairingEndpoint, VerifiedPeer, open_device_trust, require_private_address,
    },
    agent_lan_query::{QueryReply, RemoteQuery, RemoteQueryError, query},
};

type Route = (SocketAddr, SocketAddr);
type 连接范围 = (PathBuf, PublicKey);
const 最大缓存设备数: usize = 64;

struct 已认证连接 {
    端点: LanPairingEndpoint,
    对端: VerifiedPeer,
}

impl 已认证连接 {
    fn 断开(&self) {
        self.对端.connection.close(0_u8.into(), b"query closed");
    }
}

#[derive(Clone)]
struct 设备路径 {
    地址: Route,
    长连接: Option<Arc<已认证连接>>,
}

#[derive(Default)]
pub struct LanClient {
    routes: Mutex<BTreeMap<连接范围, 设备路径>>,
}

impl LanClient {
    /// Recheck local trust before each dispatch, including on an authenticated connection.
    pub async fn query(
        &self,
        directory: &Path,
        device_id: &str,
        request: &RemoteQuery,
    ) -> Result<QueryReply, &'static str> {
        let peer: PublicKey = device_id.parse().map_err(|_| "invalid_device")?;
        let 范围 = (directory.to_owned(), peer);
        let directory = 范围.0.clone();
        let 读取本机 = tokio::task::spawn_blocking(move || {
            let trust = open_device_trust(&directory).map_err(|_| "trust_unavailable")?;
            if !trust
                .is_paired(peer.as_bytes())
                .map_err(|_| "trust_unavailable")?
            {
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
            Ok((trust, addresses))
        })
        .await
        .map_err(|_| "lan_unavailable")?;
        let (本机信任, addresses) = match 读取本机 {
            Ok(结果) => 结果,
            Err(故障) => {
                if let Some(连接) = self
                    .routes
                    .lock()
                    .await
                    .remove(&范围)
                    .and_then(|状态| 状态.长连接)
                {
                    连接.断开();
                }
                return Err(故障);
            }
        };

        let cached = self.routes.lock().await.get(&范围).cloned();
        if let Some(缓存) = cached {
            let (local, remote) = 缓存.地址;
            if let Some(连接) = 缓存.长连接 {
                if addresses.contains(&local)
                    && 本机信任.belongs_to(连接.端点.id().as_bytes())
                    && 连接.对端.connection.close_reason().is_none()
                {
                    return self.通过缓存连接请求(&范围, &连接, request).await;
                }
                连接.断开();
                self.移除连接(&范围, &连接).await;
            }
            if addresses.contains(&local)
                && let Ok((endpoint, trust)) =
                    LanPairingEndpoint::bind_persistent(&范围.0, local).await
            {
                if let Ok(Ok(connection)) = tokio::time::timeout(
                    Duration::from_secs(3),
                    endpoint.connect_trusted(Arc::new(trust), peer, remote),
                )
                .await
                {
                    return self
                        .通过新连接请求(
                            &范围,
                            (local, remote),
                            endpoint,
                            connection,
                            request,
                        )
                        .await;
                }
                endpoint.close().await;
            }
        }

        let mut connections = JoinSet::new();
        for local in addresses.into_iter().take(8) {
            let directory = 范围.0.clone();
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
                return self
                    .通过新连接请求(&范围, route, endpoint, connection, request)
                    .await;
            }
        }
        Err("peer_unavailable")
    }

    async fn 通过新连接请求(
        &self,
        范围: &连接范围,
        地址: Route,
        端点: LanPairingEndpoint,
        对端: VerifiedPeer,
        请求: &RemoteQuery,
    ) -> Result<QueryReply, &'static str> {
        let 可复用 = 对端.支持复用();
        let 连接 = Arc::new(已认证连接 { 端点, 对端 });
        {
            let mut 缓存 = self.routes.lock().await;
            if 缓存.len() >= 最大缓存设备数 {
                缓存.retain(|_, 路径| {
                    路径
                        .长连接
                        .as_ref()
                        .is_some_and(|连接| 连接.对端.connection.close_reason().is_none())
                });
            }
            if 缓存.len() < 最大缓存设备数 || 缓存.contains_key(范围) {
                缓存.insert(
                    范围.clone(),
                    设备路径 {
                        地址,
                        长连接: 可复用.then(|| 连接.clone()),
                    },
                );
            }
        }
        let 响应 = self.通过缓存连接请求(范围, &连接, 请求).await;
        if !可复用 {
            连接.端点.clone().close().await;
        }
        响应
    }

    async fn 通过缓存连接请求(
        &self,
        范围: &连接范围,
        连接: &Arc<已认证连接>,
        请求: &RemoteQuery,
    ) -> Result<QueryReply, &'static str> {
        match query(&连接.对端, 请求).await {
            Ok(响应) => Ok(响应),
            Err(RemoteQueryError::InvalidLocalRequest) => Err("invalid_request"),
            Err(_) => {
                // An unconfirmed request is never replayed. A stream can fail while the
                // other requests and their replies on this connection are still healthy.
                if 连接.对端.connection.close_reason().is_some() {
                    self.移除连接(范围, 连接).await;
                }
                Err("request_unconfirmed")
            }
        }
    }

    async fn 移除连接(&self, 范围: &连接范围, 对应: &Arc<已认证连接>) {
        let mut 缓存 = self.routes.lock().await;
        if let Some(路径) = 缓存.get_mut(范围)
            && 路径
                .长连接
                .as_ref()
                .is_some_and(|连接| Arc::ptr_eq(连接, 对应))
        {
            路径.长连接 = None;
        }
    }
}

#[cfg(test)]
mod 测试 {
    use super::*;
    use crate::{
        agent_lan_query::{RemoteProject, serve_until},
        agent_pairing::{Decision, PairingCoordinator},
    };

    fn 临时编号() -> uuid::Uuid {
        let mut 字节 = [0; 16];
        getrandom::fill(&mut 字节).unwrap();
        uuid::Uuid::from_bytes(字节)
    }

    #[tokio::test]
    async fn 同一连接处理多个请求且重新核对会话读取授权() {
        let 根 = std::env::temp_dir().join(format!("twinny-lan-reuse-{}", 临时编号()));
        std::fs::create_dir(&根).unwrap();
        let 发起目录 = 根.join("client");
        let 接收目录 = 根.join("server");
        #[cfg(unix)]
        for 目录 in [&发起目录, &接收目录] {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new().mode(0o700).create(目录).unwrap();
        }
        let 本地 = "127.0.0.1:0".parse().unwrap();
        let (发起, 发起信任) = LanPairingEndpoint::bind_persistent(&发起目录, 本地)
            .await
            .unwrap();
        let (接收, 接收信任) = LanPairingEndpoint::bind_persistent(&接收目录, 本地)
            .await
            .unwrap();
        let (发起信任, 接收信任) = (Arc::new(发起信任), Arc::new(接收信任));
        let 对端地址 = 接收.bound_addresses()[0];
        let (外发, 入站) = tokio::join!(发起.connect(接收.id(), 对端地址), 接收.accept());
        let (mut 外发状态, mut 入站状态) =
            (PairingCoordinator::default(), PairingCoordinator::default());
        let (外发, 入站) = tokio::join!(
            外发.unwrap().complete(
                &mut 外发状态,
                发起信任.clone(),
                "server".into(),
                |_| async { Decision::Accept }
            ),
            入站.unwrap().complete(
                &mut 入站状态,
                接收信任.clone(),
                "client".into(),
                |_| async { Decision::Accept }
            ),
        );
        外发.unwrap();
        入站.unwrap();

        // Old one-shot receivers must still negotiate the original protocol.
        let (旧连接, 旧服务) = tokio::join!(
            发起.connect_trusted(发起信任.clone(), 接收.id(), 对端地址),
            接收.accept_device(接收信任.clone()),
        );
        let 旧连接 = 旧连接.unwrap();
        assert!(!旧连接.支持复用());
        drop(旧连接);
        drop(旧服务.unwrap());

        let 远端设备 = 接收.id();
        let 本机绑定 = 发起.bound_addresses()[0];
        let 本机标识 = *发起.id().as_bytes();
        let 项目 = Arc::new(
            RemoteProject::open(
                "demo".into(),
                &发起目录,
                &接收目录,
                &std::env::current_exe().unwrap(),
                Default::default(),
            )
            .unwrap(),
        );
        接收信任.set_session_read(&本机标识, "demo", true).unwrap();
        let (停收, 通知) = tokio::sync::oneshot::channel();
        let 接收端 = 接收.clone();
        let 服务信任 = 接收信任.clone();
        let 服务 = tokio::spawn(async move {
            serve_until(&接收端, 服务信任, 项目, async {
                let _ = 通知.await;
            })
            .await
        });
        let 对端 = 发起
            .connect_trusted(发起信任, 远端设备, 对端地址)
            .await
            .unwrap();
        assert!(对端.支持复用());
        let 客户端 = LanClient::default();
        let 范围 = (发起目录, 远端设备);
        let 请求 = RemoteQuery::Projects;
        assert!(matches!(
            客户端
                .通过新连接请求(&范围, (本机绑定, 对端地址), 发起, 对端, &请求)
                .await
                .unwrap(),
            QueryReply::Completed(_)
        ));
        let 连接 = 客户端
            .routes
            .lock()
            .await
            .get(&范围)
            .unwrap()
            .长连接
            .clone()
            .unwrap();
        let (mut 慢流, _慢回复) = 连接.对端.connection.open_bi().await.unwrap();
        慢流.write_all(b"{").await.unwrap();
        assert_eq!(
            客户端
                .通过缓存连接请求(
                    &范围,
                    &连接,
                    &RemoteQuery::Sessions {
                        project: String::new(),
                        cursor: None,
                    }
                )
                .await
                .unwrap_err(),
            "invalid_request"
        );
        let 并发响应 = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(
                客户端.通过缓存连接请求(&范围, &连接, &请求),
                客户端.通过缓存连接请求(&范围, &连接, &请求),
            )
        })
        .await
        .unwrap();
        assert!(matches!(
            并发响应,
            (Ok(QueryReply::Completed(_)), Ok(QueryReply::Completed(_)))
        ));
        慢流.reset(0_u8.into()).unwrap();
        // 模拟桌面会话列表两次刷新之间的空闲期。
        tokio::time::sleep(Duration::from_secs(12)).await;
        接收信任.set_session_read(&本机标识, "demo", false).unwrap();
        assert_eq!(
            客户端.通过缓存连接请求(&范围, &连接, &请求).await.unwrap(),
            QueryReply::AccessDenied
        );
        接收信任.set_session_read(&本机标识, "demo", true).unwrap();
        assert!(matches!(
            客户端.通过缓存连接请求(&范围, &连接, &请求).await.unwrap(),
            QueryReply::Completed(_)
        ));
        连接.断开();
        assert_eq!(
            客户端
                .通过缓存连接请求(&范围, &连接, &请求)
                .await
                .unwrap_err(),
            "request_unconfirmed"
        );
        assert!(
            客户端
                .routes
                .lock()
                .await
                .get(&范围)
                .unwrap()
                .长连接
                .is_none()
        );
        停收.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), 服务)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        接收.close().await;
        drop(连接);
        std::fs::remove_dir_all(根).unwrap();
    }
}
