//! 经配对认证的远程会话操作。执行范围来自接收端登记。

use std::{
    collections::BTreeSet,
    error::Error,
    future::Future,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use same_file::Handle;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    agent_creation_receipts::{创建回执库, 创建预留},
    agent_lan_pairing::{LanPairingEndpoint, LanPairingError, VerifiedPeer},
    agent_lan_turn::{
        任务历史页, 任务摘要状态, 任务页大小, 合法轮次, 操作身份, 运行宿主
    },
    agent_link::{
        Codex运行组合, 会话摘要, 本机查询, 联络错误, 规范会话标识, 项目范围
    },
    agent_trust::{DeviceCapability, DeviceTrustStore},
};

const REQUEST_BYTES: usize = 16 * 1024;
const RESPONSE_BYTES: usize = 4 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const REMOTE_TIMEOUT: Duration = Duration::from_secs(24);
const MAX_ACTIVE_REQUESTS: usize = 4;
const 最大并发连接: usize = 16;
// 保留跨越桌面发现和会话轮询间隔的连接，单个请求帧仍有独立超时。
const 复用连接空闲上限: Duration = Duration::from_secs(20);
const REQUEST_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);
// 供应商与模型字符串的 JSON 转义也需计入响应上限。
const 会话页大小: usize = 3;

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RemoteQuery {
    Projects,
    Sessions {
        project: String,
        cursor: Option<String>,
    },
    Session {
        project: String,
        session_id: String,
    },
    Goal {
        project: String,
        session_id: String,
    },
    Create {
        project: String,
        request_id: String,
        name: String,
    },
    Run {
        project: String,
        session_id: String,
        request_id: String,
        text: String,
    },
    Queue {
        project: String,
        session_id: String,
        request_id: String,
        text: String,
    },
    CancelQueued {
        project: String,
        session_id: String,
        request_id: String,
    },
    Task {
        project: String,
        session_id: String,
        request_id: String,
    },
    Tasks {
        project: String,
        session_id: String,
        cursor: Option<String>,
    },
    Result {
        project: String,
        session_id: String,
        request_id: String,
        offset: u64,
    },
    Activity {
        project: String,
        session_id: String,
        request_id: String,
        after: u64,
    },
    Steer {
        project: String,
        session_id: String,
        request_id: String,
        turn_id: String,
        text: String,
    },
    Cancel {
        project: String,
        session_id: String,
        request_id: String,
        turn_id: String,
    },
}

impl RemoteQuery {
    fn target(&self) -> Option<(&str, Option<&str>)> {
        Some(match self {
            Self::Projects => return None,
            Self::Sessions { project, cursor } => (project, cursor.as_deref()),
            Self::Session {
                project,
                session_id,
            }
            | Self::Goal {
                project,
                session_id,
            }
            | Self::Tasks {
                project,
                session_id,
                ..
            } => (project, Some(session_id)),
            Self::Create {
                project,
                request_id,
                ..
            } => (project, Some(request_id)),
            Self::Run {
                project,
                request_id,
                ..
            }
            | Self::Queue {
                project,
                request_id,
                ..
            }
            | Self::CancelQueued {
                project,
                request_id,
                ..
            }
            | Self::Task {
                project,
                request_id,
                ..
            }
            | Self::Result {
                project,
                request_id,
                ..
            }
            | Self::Activity {
                project,
                request_id,
                ..
            }
            | Self::Steer {
                project,
                request_id,
                ..
            }
            | Self::Cancel {
                project,
                request_id,
                ..
            } => (project, Some(request_id)),
        })
    }

    fn task_session(&self) -> Option<&str> {
        match self {
            Self::Run { session_id, .. }
            | Self::Queue { session_id, .. }
            | Self::CancelQueued { session_id, .. }
            | Self::Task { session_id, .. }
            | Self::Result { session_id, .. }
            | Self::Activity { session_id, .. }
            | Self::Steer { session_id, .. }
            | Self::Cancel { session_id, .. } => Some(session_id),
            _ => None,
        }
    }

