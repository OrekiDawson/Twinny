//! 远程会话只读查询。请求使用本机登记的项目和会话标识。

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

use crate::{
    agent_lan_pairing::{LanPairingEndpoint, LanPairingError, VerifiedPeer},
    agent_link::{本机查询, 联络错误, 规范会话标识, 项目范围},
    agent_trust::{DeviceCapability, DeviceTrustStore},
};

const REQUEST_BYTES: usize = 768;
const RESPONSE_BYTES: usize = 4 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const REMOTE_TIMEOUT: Duration = Duration::from_secs(24);
const MAX_ACTIVE_REQUESTS: usize = 4;
const REQUEST_DRAIN_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum RemoteQuery {
    Session { project: String, session_id: String },
    Goal { project: String, session_id: String },
}

impl RemoteQuery {
    fn target(&self) -> (&str, &str) {
        match self {
            Self::Session {
                project,
                session_id,
            }
            | Self::Goal {
                project,
                session_id,
            } => (project, session_id),
        }
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", content = "result", rename_all = "camelCase")]
pub enum QueryReply {
    Completed(Value),
    AccessDenied,
    RuntimeUnavailable,
    RuntimeUnsupported,
    TimedOut,
}

#[derive(Debug, thiserror::Error)]
pub enum RemoteQueryError {
    #[error("the receiver's project or session registration is invalid")]
    InvalidRegistration,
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
/// Each peer is authenticated independently and may submit one query per connection.
pub async fn serve_until(
    endpoint: &LanPairingEndpoint,
    trust: Arc<DeviceTrustStore>,
    project: Arc<RemoteProject>,
    shutdown: impl Future<Output = ()>,
) -> Result<(), RemoteQueryError> {
    let mut workers = tokio::task::JoinSet::new();
    tokio::pin!(shutdown);
    let acceptance = loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break Ok(()),
            finished = workers.join_next(), if !workers.is_empty() => {
                if finished.is_some_and(|task| task.is_err()) {
                    break Err(RemoteQueryError::WorkerFailed);
                }
            }
            incoming = endpoint.next_incoming(), if workers.len() < MAX_ACTIVE_REQUESTS => {
                let incoming = match incoming {
                    Ok(incoming) => incoming,
                    Err(LanPairingError::Closed) => break Ok(()),
                    Err(error) => break Err(RemoteQueryError::transport(error)),
                };
                let local = endpoint.id();
                let trust = trust.clone();
                let project = project.clone();
                workers.spawn(async move {
                    // Authentication, closed connections, and malformed requests are scoped
                    // to this connection. They cannot stop the listener.
                    if let Ok(peer) = LanPairingEndpoint::accept_query_peer(local, incoming, trust).await {
                        let _ = project.serve_once(&peer).await;
                    }
                });
            }
        }
    };

    let drained = tokio::time::timeout(REQUEST_DRAIN_TIMEOUT, async {
        let mut clean = true;
        while let Some(result) = workers.join_next().await {
            clean &= result.is_ok();
        }
        clean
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

impl RemoteQueryError {
    fn transport(error: impl Error + Send + Sync + 'static) -> Self {
        Self::Transport(Box::new(error))
    }
}

/// Opened on the receiving host. A remote message cannot change its runtime,
/// configuration directory, or set of approved sessions.
pub struct RemoteProject {
    project: String,
    scope: 项目范围,
    directories: Arc<(Handle, Handle)>,
    program: PathBuf,
    sessions: BTreeSet<String>,
}

impl RemoteProject {
    pub fn open(
        project: String,
        workspace: &Path,
        profile: &Path,
        program: &Path,
        sessions: BTreeSet<String>,
    ) -> Result<Self, RemoteQueryError> {
        if !合法项目标识(&project)
            || sessions.is_empty()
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
        let program = program
            .canonicalize()
            .map_err(|_| RemoteQueryError::InvalidRegistration)?;
        Ok(Self {
            project,
            scope,
            directories: Arc::new((workspace, profile)),
            program,
            sessions,
        })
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

    async fn dispatch(&self, peer: &VerifiedPeer, request: RemoteQuery) -> QueryReply {
        let (project, id) = request.target();
        let Ok(id) = 规范会话标识(id) else {
            return QueryReply::AccessDenied;
        };
        if !合法项目标识(project)
            || project != self.project
            || !self.sessions.contains(&id)
            || !peer
                .allows(project.to_owned(), DeviceCapability::SessionsRead)
                .await
                .unwrap_or(false)
            || !self.directories_still_bound().await
        {
            return QueryReply::AccessDenied;
        }
        let operation = match &request {
            RemoteQuery::Session { .. } => 本机查询::Session { id: &id },
            RemoteQuery::Goal { .. } => 本机查询::Goal { id: &id },
        };
        let result = self.scope.查询(&self.program, operation).await;
        if !self.directories_still_bound().await
            || !peer
                .allows(project.to_owned(), DeviceCapability::SessionsRead)
                .await
                .unwrap_or(false)
        {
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

    pub async fn serve_once(&self, peer: &VerifiedPeer) -> Result<(), RemoteQueryError> {
        let (mut send, request) = tokio::time::timeout(IO_TIMEOUT, async {
            let (send, mut recv) = peer
                .connection
                .accept_bi()
                .await
                .map_err(RemoteQueryError::transport)?;
            let frame = recv
                .read_to_end(REQUEST_BYTES)
                .await
                .map_err(RemoteQueryError::transport)?;
            let request = serde_json::from_slice::<RemoteQuery>(&frame)
                .map_err(|_| RemoteQueryError::InvalidRequest)?;
            Ok::<_, RemoteQueryError>((send, request))
        })
        .await
        .map_err(|_| RemoteQueryError::TimedOut)??;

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

pub async fn query(
    peer: &VerifiedPeer,
    request: &RemoteQuery,
) -> Result<QueryReply, RemoteQueryError> {
    let (project, id) = request.target();
    if !合法项目标识(project) {
        return Err(RemoteQueryError::InvalidRequest);
    }
    let id = 规范会话标识(id).map_err(|_| RemoteQueryError::InvalidRequest)?;
    let payload = encode(request, REQUEST_BYTES)?;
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
            let key = match request {
                RemoteQuery::Session { .. } => "id",
                RemoteQuery::Goal { .. } => "sessionId",
            };
            if result[key].as_str() != Some(id.as_str()) {
                return Err(RemoteQueryError::InvalidRequest);
            }
        }
        Ok(reply)
    })
    .await
    .map_err(|_| RemoteQueryError::TimedOut)?
}

fn encode(value: &impl Serialize, limit: usize) -> Result<Vec<u8>, RemoteQueryError> {
    let bytes = serde_json::to_vec(value).map_err(|_| RemoteQueryError::InvalidRequest)?;
    if bytes.len() > limit {
        return Err(RemoteQueryError::InvalidRequest);
    }
    Ok(bytes)
}

fn 合法项目标识(内容: &str) -> bool {
    !内容.is_empty()
        && 内容.len() <= 128
        && 内容
            .bytes()
            .all(|字符| 字符.is_ascii_alphanumeric() || b"-_".contains(&字符))
}

#[cfg(test)]
mod tests {
    use super::*;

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