    fn 合法参数(&self) -> bool {
        match self {
            Self::Create { name, .. } => 合法会话名(name),
            Self::Run { text, .. } | Self::Queue { text, .. } => 合法任务文本(text),
            Self::Steer { turn_id, text, .. } => 合法轮次(turn_id) && 合法任务文本(text),
            Self::Cancel { turn_id, .. } => 合法轮次(turn_id),
            Self::Tasks { cursor, .. } => cursor
                .as_deref()
                .is_none_or(|标识| 规范会话标识(标识).is_ok()),
            _ => true,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct 项目会话页 {
    project: String,
    sessions: Vec<会话摘要>,
    next_cursor: Option<String>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", content = "result", rename_all = "camelCase")]
pub enum QueryReply {
    Completed(Value),
    AccessDenied,
    RuntimeUnavailable,
    RuntimeUnsupported,
    TimedOut,
    OutcomeUnknown,
    RequestConflict,
    CapacityExceeded,
    ResultUnavailable,
    InvalidResultOffset,
}

#[derive(Debug, thiserror::Error)]
pub enum RemoteQueryError {
    #[error("the receiver's project or session registration is invalid")]
    InvalidRegistration,
    #[error("invalid local query")]
    本地请求无效,
    #[error("invalid remote query frame")]
    InvalidRequest,
    #[error("the peer did not answer in time")]
    TimedOut,
    #[error("remote query transport failed")]
    Transport(#[source] Box<dyn Error + Send + Sync>),
    #[error("a local query worker terminated unexpectedly")]
    WorkerFailed,
    #[error("the local query service did not drain before shutdown")]
    DrainTimedOut,
}

/// Keeps the receiving endpoint active until the local host requests shutdown.
/// Each request checks current trust; newer peers can share one authenticated connection.
pub async fn serve_until(
    endpoint: &LanPairingEndpoint,
    trust: Arc<DeviceTrustStore>,
    project: Arc<RemoteProject>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), RemoteQueryError> {
    endpoint.开放复用查询();
    let (停收通知, _) = tokio::sync::watch::channel(false);
    let 运行名额 = Arc::new(tokio::sync::Semaphore::new(MAX_ACTIVE_REQUESTS));
    let 宿主 = project.运行宿主.as_ref();
    let 队列 = async {
        if let Some(宿主) = 宿主.filter(|_| project.支持持久排队()) {
            宿主.驱动队列(&project, &trust).await;
        }
    };
    let 驱动队列 = project.支持持久排队();
    let mut workers = tokio::task::JoinSet::new();
    tokio::pin!(队列);
    tokio::pin!(shutdown);
    let _停机 = 宿主.map(|宿主| 停机守卫(宿主));
    let acceptance = loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break Ok(()),
            _ = &mut 队列, if 驱动队列 => return Err(RemoteQueryError::WorkerFailed),
            finished = workers.join_next(), if !workers.is_empty() => {
                if finished.is_some_and(|task| task.is_err()) {
                    break Err(RemoteQueryError::WorkerFailed);
                }
            }
            incoming = endpoint.next_incoming(), if workers.len() < 最大并发连接 => {
                let incoming = match incoming {
                    Ok(incoming) => incoming,
                    Err(LanPairingError::Closed) => break Ok(()),
                    Err(error) => break Err(RemoteQueryError::transport(error)),
                };
                let local = endpoint.id();
                let trust = trust.clone();
                let project = project.clone();
                let 运行名额 = 运行名额.clone();
                let mut 停收 = 停收通知.subscribe();
                workers.spawn(async move {
                    // Authentication, closed connections, and malformed requests are scoped
                    // to this connection. They cannot stop the listener.
                    if let Ok(peer) = LanPairingEndpoint::accept_query_peer(local, incoming, trust).await {
                        let 可复用 = peer.支持复用();
                        let 对端 = Arc::new(peer);
                        let mut 请求组 = tokio::task::JoinSet::new();
                        loop {
                            let 流 = tokio::select! {
                                biased;
                                _ = 停收.wait_for(|状态| *状态) => break,
                                _ = 请求组.join_next(), if !请求组.is_empty() => continue,
                                流 = RemoteProject::接收请求流(&对端), if 请求组.len() < MAX_ACTIVE_REQUESTS => 流,
                            };
                            let Ok((发送, 接收)) = 流 else { break };
                            let 名额 = tokio::select! {
                                biased;
                                _ = 停收.wait_for(|状态| *状态) => break,
                                名额 = tokio::time::timeout(IO_TIMEOUT, 运行名额.clone().acquire_owned()) => 名额,
                            };
                            let Ok(Ok(名额)) = 名额 else { break };
                            let 对端 = 对端.clone();
                            let 项目 = project.clone();
                            请求组.spawn(async move {
                                let _名额 = 名额;
                                if let Ok(请求) = RemoteProject::读取请求(接收).await {
                                    let _ = 项目.处理请求(&对端, 发送, 请求).await;
                                }
                            });
                            if !可复用 {
                                break;
                            }
                        }
                        while 请求组.join_next().await.is_some() {}
                    }
                });
            }
        }
    };

    let _ = 停收通知.send(true);
    if let Some(宿主) = 宿主 {
        宿主.停止接单();
    }
    let drained = tokio::time::timeout(REQUEST_DRAIN_TIMEOUT, async {
        let 连接收尾 = async {
            let mut 连接均正常结束 = true;
            while let Some(result) = workers.join_next().await {
                连接均正常结束 &= result.is_ok();
            }
            连接均正常结束
        };
        let 宿主收尾 = async {
            队列.await;
            if let Some(宿主) = 宿主 {
                宿主.等待活动任务().await;
            }
        };
        let (连接均正常结束, ()) = tokio::join!(连接收尾, 宿主收尾);
        连接均正常结束
    })
    .await;
    match drained {
        Ok(true) => acceptance,
        Ok(false) => Err(RemoteQueryError::WorkerFailed),
        Err(_) => {
            workers.shutdown().await;
            Err(RemoteQueryError::DrainTimedOut)
        }
    }
}

struct 停机守卫<'a>(&'a 运行宿主);

impl Drop for 停机守卫<'_> {
    fn drop(&mut self) {
        self.0.停止接单();
    }
}

impl RemoteQueryError {
    fn transport(error: impl Error + Send + Sync + 'static) -> Self {
        Self::Transport(Box::new(error))
    }
}

/// Opened on the receiving host. A remote message cannot change its runtime,
/// configuration directory, or set of approved sessions.
pub struct RemoteProject {
    project: String,
    pub(crate) scope: 项目范围,
    directories: Arc<(Handle, Handle)>,
    pub(crate) 目录指纹: Option<[u8; 32]>,
    pub(crate) program: PathBuf,
    sessions: BTreeSet<String>,
    创建回执: Option<Arc<创建回执库>>,
    pub(crate) 运行组合: Option<Codex运行组合>,
    运行宿主: Option<Arc<运行宿主>>,
}

impl RemoteProject {
    pub fn 支持持久排队(&self) -> bool {
        self.运行宿主.is_some() && self.目录指纹.is_some()
    }

    pub fn open(
        project: String,
        workspace: &Path,
        profile: &Path,
        program: &Path,
        sessions: BTreeSet<String>,
    ) -> Result<Self, RemoteQueryError> {
        if !合法项目标识(&project)
            || sessions.len() > 256
            || !program.is_absolute()
            || !program.is_file()
        {
            return Err(RemoteQueryError::InvalidRegistration);
        }
        let sessions = sessions
            .into_iter()
            .map(|id| 规范会话标识(&id).map_err(|_| RemoteQueryError::InvalidRegistration))
            .collect::<Result<BTreeSet<_>, _>>()?;
        let scope = 项目范围::打开(workspace, profile)
            .map_err(|_| RemoteQueryError::InvalidRegistration)?;
        let workspace = Handle::from_path(&scope.工作目录)
            .map_err(|_| RemoteQueryError::InvalidRegistration)?;
        let profile =
            Handle::from_path(&scope.配置域).map_err(|_| RemoteQueryError::InvalidRegistration)?;
        let 目录指纹 = 计算目录指纹(&workspace, &profile).ok();
        let program = program
            .canonicalize()
            .map_err(|_| RemoteQueryError::InvalidRegistration)?;
        Ok(Self {
            project,
            scope,
            directories: Arc::new((workspace, profile)),
            目录指纹,
            program,
            sessions,
            创建回执: None,
            运行组合: None,
            运行宿主: None,
        })
    }

    pub fn enable_creation(
        &mut self,
        device_directory: &Path,
        local: &[u8; 32],
        运行组合: Option<Codex运行组合>,
        启用运行: bool,
    ) -> io::Result<()> {
        if 启用运行 && 运行组合.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "remote tasks require a confirmed runtime selection",
            ));
        }
        let 范围 = serde_json::to_vec(&(
            local,
            &self.project,
            &self.scope.工作目录,
            &self.scope.配置域,
            &self.program,
        ))?;
        self.创建回执 = Some(Arc::new(创建回执库::打开(device_directory, &范围)?));
        if 启用运行 {
            self.运行宿主 = Some(Arc::new(运行宿主::打开(device_directory, &范围)?));
        }
        self.运行组合 = 运行组合;
        Ok(())
    }

    async fn directories_still_bound(&self) -> bool {
        let handles = self.directories.clone();
        let workspace = self.scope.工作目录.clone();
        let profile = self.scope.配置域.clone();
        tokio::task::spawn_blocking(move || {
            Handle::from_path(workspace).is_ok_and(|current| current == handles.0)
                && Handle::from_path(profile).is_ok_and(|current| current == handles.1)
        })
        .await
        .unwrap_or(false)
    }

    async fn dispatch(self: &Arc<Self>, peer: &VerifiedPeer, request: RemoteQuery) -> QueryReply {
        let Some((project, id)) = request.target() else {
            if !self.获准(peer, DeviceCapability::SessionsRead).await {
                return QueryReply::AccessDenied;
            }
            let can_create =
                self.创建回执.is_some() && self.获准(peer, DeviceCapability::AgentsSpawn).await;
            let can_run =
                self.运行宿主.is_some() && self.获准(peer, DeviceCapability::TasksRun).await;
            if !self.获准(peer, DeviceCapability::SessionsRead).await {
                return QueryReply::AccessDenied;
            }
            return QueryReply::Completed(serde_json::json!({
                "project": self.project, "canCreate": can_create, "canRun": can_run, "activityAvailable": can_run,
                "queueAvailable": can_run && self.支持持久排队(),
                "runtimeSelection": self.运行组合,
                "plannedExecutionPermission": can_run.then_some("workspaceWrite"),
                "executionOs": std::env::consts::OS,
            }));
        };
        if !合法项目标识(project) || project != self.project {
            return QueryReply::AccessDenied;
        }
        let Ok(id) = id.map(规范会话标识).transpose() else {
            return QueryReply::AccessDenied;
        };
        if !request.合法参数() {
            return QueryReply::AccessDenied;
        }
        if matches!(request, RemoteQuery::Sessions { .. }) {
            return self.列出项目会话(peer, id.as_deref()).await;
        }
        let Some(id) = id else {
            return QueryReply::AccessDenied;
        };
        if let RemoteQuery::Create { name, .. } = &request {
            return self.创建会话(peer, id, name).await;
        }
        if let RemoteQuery::Tasks { cursor, .. } = request {
            let Some(宿主) = &self.运行宿主 else {
                return QueryReply::AccessDenied;
            };
            if !self.获准(peer, DeviceCapability::TasksRun).await
                || !self.由该设备创建(peer, &id).await
            {
                return QueryReply::AccessDenied;
            }
            let Ok(游标) = cursor.as_deref().map(规范会话标识).transpose() else {
                return QueryReply::AccessDenied;
            };
            let 结果 = 宿主.历史(peer.device_id(), id, 游标).await;
            return if self.获准(peer, DeviceCapability::TasksRun).await {
                结果
            } else {
                QueryReply::AccessDenied
            };
        }
        if let Some(会话) = request.task_session() {
            let (Some(宿主), Ok(会话)) = (&self.运行宿主, 规范会话标识(会话))
            else {
                return QueryReply::AccessDenied;
            };
            if !self.获准(peer, DeviceCapability::TasksRun).await {
                return QueryReply::AccessDenied;
            }
            let 会话获准 = match request {
                RemoteQuery::Task { .. }
                | RemoteQuery::Result { .. }
                | RemoteQuery::Activity { .. } => true,
                RemoteQuery::CancelQueued { .. } => self.由该设备创建(peer, &会话).await,
                _ => self.由该设备按指定组合创建(peer.device_id(), &会话).await,
            };
            if !会话获准 {
                return QueryReply::AccessDenied;
            }
            let 身份 = 操作身份 {
                对端: peer.device_id(),
                会话,
                请求: id,
            };
            let 回执 = match request {
                RemoteQuery::Run { text, .. } => {
                    宿主.开始(self.clone(), peer.信任库(), 身份, text).await
                }
                RemoteQuery::Queue { text, .. } => 宿主.排队(self, 身份, text).await,
                RemoteQuery::CancelQueued { .. } => 宿主.撤回排队(身份).await,
                RemoteQuery::Task { .. } => 宿主.查询(身份).await,
                RemoteQuery::Result { offset, .. } => 宿主.结果(身份, offset).await,
                RemoteQuery::Activity { after, .. } => 宿主.activity(身份, after).await,
                RemoteQuery::Steer { turn_id, text, .. } => 宿主.插话(身份, turn_id, text).await,
                RemoteQuery::Cancel { turn_id, .. } => 宿主.取消(身份, turn_id).await,
                _ => unreachable!(),
            };
            return if self.获准(peer, DeviceCapability::TasksRun).await {
                回执
            } else {
                QueryReply::AccessDenied
            };
        }
        if !self.获准(peer, DeviceCapability::SessionsRead).await {
            return QueryReply::AccessDenied;
        }
        if !self.sessions.contains(&id) && !self.由该设备创建(peer, &id).await {
            return QueryReply::AccessDenied;
        }
        let operation = match &request {
            RemoteQuery::Session { .. } => 本机查询::Session { id: &id },
            RemoteQuery::Goal { .. } => 本机查询::Goal { id: &id },
            _ => unreachable!(),
        };
        let result = self.scope.查询(&self.program, operation).await;
        if !self.获准(peer, DeviceCapability::SessionsRead).await {
            return QueryReply::AccessDenied;
        }
        match result {
            Ok(metadata) => QueryReply::Completed(metadata),
            Err(联络错误::SessionUnavailable) => QueryReply::AccessDenied,
            Err(联络错误::运行时不支持此查询) => QueryReply::RuntimeUnsupported,
            Err(联络错误::TimedOut) => QueryReply::TimedOut,
            Err(_) => QueryReply::RuntimeUnavailable,
        }
    }

    async fn 列出项目会话(&self, 对端: &VerifiedPeer, 游标: Option<&str>) -> QueryReply {
        if !self.获准(对端, DeviceCapability::SessionsRead).await {
            return QueryReply::AccessDenied;
        }
        let mut 已授权 = self.sessions.clone();
        if let Some(回执库) = self.创建回执.clone() {
            let 设备 = 对端.device_id();
            let Ok(Ok(持久会话)) =
                tokio::task::spawn_blocking(move || 回执库.对端已建会话(设备)).await
            else {
                return QueryReply::RuntimeUnavailable;
            };
            for 标识 in 持久会话 {
                let Ok(标识) = 规范会话标识(&标识) else {
                    return QueryReply::RuntimeUnavailable;
                };
                已授权.insert(标识);
            }
        }
        let (本页, 下页) = 划分会话页(已授权, 游标);
        let 会话 = self.scope.查询登记会话(&self.program, &本页).await;
        if !self.获准(对端, DeviceCapability::SessionsRead).await {
            return QueryReply::AccessDenied;
        }
        match 会话 {
            Ok(sessions) => match serde_json::to_value(项目会话页 {
                project: self.project.clone(),
                sessions,
                next_cursor: 下页,
            }) {
                Ok(结果) => QueryReply::Completed(结果),
                Err(_) => QueryReply::RuntimeUnavailable,
            },
            Err(联络错误::运行时不支持此查询) => QueryReply::RuntimeUnsupported,
            Err(联络错误::TimedOut) => QueryReply::TimedOut,
            Err(_) => QueryReply::RuntimeUnavailable,
        }
    }

    async fn 获准(&self, peer: &VerifiedPeer, 操作: DeviceCapability) -> bool {
        peer.allows(self.project.clone(), 操作)
            .await
            .unwrap_or(false)
            && self.directories_still_bound().await
    }

    pub(crate) async fn 任务仍获准(
        &self,
        信任: &Arc<DeviceTrustStore>,
        对端: crate::agent_pairing::DeviceId,
    ) -> bool {
        let (信任, 项目) = (信任.clone(), self.project.clone());
        let 可执行 = tokio::task::spawn_blocking(move || {
            信任.allows(&对端, &项目, DeviceCapability::TasksRun)
        })
        .await
        .is_ok_and(|结果| 结果.unwrap_or(false));
        可执行 && self.directories_still_bound().await
    }

    pub(crate) async fn 由该设备按指定组合创建(
        &self,
        对端: crate::agent_pairing::DeviceId,
        会话: &str,
    ) -> bool {
        let (Some(回执库), Some(运行组合)) = (self.创建回执.clone(), self.运行组合.clone())
        else {
            return false;
        };
        let 会话 = 会话.to_owned();
        tokio::task::spawn_blocking(move || 回执库.包含指定会话(对端, &会话, &运行组合))
            .await
            .is_ok_and(|结果| 结果.unwrap_or(false))
    }

    async fn 由该设备创建(&self, peer: &VerifiedPeer, 会话: &str) -> bool {
        let Some(回执库) = self.创建回执.clone() else {
            return false;
        };
        let (对端, 会话) = (peer.device_id(), 会话.to_owned());
        tokio::task::spawn_blocking(move || 回执库.包含会话(对端, &会话))
            .await
            .is_ok_and(|结果| 结果.unwrap_or(false))
    }

    async fn 创建会话(&self, peer: &VerifiedPeer, 请求: String, 名称: &str) -> QueryReply {
        let Some(回执库) = self.创建回执.clone() else {
            return QueryReply::AccessDenied;
        };
        if !合法会话名(名称) || !self.获准(peer, DeviceCapability::AgentsSpawn).await {
            return QueryReply::AccessDenied;
        }
        let 对端 = peer.device_id();
        let 预留 = {
            let (回执库, 请求, 名称) = (回执库.clone(), 请求.clone(), 名称.to_owned());
            let 运行组合 = self.运行组合.clone();
            tokio::task::spawn_blocking(move || {
                回执库.预留(对端, &请求, &名称, 运行组合.as_ref())
            })
            .await
        };
        let 会话 = match 预留 {
            Ok(Ok(创建预留::已完成(会话))) => 会话,
            Ok(Ok(创建预留::冲突)) => return QueryReply::RequestConflict,
            Ok(Ok(创建预留::容量已满)) => return QueryReply::CapacityExceeded,
            Ok(Ok(创建预留::已预留)) => {
                if !self.获准(peer, DeviceCapability::AgentsSpawn).await {
                    return QueryReply::AccessDenied;
                }
                let Ok(会话) = self
                    .scope
                    .创建持久会话(&self.program, 名称, self.运行组合.as_ref())
                    .await
                else {
                    return QueryReply::OutcomeUnknown;
                };
                if !self.directories_still_bound().await {
                    return QueryReply::OutcomeUnknown;
                }
                let (请求副本, 会话副本) = (请求.clone(), 会话.clone());
                let 持久化 =
                    tokio::task::spawn_blocking(move || 回执库.完成(对端, &请求副本, &会话副本))
                        .await;
                if !matches!(持久化, Ok(Ok(()))) {
                    return QueryReply::OutcomeUnknown;
                }
                会话
            }
            _ => return QueryReply::OutcomeUnknown,
        };
        if !self.获准(peer, DeviceCapability::AgentsSpawn).await {
            return QueryReply::AccessDenied;
        }
        let mut 回执 = serde_json::json!({"requestId":请求,"sessionId":会话});
        if let Some(运行组合) = &self.运行组合 {
            回执["runtimeSelection"] = serde_json::json!(运行组合);
        }
        QueryReply::Completed(回执)
    }

    pub async fn serve_once(self: &Arc<Self>, peer: &VerifiedPeer) -> Result<(), RemoteQueryError> {
        let (发送, 接收) = Self::接收请求流(peer).await?;
        let 请求 = Self::读取请求(接收).await?;
        self.处理请求(peer, 发送, 请求).await
    }

    async fn 接收请求流(
        peer: &VerifiedPeer,
    ) -> Result<(iroh::endpoint::SendStream, iroh::endpoint::RecvStream), RemoteQueryError> {
        let 空闲上限 = if peer.支持复用() {
            复用连接空闲上限
        } else {
            IO_TIMEOUT
        };
        tokio::time::timeout(空闲上限, peer.connection.accept_bi())
            .await
            .map_err(|_| RemoteQueryError::TimedOut)?
            .map_err(RemoteQueryError::transport)
    }

    async fn 读取请求(
        mut 接收: iroh::endpoint::RecvStream,
    ) -> Result<RemoteQuery, RemoteQueryError> {
        tokio::time::timeout(IO_TIMEOUT, async {
            let 帧 = 接收
                .read_to_end(REQUEST_BYTES)
                .await
                .map_err(RemoteQueryError::transport)?;
            serde_json::from_slice(&帧).map_err(|_| RemoteQueryError::InvalidRequest)
        })
        .await
        .map_err(|_| RemoteQueryError::TimedOut)?
    }

    async fn 处理请求(
        self: &Arc<Self>,
        peer: &VerifiedPeer,
        mut send: iroh::endpoint::SendStream,
        request: RemoteQuery,
    ) -> Result<(), RemoteQueryError> {
        let reply = self.dispatch(peer, request).await;
        let payload = encode(&reply, RESPONSE_BYTES)?;
        tokio::time::timeout(IO_TIMEOUT, async {
            send.write_all(&payload)
                .await
                .map_err(RemoteQueryError::transport)?;
            send.finish().map_err(RemoteQueryError::transport)?;
            match send.stopped().await.map_err(RemoteQueryError::transport)? {
                None => Ok(()),
                Some(_) => Err(RemoteQueryError::transport(io::Error::other(
                    "peer stopped reading the reply",
                ))),
            }
        })
        .await
        .map_err(|_| RemoteQueryError::TimedOut)?
    }
}

fn 核对公布的任务权限(项目: &Value) -> bool {
    ["plannedExecutionPermission", "executionPermission"]
        .into_iter()
        .all(|字段| match 项目.get(字段) {
            None | Some(Value::Null) => true,
            Some(Value::String(权限)) => 权限 != "workspaceWrite" || 项目["canRun"] == true,
            _ => false,
        })
}

pub async fn query(
    peer: &VerifiedPeer,
    request: &RemoteQuery,
) -> Result<QueryReply, RemoteQueryError> {
    let target = request
        .target()
        .map(|(project, id)| {
            if !合法项目标识(project) {
                return Err(RemoteQueryError::本地请求无效);
            }
            let id = id
                .map(规范会话标识)
                .transpose()
                .map_err(|_| RemoteQueryError::本地请求无效)?;
            Ok((project, id))
        })
        .transpose()?;
    if !request.合法参数() {
        return Err(RemoteQueryError::本地请求无效);
    }
    let payload =
        encode(request, REQUEST_BYTES).map_err(|_| RemoteQueryError::本地请求无效)?;
    tokio::time::timeout(REMOTE_TIMEOUT, async {
        let (mut send, mut recv) = peer
            .connection
            .open_bi()
            .await
            .map_err(RemoteQueryError::transport)?;
        send.write_all(&payload)
            .await
            .map_err(RemoteQueryError::transport)?;
        send.finish().map_err(RemoteQueryError::transport)?;
        let response = recv
            .read_to_end(RESPONSE_BYTES)
            .await
            .map_err(RemoteQueryError::transport)?;
        let reply = serde_json::from_slice::<QueryReply>(&response)
            .map_err(|_| RemoteQueryError::InvalidRequest)?;
        if let QueryReply::Completed(result) = &reply {
            let Some((project, id)) = target else {
                return if result["project"].as_str().is_some_and(合法项目标识)
                    && result["canCreate"].is_boolean()
                    && result["canRun"].is_boolean()
                    && result.get("queueAvailable").is_none_or(Value::is_boolean)
                    && 核对公布的任务权限(result)
                {
                    Ok(reply)
                } else {
                    Err(RemoteQueryError::InvalidRequest)
                };
            };
            if matches!(request, RemoteQuery::Sessions { .. }) {
                return if 核对会话列表(result, project, id.as_deref()) {
                    Ok(reply)
                } else {
                    Err(RemoteQueryError::InvalidRequest)
                };
            }
            if let RemoteQuery::Tasks { cursor, .. } = request {
                let 游标 = cursor
                    .as_deref()
                    .map(规范会话标识)
                    .transpose()
                    .map_err(|_| RemoteQueryError::InvalidRequest)?;
                return if 核对任务历史(result, id.as_deref(), 游标.as_deref()) {
                    Ok(reply)
                } else {
                    Err(RemoteQueryError::InvalidRequest)
                };
            }
            let key = match request {
                RemoteQuery::Session { .. } => "id",
                RemoteQuery::Goal { .. } => "sessionId",
                _ => "requestId",
            };
            if id.is_none() || result[key].as_str() != id.as_deref() {
                return Err(RemoteQueryError::InvalidRequest);
            }
            if let Some(会话) = request.task_session()
                && result["sessionId"].as_str()
                    != Some(
                        规范会话标识(会话)
                            .map_err(|_| RemoteQueryError::InvalidRequest)?
                            .as_str(),
                    )
            {
                return Err(RemoteQueryError::InvalidRequest);
            }
            if matches!(request, RemoteQuery::Create { .. })
                && !result["sessionId"]
                    .as_str()
                    .is_some_and(|值| 规范会话标识(值).is_ok_and(|规范| 规范 == 值))
            {
                return Err(RemoteQueryError::InvalidRequest);
            }
            if let RemoteQuery::Result { offset, .. } = request
                && !核对结果页(&result["output"], *offset)
            {
                return Err(RemoteQueryError::InvalidRequest);
            }
            if let RemoteQuery::Activity { after, .. } = request
                && !crate::agent_lan_activity::valid_page(&result["activity"], *after)
            {
                return Err(RemoteQueryError::InvalidRequest);
            }
        }
        Ok(reply)
    })
    .await
    .map_err(|_| RemoteQueryError::TimedOut)?
}

fn 核对任务历史(结果: &Value, 会话: Option<&str>, 游标: Option<&str>) -> bool {
    let Ok(页) = 任务历史页::deserialize(结果) else {
        return false;
    };
    if Some(页.会话标识.as_str()) != 会话 || 页.任务.len() > 任务页大小 {
        return false;
    }
    let mut 标识 = BTreeSet::new();
    for 任务 in &页.任务 {
        if !规范会话标识(&任务.请求标识).is_ok_and(|标识| 标识 == 任务.请求标识)
            || 游标 == Some(任务.请求标识.as_str())
            || !标识.insert(任务.请求标识.as_str())
            || 任务.轮次标识.as_deref().is_some_and(|轮次| !合法轮次(轮次))
            || (任务.状态 == 任务摘要状态::Running && 任务.轮次标识.is_none())
            || (matches!(任务.状态, 任务摘要状态::已排队 | 任务摘要状态::已撤回)
                && 任务.轮次标识.is_some())
            || (任务.结果可用 && 任务.轮次标识.is_none())
            || (任务.状态 != 任务摘要状态::Completed && (任务.结果可用 || 任务.轮次状态.is_some()))
        {
            return false;
        }
    }
    页.下页游标.as_ref().is_none_or(|下页| {
        页.任务.len() == 任务页大小 && 页.任务.last().is_some_and(|项| &项.请求标识 == 下页)
    })
}

fn 划分会话页(
    已授权: BTreeSet<String>, 游标: Option<&str>
) -> (Vec<String>, Option<String>) {
    let mut 后续 = 已授权
        .into_iter()
        .filter(|标识| 游标.is_none_or(|游标| 标识.as_str() > 游标));
    let 本页 = 后续.by_ref().take(会话页大小).collect::<Vec<_>>();
    let 下页 = 后续.next().and_then(|_| 本页.last().cloned());
    (本页, 下页)
}

fn 核对会话列表(结果: &Value, 项目: &str, 游标: Option<&str>) -> bool {
    let Ok(页) = 项目会话页::deserialize(结果) else {
        return false;
    };
    if 页.project != 项目 || 页.sessions.len() > 会话页大小 {
        return false;
    }
    let mut 最后标识 = 游标;
    for 会话 in &页.sessions {
        if !规范会话标识(&会话.id).is_ok_and(|标识| 标识 == 会话.id)
            || 最后标识.is_some_and(|前项| 会话.id.as_str() <= 前项)
        {
            return false;
        }
        最后标识 = Some(&会话.id);
    }
    页.next_cursor.as_deref().is_none_or(|后续| {
        规范会话标识(后续).is_ok_and(|标识| 标识 == 后续)
            && 游标.is_none_or(|游标| 后续 > 游标)
            && 最后标识.is_none_or(|前项| 后续 >= 前项)
    })
}

fn encode(value: &impl Serialize, limit: usize) -> Result<Vec<u8>, RemoteQueryError> {
    let bytes = serde_json::to_vec(value).map_err(|_| RemoteQueryError::InvalidRequest)?;
    if bytes.len() > limit {
        return Err(RemoteQueryError::InvalidRequest);
    }
    Ok(bytes)
}

fn 核对结果页(页: &Value, 偏移: u64) -> bool {
    let (Some(正文), Some(总长)) = (页["text"].as_str(), 页["totalBytes"].as_u64()) else {
        return false;
    };
    let Some(结束) = 偏移.checked_add(正文.len() as u64) else {
        return false;
    };
    页["offset"].as_u64() == Some(偏移)
        && 结束 <= 总长
        && if 结束 == 总长 {
            页.get("nextOffset").is_some_and(Value::is_null)
        } else {
            结束 > 偏移 && 页["nextOffset"].as_u64() == Some(结束)
        }
}

fn 合法项目标识(内容: &str) -> bool {
    !内容.is_empty()
        && 内容.len() <= 128
        && 内容
            .bytes()
            .all(|字符| 字符.is_ascii_alphanumeric() || b"-_".contains(&字符))
}

fn 合法会话名(名称: &str) -> bool {
    !名称.trim().is_empty() && 名称.len() <= 128 && !名称.chars().any(char::is_control)
}

fn 合法任务文本(文本: &str) -> bool {
    !文本.trim().is_empty() && 文本.len() <= 4096 && !文本.contains('\0')
}

fn 计算目录指纹(工作区: &Handle, 配置域: &Handle) -> io::Result<[u8; 32]> {
    let mut 指纹 = Sha256::new();
    for 目录 in [工作区, 配置域] {
        #[cfg(unix)]
        {
            指纹.update(目录.dev().to_le_bytes());
            指纹.update(目录.ino().to_le_bytes());
        }
        #[cfg(windows)]
        {
            let (卷, 标识) = twinny_win_process::文件身份(目录.as_file())?;
            指纹.update(卷.to_le_bytes());
            指纹.update(标识);
        }
        let 创建时间 = 目录
            .as_file()
            .metadata()?
            .created()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?;
        指纹.update(创建时间.as_nanos().to_le_bytes());
    }
    Ok(指纹.finalize().into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn 未识别的预设权限不使项目目录不可用() {
        assert!(核对公布的任务权限(
            &serde_json::json!({"canRun": true, "executionPermission": "futureMode"})
        ));
        assert!(核对公布的任务权限(
            &serde_json::json!({"canRun": true, "executionPermission": "workspaceWrite"})
        ));
        assert!(核对公布的任务权限(
            &serde_json::json!({"canRun": true, "plannedExecutionPermission": "workspaceWrite"})
        ));
        assert!(核对公布的任务权限(
            &serde_json::json!({"canRun": false})
        ));
        assert!(!核对公布的任务权限(
            &serde_json::json!({"canRun": false, "executionPermission": "workspaceWrite"})
        ));
        assert!(!核对公布的任务权限(
            &serde_json::json!({"canRun": true, "executionPermission": true})
        ));
        assert!(!核对公布的任务权限(
            &serde_json::json!({"canRun": false, "plannedExecutionPermission": "workspaceWrite"})
        ));
    }

    use super::*;

    #[tokio::test]
    async fn 更换运行组合后原设备仍可撤回尚未派发的任务() {
        use crate::{
            agent_lan_pairing::IncomingDevice,
            agent_pairing::{Decision, PairingCoordinator},
        };
        use std::fs;

        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 根 = std::env::temp_dir().join(format!("twinny-撤回-{}", uuid::Uuid::from_bytes(随机)));
        let 工作区 = 根.join("项目");
        let 配置域 = 根.join("配置");
        let 发起目录 = 根.join("客户端");
        let 接收目录 = 根.join("接收端");
        fs::create_dir_all(&工作区).unwrap();
        fs::create_dir(&配置域).unwrap();
        #[cfg(unix)]
        for 目录 in [&发起目录, &接收目录] {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(目录).unwrap();
        }
        let 本地地址 = "127.0.0.1:0".parse().unwrap();
        let (发起, 发起信任) = LanPairingEndpoint::bind_persistent(&发起目录, 本地地址)
            .await
            .unwrap();
        let (接收, 接收信任) = LanPairingEndpoint::bind_persistent(&接收目录, 本地地址)
            .await
            .unwrap();
        let (发起信任, 接收信任) = (Arc::new(发起信任), Arc::new(接收信任));
        let 接收地址 = 接收.bound_addresses()[0];
        let (外发, 入站) = tokio::join!(发起.connect(接收.id(), 接收地址), 接收.accept());
        let mut 发起状态 = PairingCoordinator::default();
        let mut 接收状态 = PairingCoordinator::default();
        let (外发确认, 入站确认) = tokio::join!(
            外发.unwrap().complete(
                &mut 发起状态,
                发起信任.clone(),
                "接收端".into(),
                |_| async { Decision::Accept }
            ),
            入站.unwrap().complete(
                &mut 接收状态,
                接收信任.clone(),
                "客户端".into(),
                |_| async { Decision::Accept }
            ),
        );
        外发确认.unwrap();
        入站确认.unwrap();
        let (客户端, 服务端) = tokio::join!(
            发起.connect_trusted(发起信任, 接收.id(), 接收地址),
            接收.accept_device(接收信任.clone()),
        );
        let 客户端 = 客户端.unwrap();
        let IncomingDevice::Verified(获准设备) = 服务端.unwrap() else {
            panic!("缺少认证设备");
        };
        let 权限 = |允许| {
            接收信任
                .set_project_capability(
                    &获准设备.device_id(),
                    "demo",
                    DeviceCapability::TasksRun,
                    允许,
                )
                .unwrap()
        };
        权限(true);
        let 打开宿主 = |模型| {
            let mut 项目 = RemoteProject::open(
                "demo".into(),
                &工作区,
                &配置域,
                &std::env::current_exe().unwrap(),
                BTreeSet::new(),
            )
            .unwrap();
            项目
                .enable_creation(
                    &接收目录,
                    接收.id().as_bytes(),
                    Some(Codex运行组合::新建("fixture", 模型, "xhigh").unwrap()),
                    true,
                )
                .unwrap();
            项目
        };
        let 会话 = "019c0000-0000-7000-8000-000000000011";
        let 排队编号 = "019c0000-0000-7000-8000-000000000012";
        let 创建编号 = "019c0000-0000-7000-8000-000000000013";
        let 第二会话 = "019c0000-0000-7000-8000-000000000014";
        let 第二创建编号 = "019c0000-0000-7000-8000-000000000015";
        let 项目 = Arc::new(打开宿主("old"));
        assert_eq!(
            项目.dispatch(&获准设备, RemoteQuery::Projects).await,
            QueryReply::AccessDenied,
        );
        接收信任
            .set_session_read(&获准设备.device_id(), "demo", true)
            .unwrap();
        let 宣告 = 项目.dispatch(&获准设备, RemoteQuery::Projects).await;
        assert!(matches!(宣告, QueryReply::Completed(值) if 值["queueAvailable"] == true));
        let 创建回执 = 项目.创建回执.as_ref().unwrap();
        for (编号, 会话编号) in [(创建编号, 会话), (第二创建编号, 第二会话)] {
            创建回执
                .预留(
                    获准设备.device_id(),
                    编号,
                    "持久会话",
                    项目.运行组合.as_ref(),
                )
                .unwrap();
            创建回执.完成(获准设备.device_id(), 编号, 会话编号).unwrap();
        }
        let 回执 = 项目
            .dispatch(
                &获准设备,
                RemoteQuery::Queue {
                    project: "demo".into(),
                    session_id: 会话.into(),
                    request_id: 排队编号.into(),
                    text: "等候派发".into(),
                },
            )
            .await;
        assert!(matches!(回执, QueryReply::Completed(值) if 值["task"]["state"] == "queued"));
        drop(项目);

        let mut 新组合项目 = 打开宿主("new");
        新组合项目.目录指纹 = None;
        let 新组合项目 = Arc::new(新组合项目);
        assert!(!新组合项目.支持持久排队());
        let 宣告 = 新组合项目.dispatch(&获准设备, RemoteQuery::Projects).await;
        assert!(
            matches!(宣告, QueryReply::Completed(值) if 值["queueAvailable"] == false && 值["canRun"] == true && 值["plannedExecutionPermission"] == "workspaceWrite" && 值.get("executionPermission").is_none())
        );
        let 撤回 = || RemoteQuery::CancelQueued {
            project: "demo".into(),
            session_id: 会话.into(),
            request_id: 排队编号.into(),
        };
        权限(false);
        let 宣告 = 新组合项目.dispatch(&获准设备, RemoteQuery::Projects).await;
        assert!(
            matches!(宣告, QueryReply::Completed(值) if 值["queueAvailable"] == false && 值["canRun"] == false && 值["plannedExecutionPermission"].is_null())
        );
        assert_eq!(
            新组合项目.dispatch(&获准设备, 撤回()).await,
            QueryReply::AccessDenied
        );
        权限(true);
        assert_eq!(
            新组合项目
                .dispatch(
                    &获准设备,
                    RemoteQuery::Run {
                        project: "demo".into(),
                        session_id: 会话.into(),
                        request_id: 创建编号.into(),
                        text: "不得换组合派发".into(),
                    }
                )
                .await,
            QueryReply::AccessDenied
        );
        assert!(新组合项目.由该设备创建(&获准设备, 第二会话).await);
        let 跨会话撤回 = RemoteQuery::CancelQueued {
            project: "demo".into(),
            session_id: 第二会话.into(),
            request_id: 排队编号.into(),
        };
        assert_eq!(
            新组合项目.dispatch(&获准设备, 跨会话撤回).await,
            QueryReply::AccessDenied
        );
        let 原回执 = 新组合项目
            .dispatch(
                &获准设备,
                RemoteQuery::Task {
                    project: "demo".into(),
                    session_id: 会话.into(),
                    request_id: 排队编号.into(),
                },
            )
            .await;
        assert!(matches!(原回执, QueryReply::Completed(值) if 值["task"]["state"] == "queued"));
        let 首次 = 新组合项目.dispatch(&获准设备, 撤回()).await;
        assert!(matches!(&首次, QueryReply::Completed(值) if 值["task"]["state"] == "cancelled"));
        assert_eq!(新组合项目.dispatch(&获准设备, 撤回()).await, 首次);
        drop((新组合项目, 获准设备, 客户端));
        tokio::join!(发起.close(), 接收.close());
        fs::remove_dir_all(根).unwrap();
    }

    #[tokio::test]
    async fn 取消托管服务后释放同一队列宿主() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 根 =
            std::env::temp_dir().join(format!("twinny-服务取消-{}", uuid::Uuid::from_bytes(随机)));
        let 工作区 = 根.join("项目");
        let 配置域 = 根.join("配置");
        let 设备目录 = 根.join("设备");
        std::fs::create_dir_all(&工作区).unwrap();
        std::fs::create_dir(&配置域).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&设备目录)
                .unwrap();
        }
        let (端点, 信任) =
            LanPairingEndpoint::bind_persistent(&设备目录, "127.0.0.1:0".parse().unwrap())
                .await
                .unwrap();
        let 打开宿主 = || {
            let mut 项目 = RemoteProject::open(
                "demo".into(),
                &工作区,
                &配置域,
                &std::env::current_exe().unwrap(),
                Default::default(),
            )
            .unwrap();
            项目.enable_creation(
                &设备目录,
                端点.id().as_bytes(),
                Some(Codex运行组合::新建("fixture", "model", "xhigh").unwrap()),
                true,
            )?;
            Ok::<_, io::Error>(项目)
        };
        let 项目 = Arc::new(打开宿主().unwrap());
        assert!(项目.支持持久排队());
        let 服务端点 = 端点.clone();
        let 服务 = tokio::spawn(async move {
            serve_until(&服务端点, Arc::new(信任), 项目, std::future::pending()).await
        });
        // 确认驱动已读盘，再取消外层服务 Future。
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if std::fs::read_dir(&设备目录).unwrap().flatten().any(|项| {
                    let 名称 = 项.file_name();
                    let 名称 = 名称.to_string_lossy();
                    名称.starts_with("agent-turns-") && 名称.ends_with(".lock")
                }) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        })
        .await
        .unwrap();
        服务.abort();
        assert!(服务.await.unwrap_err().is_cancelled());
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                match 打开宿主() {
                    Ok(_) => break,
                    Err(错误) if 错误.kind() == io::ErrorKind::WouldBlock => {
                        tokio::time::sleep(Duration::from_millis(15)).await;
                    }
                    Err(错误) => panic!("重新打开宿主失败：{错误:?}"),
                }
            }
        })
        .await
        .unwrap();
        端点.close().await;
        std::fs::remove_dir_all(根).unwrap();
    }

    #[test]
    fn 拒绝缺少轮次标识却声明结果可读的任务历史() {
        let 会话 = "019c0000-0000-7000-8000-000000000012";
        let mut 页 = serde_json::json!({
            "sessionId":会话,"nextCursor":null,"tasks":[{
                "requestId":"019c0000-0000-7000-8000-000000000013",
                "state":"completed","turnId":null,"turnStatus":"completed","outputAvailable":true
            }]
        });
        assert!(!核对任务历史(&页, Some(会话), None));
        页["tasks"][0]["turnId"] = serde_json::json!("known-turn");
        assert!(核对任务历史(&页, Some(会话), None));
    }

    #[test]
    fn 会话分页只接受本项目按标识递进的响应() {
        let 标识 = |项: u32| format!("019c0000-0000-7000-8000-{项:012}");
        let 已授权 = [1, 2, 3, 4].into_iter().map(标识).collect();
        let (首批, 游标) = 划分会话页(已授权, None);
        assert_eq!(首批, [标识(1), 标识(2), 标识(3)]);
        assert_eq!(游标, Some(标识(3)));
        let 页 = serde_json::json!({
            "project": "demo",
            "sessions": [{"id": 标识(4), "provider": null, "model": null, "observation": "stored"}],
            "nextCursor": null
        });
        assert!(核对会话列表(&页, "demo", 游标.as_deref()));
        assert!(!核对会话列表(&页, "other", 游标.as_deref()));
        let mut 旧页 = 页.clone();
        旧页["sessions"][0]["id"] = serde_json::json!(标识(3));
        assert!(!核对会话列表(&旧页, "demo", 游标.as_deref()));
        let mut 旧游标 = 页;
        旧游标["nextCursor"] = serde_json::json!(标识(3));
        assert!(!核对会话列表(&旧游标, "demo", 游标.as_deref()));
    }

    #[test]
    fn 客户端拒绝错位或无法前进的结果页() {
        let 页 = serde_json::json!({"offset":0,"nextOffset":3,"totalBytes":5,"text":"界"});
        assert!(核对结果页(&页, 0));
        assert!(!核对结果页(&页, 1));
        let mut 假页 = 页;
        假页["nextOffset"] = 1.into();
        assert!(!核对结果页(&假页, 0));
        assert!(核对结果页(
            &serde_json::json!({"offset":3,"nextOffset":null,"totalBytes":5,"text":"ok"}),
            3
        ));
    }

    #[test]
    fn 请求拒绝远端路径和超限输入() {
        let request = serde_json::json!({
            "operation":"session", "project":"demo", "sessionId":"one", "codexHome":"/private"
        });
        assert!(serde_json::from_value::<RemoteQuery>(request).is_err());
        let too_large = RemoteQuery::Session {
            project: "demo".into(),
            session_id: "a".repeat(REQUEST_BYTES),
        };
        assert!(matches!(
            encode(&too_large, REQUEST_BYTES),
            Err(RemoteQueryError::InvalidRequest)
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn 路径复用不会重新授权远端会话() {
        let mut random = [0; 8];
        getrandom::fill(&mut random).unwrap();
        let root = std::env::temp_dir().join(format!(
            "twinny-remote-scope-{:016x}",
            u64::from_le_bytes(random)
        ));
        let workspace = root.join("worktree");
        let profile = root.join("profile");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir(&profile).unwrap();
        let program = std::env::current_exe().unwrap();
        let scope = RemoteProject::open(
            "demo".into(),
            &workspace,
            &profile,
            &program,
            BTreeSet::from(["019c0000000070008000000000000012".into()]),
        )
        .unwrap();
        assert!(
            scope
                .sessions
                .contains("019c0000-0000-7000-8000-000000000012")
        );
        assert!(scope.directories_still_bound().await);
        std::fs::rename(&workspace, root.join("previous")).unwrap();
        std::fs::create_dir(&workspace).unwrap();
        assert!(!scope.directories_still_bound().await);
        drop(scope);
        std::fs::remove_dir_all(root).unwrap();
    }
}
