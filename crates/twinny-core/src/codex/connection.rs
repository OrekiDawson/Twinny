use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use thiserror::Error;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};

use super::app_server::{AppServerEvent, AppServerProcess};
use crate::process::{CleanupReport, TreeCleanup};

const 命令容量: usize = 64;
const 事件容量: usize = 16;
const 待回复上限: usize = 64;
const 外部待回复上限: usize = 32;
const 客户端编号字节上限: usize = 4096;
const 已取消请求上限: usize = 256;
const 事件积压上限: usize = 64;
// The ordered response can replace a one-digit upstream ID with a u64 ID.
const 事件积压字节上限: usize = 8 * 1024 * 1024 + 32;
const 整帧写入期限: Duration = Duration::from_secs(30);
const 消费等待期限: Duration = Duration::from_secs(30);

// 已解析的单帧可在入队预算外等待，输入行另受 App Server 读取器限制；这不是堆内存总上限。
// 恢复外部 JSON-RPC 编号可能增加响应长度，按最坏转义长度预留空间。
fn 读取事件预算(事件: &AppServerEvent) -> usize {
    let 字节 = match 事件 {
        AppServerEvent::Notification(v)
        | AppServerEvent::ServerRequest(v)
        | AppServerEvent::Response(v)
        | AppServerEvent::Message(v) => serde_json::to_vec(v).map_or(事件积压字节上限, |v| v.len()),
        AppServerEvent::Stderr(v) => v.len(),
        _ => 0,
    };
    let 补充 = if matches!(事件, AppServerEvent::Response(_)) {
        客户端编号字节上限 * 6 + 2
    } else {
        0
    };
    字节.saturating_add(补充).min(事件积压字节上限)
}

#[derive(Error)]
pub enum 连接错误 {
    #[error("Codex connection stopped; the request outcome may be unknown")]
    已断开,
    #[error("Codex rejected the request")]
    远端(Value),
    #[error("Codex returned an invalid response")]
    响应无效,
    #[error("Too many Codex requests are awaiting responses")]
    请求过多,
    #[error(
        "Codex event backlog did not drain before the deadline; the connection was closed and the request outcome may be unknown"
    )]
    事件积压,
    #[error("The server request is no longer pending")]
    服务端请求不存在,
    #[error("Invalid or duplicate client message")]
    客户端消息无效,
    #[error("Failed to clean up Codex process")]
    回收失败(String),
    #[error("Codex process-tree exit could not be confirmed")]
    回收未知,
}

impl std::fmt::Debug for 连接错误 {
    fn fmt(&self, 格式: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::已断开 => 格式.write_str("已断开"),
            Self::远端(_) => 格式.write_str("远端([REDACTED])"),
            Self::响应无效 => 格式.write_str("响应无效"),
            Self::请求过多 => 格式.write_str("请求过多"),
            Self::事件积压 => 格式.write_str("事件积压"),
            Self::服务端请求不存在 => 格式.write_str("服务端请求不存在"),
            Self::客户端消息无效 => 格式.write_str("客户端消息无效"),
            Self::回收失败(_) => 格式.write_str("回收失败([REDACTED])"),
            Self::回收未知 => 格式.write_str("回收未知"),
        }
    }
}

enum 命令 {
    请求 {
        方法: String,
        参数: Value,
        回复: oneshot::Sender<Result<带事件水位的响应, 连接错误>>,
        写入跟踪: Option<写入跟踪>,
        有序标识: Option<(u64, Arc<AtomicU8>)>,
    },
    回复服务端 {
        编号: Value,
        内容: 服务端回复,
        回复: oneshot::Sender<Result<(), 连接错误>>,
    },
    原始发送 {
        消息: Value,
        需要令牌: bool,
        回复: oneshot::Sender<Result<Option<u64>, 连接错误>>,
    },
    取消外部请求 {
        令牌: u64,
        回复: oneshot::Sender<Result<bool, 连接错误>>,
    },
    本地屏障 {
        回复: oneshot::Sender<Result<u64, 连接错误>>,
    },
}

struct 写入跟踪 {
    取消: watch::Receiver<bool>,
    终结: oneshot::Sender<写入终结>,
}

/// 本地写入的终结状态；写入完成不证明远端已经执行或未执行。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 写入终结 {
    未发送,
    已写完整帧,
    已派发写入结束且写端关闭,
}

/// 响应与写入屏障分别持有；取消或丢弃响应不取消已开始的帧写入。
pub struct 内部请求响应 {
    接收: oneshot::Receiver<Result<带事件水位的响应, 连接错误>>,
    取消: watch::Sender<bool>,
    有序状态: Option<(u64, Arc<AtomicU8>, 有序注册表)>,
}

type 有序注册表 = Arc<Mutex<HashMap<u64, Arc<AtomicU8>>>>;
const 有序已取消: u8 = 1;
const 写入完成: u8 = 2;
const 已应用: u8 = 4;
const 写入开始: u8 = 8;

fn 更新状态(状态: &AtomicU8, 禁止位: u8, 设置位: u8) -> bool {
    let mut 当前 = 状态.load(Ordering::Acquire);
    loop {
        if 当前 & 禁止位 != 0 {
            return false;
        }
        match 状态.compare_exchange_weak(当前, 当前 | 设置位, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return true,
            Err(实际) => 当前 = 实际,
        }
    }
}

impl 内部请求响应 {
    pub fn 取消(&mut self) {
        if let Some((标识, 状态, 注册表)) = &self.有序状态 {
            更新状态(状态, 已应用, 有序已取消);
            注册表.lock().expect("ordered requests").remove(标识);
        }
        self.接收.close();
        self.取消.send_replace(true);
    }
    pub async fn 等待(&mut self) -> Result<带事件水位的响应, 连接错误> {
        if self.有序状态.is_some() {
            return Err(连接错误::客户端消息无效);
        }
        if *self.取消.borrow() {
            return Err(连接错误::已断开);
        }
        (&mut self.接收).await.map_err(|_| 连接错误::已断开)?
    }
}

impl Drop for 内部请求响应 {
    fn drop(&mut self) {
        self.取消();
    }
}

pub struct 写入终结屏障(oneshot::Receiver<写入终结>);
impl 写入终结屏障 {
    /// Err 表示观察中断，不能推断写端关闭或帧未发送。
    pub async fn 等待(self) -> Result<写入终结, 连接错误> {
        self.0.await.map_err(|_| 连接错误::已断开)
    }
}

enum 待处理回复 {
    内部(oneshot::Sender<Result<带事件水位的响应, 连接错误>>),
    有序(u64, oneshot::Sender<Result<带事件水位的响应, 连接错误>>),
    客户端(Value),
}

enum 服务端回复 {
    结果(Value),
    错误 {
        代码: i64,
        消息: String,
        数据: Option<Value>,
    },
}

/// 单一任务管理进程与并发请求；结果不确定的请求不会自动重试。
/// 从连接启动起持续消费有界事件队列，包括初始化期间的事件。
/// 消费者不读取时暂停上游读取；持续堵塞超过消费期限或写入期限会关闭连接，
/// 未完成请求的结果可能未知。已交付的事件仍由接收器按序排空。
#[derive(Clone)]
pub struct Codex连接 {
    命令: mpsc::Sender<命令>,
    关闭请求: mpsc::Sender<oneshot::Sender<Result<(), 连接错误>>>,
    清理结果: watch::Receiver<Option<CleanupReport>>,
    有序编号: Arc<AtomicU64>,
    空位模式: bool,
    有序注册表: 有序注册表,
}

struct 关闭通道 {
    请求: mpsc::Receiver<oneshot::Sender<Result<(), 连接错误>>>,
    清理: watch::Sender<Option<CleanupReport>>,
}

/// 未读事件在内部队列和接收通道中共享字节额度，读取或丢弃后释放。
pub struct Codex事件接收器(
    mpsc::Receiver<(u64, AppServerEvent, OwnedSemaphorePermit)>,
    Arc<Mutex<HashSet<String>>>,
    Arc<Mutex<HashSet<u64>>>,
    有序注册表,
);

pub struct 有序响应内容 {
    消息: Option<Value>,
    状态: Arc<AtomicU8>,
    _额度: OwnedSemaphorePermit,
}

impl 有序响应内容 {
    /// 仅在完整写入且未取消时原子取得响应；写入尚未完成时可重试。
    pub fn 尝试应用(&mut self) -> Option<Value> {
        self.状态
            .compare_exchange(
                写入开始 | 写入完成,
                写入开始 | 写入完成 | 已应用,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .ok()?;
        self.消息.take()
    }
}

/// 连接有序流中的空位只推进水位，不代表上游消息。
pub enum 连接流项 {
    事件(AppServerEvent),
    空位,
    有序响应 {
        标识: u64,
        响应: 有序响应内容,
        确认: oneshot::Sender<bool>,
        完成: oneshot::Receiver<bool>,
    },
}

/// 水位覆盖连接自启动以来、读取此响应之前已读取的全部事件。
pub struct 带事件水位的响应 {
    pub 结果: Result<Value, 连接错误>,
    pub 事件水位: u64,
}

impl Codex事件接收器 {
    pub async fn recv(&mut self) -> Option<AppServerEvent> {
        self.recv带序号().await.map(|(_, 事件)| 事件)
    }

    /// 从连接启动时开始调用；按序应用事件，并仅在应用完成后推进已应用水位。
    /// 不要与会丢弃序号的 `recv` 混用，否则无法证明水位连续。
    pub async fn recv带序号(&mut self) -> Option<(u64, AppServerEvent)> {
        match self.recv有序项().await? {
            (序号, 连接流项::事件(事件)) => Some((序号, 事件)),
            // 使用空位模式时不得调用旧接口；关闭接收器以免跳过水位。
            (_, 连接流项::空位 | 连接流项::有序响应 { .. }) => {
                self.0.close();
                None
            }
        }
    }

    /// 从连接启动时起独占消费，空位也必须按序应用并推进水位。
    pub async fn recv有序项(&mut self) -> Option<(u64, 连接流项)> {
        self.0.recv().await.map(|(序号, 事件, 额度)| {
            if self.2.lock().expect("event slots").remove(&序号) {
                if let AppServerEvent::Message(响应) = 事件
                    && let Some(标识) = 响应.get("id").and_then(Value::as_u64)
                {
                    let 状态 = self
                        .3
                        .lock()
                        .expect("ordered requests")
                        .remove(&标识)
                        .unwrap_or_else(|| Arc::new(AtomicU8::new(有序已取消)));
                    let (确认, 完成) = oneshot::channel();
                    return (
                        序号,
                        连接流项::有序响应 {
                            标识,
                            响应: 有序响应内容 {
                                消息: Some(响应),
                                状态,
                                _额度: 额度,
                            },
                            确认,
                            完成,
                        },
                    );
                }
                return (序号, 连接流项::空位);
            }
            if let AppServerEvent::Response(消息) = &事件
                && let Some(编号) = 消息.get("id")
            {
                self.1.lock().expect("client IDs").remove(&编号.to_string());
            }
            (序号, 连接流项::事件(事件))
        })
    }
}

impl Codex连接 {
    pub fn 启动(进程: AppServerProcess) -> (Self, Codex事件接收器) {
        Self::启动含模式(进程, 整帧写入期限, false)
    }

    /// 调用方必须从初始化起用 recv有序项 消费所有事件和空位。
    pub fn 启动带空位(进程: AppServerProcess) -> (Self, Codex事件接收器) {
        Self::启动含模式(进程, 整帧写入期限, true)
    }

    #[cfg(test)]
    fn 启动含写入期限(
        进程: AppServerProcess,
        写入期限: Duration,
    ) -> (Self, Codex事件接收器) {
        Self::启动含模式(进程, 写入期限, false)
    }

    fn 启动含模式(
        进程: AppServerProcess,
        写入期限: Duration,
        空位模式: bool,
    ) -> (Self, Codex事件接收器) {
        Self::启动含消费期限(进程, 写入期限, 空位模式, 消费等待期限)
    }

    fn 启动含消费期限(
        进程: AppServerProcess,
        写入期限: Duration,
        空位模式: bool,
        消费期限: Duration,
    ) -> (Self, Codex事件接收器) {
        let (命令发送, 命令接收) = mpsc::channel(命令容量);
        let (关闭发送, 关闭接收) = mpsc::channel(1);
        let (事件发送, 事件接收) = mpsc::channel(事件容量);
        let (清理发送, 清理接收) = watch::channel(None);
        let 客户端编号 = Arc::new(Mutex::new(HashSet::new()));
        let 空位 = Arc::new(Mutex::new(HashSet::new()));
        let 有序注册表 = Arc::new(Mutex::new(HashMap::new()));
        tokio::spawn(运行连接(
            进程,
            命令接收,
            关闭通道 {
                请求: 关闭接收,
                清理: 清理发送,
            },
            事件发送,
            客户端编号.clone(),
            写入期限,
            空位配置 {
                启用: 空位模式,
                序号: 空位.clone(),
                消费期限,
            },
        ));
        (
            Self {
                命令: 命令发送,
                关闭请求: 关闭发送,
                清理结果: 清理接收,
                有序编号: Arc::new(AtomicU64::new(1)),
                空位模式,
                有序注册表: 有序注册表.clone(),
            },
            Codex事件接收器(事件接收, 客户端编号, 空位, 有序注册表),
        )
    }

    pub async fn 请求(&self, 方法: &str, 参数: Value) -> Result<Value, 连接错误> {
        self.请求带事件水位(方法, 参数).await?.结果
    }

    /// Returns the sequence of a slot after all events already numbered by the connection.
    /// The sole consumer must apply that exact slot before changing attribution.
    pub async fn 本地屏障(&self) -> Result<u64, 连接错误> {
        if !self.空位模式 {
            return Err(连接错误::客户端消息无效);
        }
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::本地屏障 { 回复: 发送 })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    /// 响应可先返回；控制器须在已应用水位达到响应水位后再应用响应。
    /// 等待屏障时须继续驱动事件，并处理需要回复的服务端请求；
    /// 调用方须限制尚未应用的响应数量。远端错误同样携带水位。
    pub async fn 请求带事件水位(
        &self,
        方法: &str,
        参数: Value,
    ) -> Result<带事件水位的响应, 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::请求 {
                方法: 方法.into(),
                参数,
                回复: 发送,
                写入跟踪: None,
                有序标识: None,
            })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    /// 同步创建请求和独立屏障，入队在后台进行；取消可以发生在入队之前。
    pub fn 发起内部请求(
        &self,
        方法: &str,
        参数: Value,
    ) -> (内部请求响应, 写入终结屏障) {
        self.发起内部请求实现(方法, 参数, None)
    }

    /// The consumer must process this response in sequence and retain the request
    /// guard until application or cancellation has been resolved.
    pub fn 发起有序内部请求(
        &self,
        方法: &str,
        参数: Value,
    ) -> Result<(u64, 内部请求响应, 写入终结屏障), 连接错误> {
        if !self.空位模式 {
            return Err(连接错误::客户端消息无效);
        }
        let mut 注册表 = self.有序注册表.lock().expect("ordered requests");
        if 注册表.len() >= 待回复上限 {
            return Err(连接错误::请求过多);
        }
        let 标识 = self.有序编号.load(Ordering::Relaxed);
        let 后续 = 标识.checked_add(1).ok_or(连接错误::请求过多)?;
        self.有序编号.store(后续, Ordering::Relaxed);
        let 状态 = Arc::new(AtomicU8::new(0));
        注册表.insert(标识, 状态.clone());
        drop(注册表);
        let (响应, 屏障) = self.发起内部请求实现(方法, 参数, Some((标识, 状态)));
        Ok((标识, 响应, 屏障))
    }

    fn 发起内部请求实现(
        &self,
        方法: &str,
        参数: Value,
        有序标识: Option<(u64, Arc<AtomicU8>)>,
    ) -> (内部请求响应, 写入终结屏障) {
        let (回复, 接收) = oneshot::channel();
        let (终结, 屏障) = oneshot::channel();
        let (取消, mut 取消接收) = watch::channel(false);
        let 命令发送 = self.命令.clone();
        let 方法 = 方法.to_owned();
        let 有序状态 = 有序标识
            .as_ref()
            .map(|(标识, 状态)| (*标识, 状态.clone(), self.有序注册表.clone()));
        tokio::spawn(async move {
            let 许可 = tokio::select! {
                biased;
                _ = 取消接收.changed() => None,
                许可 = 命令发送.reserve_owned() => 许可.ok(),
            };
            match 许可 {
                Some(许可) if !*取消接收.borrow() => {
                    许可.send(命令::请求 {
                        方法,
                        参数,
                        回复,
                        有序标识,
                        写入跟踪: Some(写入跟踪 {
                            取消: 取消接收,
                            终结,
                        }),
                    });
                }
                _ => {
                    let _ = 终结.send(写入终结::未发送);
                }
            }
        });
        (
            内部请求响应 {
                接收,
                取消,
                有序状态,
            },
            写入终结屏障(屏障),
        )
    }

    pub async fn 回复服务端(&self, 编号: Value, 结果: Value) -> Result<(), 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::回复服务端 {
                编号,
                内容: 服务端回复::结果(结果),
                回复: 发送,
            })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    /// 发送外部客户端的 JSON-RPC；客户端请求编号与内部请求隔离，响应按事件流顺序交付。
    pub async fn 发送原始(&self, 消息: Value) -> Result<(), 连接错误> {
        self.发送原始内部(消息, false).await.map(|_| ())
    }

    /// 发送可取消的客户端请求，返回本连接唯一令牌；通知和审批回复不接受此接口。
    /// 取消仅停止本地等待，不撤销上游执行；结果可能未知。
    pub async fn 发送原始可取消(&self, 消息: Value) -> Result<u64, 连接错误> {
        self.发送原始内部(消息, true)
            .await?
            .ok_or(连接错误::客户端消息无效)
    }

    async fn 发送原始内部(
        &self,
        消息: Value,
        需要令牌: bool,
    ) -> Result<Option<u64>, 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::原始发送 {
                消息,
                需要令牌,
                回复: 发送,
            })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    /// 超时或调用方取消后回收本地名额；false 表示响应已被接收或令牌不存在。
    /// true 不证明远端未执行。迟到响应只按上游编号丢弃，不能据此自动重试。
    pub async fn 取消外部请求(&self, 令牌: u64) -> Result<bool, 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::取消外部请求 {
                令牌, 回复: 发送
            })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    /// 使用上游 JSON-RPC 错误回复拒绝或无法完成的服务端请求。
    pub async fn 回复服务端错误(
        &self,
        编号: Value,
        代码: i64,
        消息: String,
        数据: Option<Value>,
    ) -> Result<(), 连接错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::回复服务端 {
                编号,
                内容: 服务端回复::错误 {
                    代码, 消息, 数据
                },
                回复: 发送,
            })
            .await
            .map_err(|_| 连接错误::已断开)?;
        接收.await.map_err(|_| 连接错误::已断开)?
    }

    pub async fn 关闭(&self) -> Result<(), 连接错误> {
        let (发送, 接收) = oneshot::channel();
        if self.关闭请求.send(发送).await.is_ok()
            && let Ok(结果) = 接收.await
        {
            return 结果;
        }
        清理报告结果(&self.清理报告().await?)
    }

    /// 自然退出或显式关闭后均可读取；任务中断且无报告时保持未知。
    pub async fn 清理报告(&self) -> Result<CleanupReport, 连接错误> {
        let mut 接收 = self.清理结果.clone();
        loop {
            if let Some(报告) = 接收.borrow_and_update().clone() {
                return Ok(报告);
            }
            接收.changed().await.map_err(|_| 连接错误::回收未知)?;
        }
    }
}

fn 清理报告结果(报告: &CleanupReport) -> Result<(), 连接错误> {
    if let Some(error) = &报告.root_wait_error {
        return Err(连接错误::回收失败(error.clone()));
    }
    match &报告.tree {
        TreeCleanup::Failed { reason } => Err(连接错误::回收失败(reason.clone())),
        TreeCleanup::Unknown { .. } if 报告.root_status.is_some() => Ok(()),
        TreeCleanup::Unknown { .. } => Err(连接错误::回收未知),
    }
}

type 事件队列 = VecDeque<(u64, AppServerEvent, OwnedSemaphorePermit)>;
type 发送确认 = oneshot::Sender<Result<Option<u64>, 连接错误>>;

struct 事件处理<'a> {
    待回复: &'a mut HashMap<u64, 待处理回复>,
    已取消: &'a mut HashSet<u64>,
    待处理服务端: &'a mut HashSet<String>,
    客户端编号: &'a Arc<Mutex<HashSet<String>>>,
    待确认: Option<(u64, &'a 发送确认)>,
    序号: &'a mut u64,
    额度: &'a Arc<Semaphore>,
    溢出: &'a mut bool,
    空位模式: bool,
    空位: &'a Arc<Mutex<HashSet<u64>>>,
}

impl 事件处理<'_> {
    fn 暂存或处理(
        &mut self,
        队列: &mut 事件队列,
        暂存: &mut 事件队列,
        暂存序号: &mut u64,
        事件: AppServerEvent,
    ) -> Result<(), super::app_server::AppServerError> {
        let 需暂存 = !暂存.is_empty()
            || matches!(&事件, AppServerEvent::Response(v)
            if self.待确认.is_some_and(|(编号, _)| v.get("id").and_then(Value::as_u64) == Some(编号)));
        if !需暂存 {
            return self.处理(队列, 事件, 0);
        }
        if self.空位模式 {
            return self.处理(暂存, 事件, 队列.len());
        }
        if 队列.len() + 暂存.len() >= 事件积压上限 || !加入事件(暂存, self.额度, 暂存序号, 事件)
        {
            *self.溢出 = true;
            return Err(super::app_server::AppServerError::EventBufferLimit {
                termination_error: None,
            });
        }
        Ok(())
    }

    fn 提交暂存(
        &mut self,
        队列: &mut 事件队列,
        暂存: &mut 事件队列,
        令牌: Option<u64>,
        确认失败: bool,
    ) -> Result<(), super::app_server::AppServerError> {
        use super::app_server::AppServerError;
        if self.空位模式 {
            if 确认失败
                && !标记首项空位(暂存, self.客户端编号, self.空位)
                && let Some(编号) = 令牌
                && let Some(待处理回复::客户端(原始编号)) = self.待回复.remove(&编号)
            {
                self.客户端编号
                    .lock()
                    .expect("client IDs")
                    .remove(&原始编号.to_string());
                if self.已取消.len() >= 已取消请求上限 {
                    return Err(AppServerError::SessionUnusable);
                }
                self.已取消.insert(编号);
            }
            队列.append(暂存);
            return Ok(());
        }
        if 确认失败
            && let Some(编号) = 令牌
            && matches!(self.待回复.get(&编号), Some(待处理回复::客户端(_)))
        {
            if 暂存.is_empty() && self.已取消.len() >= 已取消请求上限 {
                return Err(AppServerError::SessionUnusable);
            }
            if let Some(待处理回复::客户端(原始编号)) = self.待回复.remove(&编号) {
                self.客户端编号
                    .lock()
                    .expect("client IDs")
                    .remove(&原始编号.to_string());
                if 暂存.is_empty() {
                    self.已取消.insert(编号);
                } else {
                    暂存.pop_front();
                }
            }
        }
        self.待确认 = None;
        while let Some((_, 事件, 许可)) = 暂存.pop_front() {
            drop(许可);
            self.处理(队列, 事件, 0)?;
        }
        Ok(())
    }

    fn 处理(
        &mut self,
        队列: &mut 事件队列,
        事件: AppServerEvent,
        其他积压: usize,
    ) -> Result<(), super::app_server::AppServerError> {
        use super::app_server::AppServerError;
        match 事件 {
            AppServerEvent::Response(mut 消息) => {
                let 编号 = 消息
                    .get("id")
                    .and_then(Value::as_u64)
                    .ok_or(AppServerError::SessionUnusable)?;
                if self.已取消.remove(&编号) {
                    return Ok(());
                }
                if self
                    .待确认
                    .is_some_and(|(待确认编号, 回复)| 待确认编号 == 编号 && 回复.is_closed())
                    && let Some(待处理回复::客户端(原始编号)) = self.待回复.remove(&编号)
                {
                    self.客户端编号
                        .lock()
                        .expect("client IDs")
                        .remove(&原始编号.to_string());
                    return Ok(());
                }
                let 回复 = self
                    .待回复
                    .remove(&编号)
                    .ok_or(AppServerError::SessionUnusable)?;
                let 原消息 = 消息.clone();
                let 对象 = 消息
                    .as_object_mut()
                    .ok_or(AppServerError::SessionUnusable)?;
                if let 待处理回复::客户端(原始编号) = 回复 {
                    if !(对象.contains_key("result") ^ 对象.contains_key("error")) {
                        return Err(AppServerError::SessionUnusable);
                    }
                    对象.insert("id".into(), 原始编号);
                    return self.加入(队列, AppServerEvent::Response(消息), 其他积压);
                }
                let (有序标识, 回复) = match 回复 {
                    待处理回复::内部(回复) => (None, 回复),
                    待处理回复::有序(标识, 回复) => (Some(标识), 回复),
                    待处理回复::客户端(_) => unreachable!(),
                };
                let 有序响应 = 有序标识.map(|标识| {
                    let mut 原消息 = 原消息;
                    原消息["id"] = json!(标识);
                    原消息
                });
                let 结果 = match (对象.remove("result"), 对象.remove("error")) {
                    (Some(结果), None) => Ok(结果),
                    (None, Some(错误)) if 错误.is_object() => Err(连接错误::远端(错误)),
                    _ => {
                        let _ = 回复.send(Err(连接错误::响应无效));
                        return Err(AppServerError::SessionUnusable);
                    }
                };
                let 水位 = *self.序号;
                if let Some(有序响应) = 有序响应 {
                    self.加入(队列, AppServerEvent::Message(有序响应), 其他积压)?;
                    self.空位.lock().expect("event slots").insert(*self.序号);
                }
                let _ = 回复.send(Ok(带事件水位的响应 {
                    结果,
                    事件水位: 水位,
                }));
                Ok(())
            }
            AppServerEvent::ServerRequest(消息) => {
                let 编号 = 消息
                    .get("id")
                    .filter(|值| 值.is_string() || 值.is_i64() || 值.is_u64())
                    .ok_or(AppServerError::SessionUnusable)?;
                if !self.待处理服务端.insert(编号.to_string())
                    || self.待处理服务端.len() > 待回复上限
                {
                    return Err(AppServerError::SessionUnusable);
                }
                self.加入(队列, AppServerEvent::ServerRequest(消息), 其他积压)
            }
            事件 => {
                if let AppServerEvent::Notification(消息) = &事件
                    && 消息.get("method").and_then(Value::as_str) == Some("serverRequest/resolved")
                    && let Some(编号) = 消息.pointer("/params/requestId")
                {
                    self.待处理服务端.remove(&编号.to_string());
                }
                self.加入(队列, 事件, 其他积压)
            }
        }
    }

    fn 加入(
        &mut self,
        队列: &mut 事件队列,
        事件: AppServerEvent,
        其他积压: usize,
    ) -> Result<(), super::app_server::AppServerError> {
        if 队列.len().saturating_add(其他积压) < 事件积压上限
            && 加入事件(队列, self.额度, self.序号, 事件)
        {
            Ok(())
        } else {
            *self.溢出 = true;
            Err(super::app_server::AppServerError::EventBufferLimit {
                termination_error: None,
            })
        }
    }
}

// 空位以零字节占位，仍占一个事件槽；接收器依据序号识别，不会输出占位消息。
fn 标记首项空位(
    暂存: &mut 事件队列,
    客户端编号: &Arc<Mutex<HashSet<String>>>,
    空位: &Arc<Mutex<HashSet<u64>>>,
) -> bool {
    let Some((序号, 事件 @ AppServerEvent::Response(_), 许可)) = 暂存.front_mut() else {
        return false;
    };
    if let AppServerEvent::Response(消息) = &*事件
        && let Some(编号) = 消息.get("id")
    {
        客户端编号
            .lock()
            .expect("client IDs")
            .remove(&编号.to_string());
    }
    空位.lock().expect("event slots").insert(*序号);
    *事件 = AppServerEvent::Message(Value::Null);
    drop(许可.split(许可.num_permits()));
    true
}

enum 写入结果 {
    完成(Result<(), super::app_server::AppServerError>),
    关闭(Option<oneshot::Sender<Result<(), 连接错误>>>),
    消费者关闭,
    写入超时,
    消费超时,
}

async fn 发送期间处理(
    进程: &mut AppServerProcess,
    消息: &Value,
    处理: &mut 事件处理<'_>,
    队列: (
        &mut 事件队列,
        &mut 事件队列,
        &mut Option<(AppServerEvent, usize)>,
    ),
    发送: &mpsc::Sender<(u64, AppServerEvent, OwnedSemaphorePermit)>,
    关闭: &mut mpsc::Receiver<oneshot::Sender<Result<(), 连接错误>>>,
    (写入期限, 消费期限, 消费截止引用): (Duration, Duration, &mut Option<tokio::time::Instant>),
) -> 写入结果 {
    #[cfg(all(test, windows))]
    let mut 测试超时 = 进程.写入超时测试钩子.take();
    let mut 消费截止 = *消费截止引用;
    let (待发送, 暂存, 待入队事件) = 队列;
    let 队列 = Arc::new(Mutex::new(std::mem::take(待发送)));
    let 唤醒 = Arc::new(tokio::sync::Notify::new());
    let (可读取, mut 读取许可) = watch::channel(false);
    let 暂存数量 = Arc::new(AtomicUsize::new(暂存.len()));
    let 待入队字节 = Arc::new(AtomicUsize::new(0));
    let 额度 = 处理.额度.clone();
    let mut 暂存序号 = 0;
    let 结果 = {
        let 队列副本 = 队列.clone();
        let 唤醒副本 = 唤醒.clone();
        let 可读取副本 = 可读取.clone();
        let 暂存数量副本 = 暂存数量.clone();
        let 待入队字节副本 = 待入队字节.clone();
        let 额度副本 = 额度.clone();
        let mut 回调 = |事件| {
            let mut 队列 = 队列副本.lock().expect("event queue");
            let 需要 = 读取事件预算(&事件);
            if 队列.len() + 暂存.len() >= 事件积压上限 || 额度副本.available_permits() < 需要
            {
                待入队字节副本.store(需要.max(1), Ordering::Release);
                可读取副本.send_replace(false);
                唤醒副本.notify_one();
                return Ok(Some(事件));
            }
            #[cfg(test)]
            let 测试暂存通知 = matches!(&事件, AppServerEvent::Notification(v) if v["method"] == "test/staged-before-close")
                && !暂存.is_empty();
            let 结果 = 处理.暂存或处理(&mut 队列, 暂存, &mut 暂存序号, 事件);
            #[cfg(test)]
            if 测试暂存通知 && 结果.is_ok() {
                tests::通知测试暂存完成();
            }
            暂存数量副本.store(暂存.len(), Ordering::Release);
            待入队字节副本.store(0, Ordering::Release);
            唤醒副本.notify_one();
            结果.map(|()| None)
        };
        let mut 未入队 = 待入队事件.take().map(|(事件, 预算)| {
            待入队字节.store(预算.max(1), Ordering::Release);
            事件
        });
        let 输出 = {
            let 写入 =
                进程.send_with_backpressured_sink(消息, &mut 回调, &mut 读取许可, &mut 未入队);
            tokio::pin!(写入);
            let 期限 = tokio::time::sleep(写入期限);
            tokio::pin!(期限);
            loop {
                let 有积压 = !队列.lock().expect("event queue").is_empty();
                let 需要 = 待入队字节.load(Ordering::Acquire);
                let 读取受阻 = 需要 != 0
                    || 队列.lock().expect("event queue").len() + 暂存数量.load(Ordering::Acquire)
                        >= 事件积压上限 - 1;
                if 读取受阻 {
                    消费截止.get_or_insert_with(|| tokio::time::Instant::now() + 消费期限);
                } else {
                    消费截止 = None;
                }
                let 可以授权 = 需要 != 0
                    && !*可读取.borrow()
                    && 队列.lock().expect("event queue").len() + 暂存数量.load(Ordering::Acquire)
                        < 事件积压上限;
                tokio::select! {
                    结果 = &mut 写入 => break 写入结果::完成(结果),
                    _ = &mut 期限 => break 写入结果::写入超时,
                    _ = async {
                        #[cfg(all(test, windows))]
                        if let Some(触发) = &mut 测试超时 && 触发.await.is_ok() { return; }
                        std::future::pending::<()>().await;
                    } => break 写入结果::写入超时,
                    _ = async { tokio::time::sleep_until(消费截止.expect("deadline")).await }, if 消费截止.is_some() => break 写入结果::消费超时,
                    关闭 = 关闭.recv() => break 写入结果::关闭(关闭),
                    _ = 发送.closed() => break 写入结果::消费者关闭,
                    _ = 唤醒.notified() => {},
                    许可 = 额度.clone().acquire_many_owned(需要 as u32), if 可以授权 => {
                        if let Ok(许可) = 许可 { drop(许可); 可读取.send_replace(true); }
                    },
                    许可 = 发送.reserve(), if 有积压 => {
                        let Ok(许可) = 许可 else { break 写入结果::消费者关闭 };
                        if let Some(事件) = 队列.lock().expect("event queue").pop_front() { 许可.send(事件); }
                    },
                }
            }
        };
        *待入队事件 = 未入队.map(|事件| (事件, 待入队字节.load(Ordering::Acquire)));
        输出
    };
    *待发送 = std::mem::take(&mut *队列.lock().expect("event queue"));
    *消费截止引用 = 消费截止;
    结果
}

struct 空位配置 {
    启用: bool,
    序号: Arc<Mutex<HashSet<u64>>>,
    消费期限: Duration,
}

async fn 运行连接(
    mut 进程: AppServerProcess,
    mut 命令接收: mpsc::Receiver<命令>,
    关闭通道 {
        请求: mut 关闭接收,
        清理: 清理发送,
    }: 关闭通道,
    事件发送: mpsc::Sender<(u64, AppServerEvent, OwnedSemaphorePermit)>,
    客户端编号: Arc<Mutex<HashSet<String>>>,
    写入期限: Duration,
    空位配置: 空位配置,
) {
    let 空位模式 = 空位配置.启用;
    let 消费期限 = 空位配置.消费期限;
    let 空位 = 空位配置.序号;
    let mut 下一编号 = 1_u64;
    let mut 待回复: HashMap<u64, 待处理回复> = HashMap::new();
    let mut 已取消请求 = HashSet::<u64>::new();
    let mut 待处理服务端请求 = HashSet::new();
    let mut 关闭回复 = None;
    let mut 待发送事件 = VecDeque::<(u64, AppServerEvent, OwnedSemaphorePermit)>::new();
    let mut 暂存事件 = 事件队列::new();
    let mut 事件序号 = 0_u64;
    let 事件额度 = Arc::new(Semaphore::new(事件积压字节上限));
    let mut 事件溢出 = false;
    let mut 流已结束 = false;
    let mut 等待清理后的退出状态 = false;
    let mut 准备读取 = false;
    let mut 待入队事件: Option<(AppServerEvent, usize)> = None;
    let mut 消费截止: Option<tokio::time::Instant> = None;
    let mut 活动写入屏障: Option<oneshot::Sender<写入终结>> = None;
    // 写入状态覆盖所有帧，包括原始请求及审批回复。
    let mut 写入进行中 = false;
    macro_rules! 写入并处理 {
        ($消息:expr, $循环:lifetime, $确认:expr) => {{
            写入进行中 = true;
            let 确认 = $确认;
            let 待确认编号 = 确认.as_ref().map(|(编号, _)| *编号);
            let mut 处理 = 事件处理 {
                待回复: &mut 待回复,
                已取消: &mut 已取消请求,
                待处理服务端: &mut 待处理服务端请求,
                客户端编号: &客户端编号,
                待确认: 确认,
                序号: &mut 事件序号,
                额度: &事件额度,
                溢出: &mut 事件溢出,
                空位模式,
                空位: &空位,
            };
            let 写入结果 = 发送期间处理(
                &mut 进程,
                $消息,
                &mut 处理,
                (&mut 待发送事件, &mut 暂存事件, &mut 待入队事件),
                &事件发送,
                &mut 关闭接收,
                (写入期限, 消费期限, &mut 消费截止),
            )
            .await;
            #[cfg(all(test, windows))]
            if let Some(通知) = 进程.写入结束测试钩子.take() {
                let 标签 = match &写入结果 {
                    写入结果::关闭(_) => "close",
                    写入结果::写入超时 => "timeout",
                    _ => "other",
                };
                let _ = 通知.send(标签);
            }
            let 标准输出已关闭 = 进程.写入时已观察标准输出关闭();
            if 标准输出已关闭 {
                等待清理后的退出状态 = true;
            }
            if !matches!(&写入结果, 写入结果::完成(Ok(())))
                && 处理
                    .提交暂存(&mut 待发送事件, &mut 暂存事件, 待确认编号, true)
                    .is_err()
            {
                break $循环;
            }
            if 标准输出已关闭
                && !加入事件(
                    &mut 待发送事件,
                    &事件额度,
                    &mut 事件序号,
                    AppServerEvent::StdoutClosed,
                )
            {
                事件溢出 = true;
                break $循环;
            }
            match 写入结果 {
                写入结果::完成(结果) => {
                    if 结果.is_ok() {
                        写入进行中 = false;
                    }
                    结果
                }
                写入结果::关闭(关闭) => {
                    关闭回复 = 关闭;
                    break $循环;
                }
                写入结果::消费者关闭 => break $循环,
                写入结果::写入超时 => break $循环,
                写入结果::消费超时 => {
                    事件溢出 = true;
                    break $循环;
                }
            }
        }};
    }
    '连接循环: loop {
        // 观察到流结束后立即清理；已编号事件在清理后继续按序交付。
        if 流已结束 {
            break;
        }
        let 读取受阻 = 待入队事件.is_some() || 待发送事件.len() >= 事件积压上限 - 1;
        if 读取受阻 {
            消费截止.get_or_insert_with(|| tokio::time::Instant::now() + 消费期限);
        } else {
            消费截止 = None;
        }
        tokio::select! {
            关闭 = 关闭接收.recv() => { 关闭回复 = 关闭; break; },
            命令 = 命令接收.recv() => { 准备读取 = false; match 命令 {
                Some(命令::请求 { 方法, 参数, 回复, 写入跟踪, 有序标识 }) => {
                    let 取消 = 写入跟踪.as_ref().is_some_and(|跟踪| *跟踪.取消.borrow());
                    if 流已结束 || 回复.is_closed() || 取消 {
                        if let Some(跟踪) = 写入跟踪 { let _ = 跟踪.终结.send(写入终结::未发送); }
                        let _ = 回复.send(Err(连接错误::已断开));
                        continue;
                    }
                    if !回收已取消内部请求(&mut 待回复, &mut 已取消请求) {
                        if let Some(跟踪) = 写入跟踪 { let _ = 跟踪.终结.send(写入终结::未发送); }
                        let _ = 回复.send(Err(连接错误::请求过多)); break;
                    }
                    if 待回复.len() >= 待回复上限 {
                        if let Some(跟踪) = 写入跟踪 { let _ = 跟踪.终结.send(写入终结::未发送); }
                        let _ = 回复.send(Err(连接错误::请求过多));
                        continue;
                    }
                    if let Some((_, 状态)) = &有序标识 {
                        #[cfg(test)]
                        tests::等待写入竞争闸门(&方法, false).await;
                        if !更新状态(状态, 有序已取消, 写入开始) {
                            if let Some(跟踪) = 写入跟踪 { let _ = 跟踪.终结.send(写入终结::未发送); }
                            let _ = 回复.send(Err(连接错误::已断开));
                            continue;
                        }
                        #[cfg(test)]
                        tests::等待写入竞争闸门(&方法, true).await;
                    }
                    let 编号 = 下一编号;
                    let Some(后续编号) = 下一编号.checked_add(1) else { break };
                    下一编号 = 后续编号;
                    let 消息 = json!({ "id": 编号, "method": 方法, "params": 参数 });
                    let 有序写入状态 = 有序标识.as_ref().map(|(_, 状态)| 状态.clone());
                    待回复.insert(编号, match 有序标识 {
                        Some((标识, _)) => 待处理回复::有序(标识, 回复),
                        None => 待处理回复::内部(回复),
                    });
                    活动写入屏障 = 写入跟踪.map(|跟踪| 跟踪.终结);
                    let 结果 = 写入并处理!(&消息, '连接循环, None);
                    if 结果.is_err() { break; }
                    if let Some(状态) = 有序写入状态 { 状态.fetch_or(写入完成, Ordering::Release); }
                    if let Some(屏障) = 活动写入屏障.take() { let _ = 屏障.send(写入终结::已写完整帧); }
                }
                Some(命令::原始发送 { mut 消息, 需要令牌, 回复 }) => {
                    if 流已结束 { let _ = 回复.send(Err(连接错误::已断开)); continue; }
                    if 回复.is_closed() { continue; }
                    if !回收已取消内部请求(&mut 待回复, &mut 已取消请求) {
                        let _ = 回复.send(Err(连接错误::请求过多)); break;
                    }
                    let Some(对象) = 消息.as_object_mut() else { let _ = 回复.send(Err(连接错误::客户端消息无效)); continue; };
                    let 方法 = 对象.get("method").and_then(Value::as_str).filter(|方法| !方法.is_empty()).is_some();
                    if 方法 && (对象.contains_key("result") || 对象.contains_key("error")) {
                        let _ = 回复.send(Err(连接错误::客户端消息无效)); continue;
                    }
                    if 方法 && 对象.get("id").and_then(Value::as_str).is_some_and(|编号| 编号.len() > 客户端编号字节上限) {
                        let _ = 回复.send(Err(连接错误::客户端消息无效)); continue;
                    }
                    let 原始编号 = 对象.get("id").cloned();
                    let 编号有效 = 原始编号.as_ref().is_some_and(|值| 值.is_string() || 值.is_i64() || 值.is_u64());
                    if 需要令牌 && (!方法 || !编号有效) {
                        let _ = 回复.send(Err(连接错误::客户端消息无效)); continue;
                    }
                    let mut 待登记 = None;
                    if 方法 && let Some(原始编号) = 原始编号.clone() {
                        if !编号有效 || 客户端编号.lock().expect("client IDs").contains(&原始编号.to_string()) {
                            let _ = 回复.send(Err(连接错误::客户端消息无效)); continue;
                        }
                        if 待回复.len() >= 待回复上限 || 待回复.values().filter(|项| matches!(项, 待处理回复::客户端(_))).count() >= 外部待回复上限 { let _ = 回复.send(Err(连接错误::请求过多)); continue; }
                        let 编号 = 下一编号;
                        let Some(后续编号) = 下一编号.checked_add(1) else { break };
                        下一编号 = 后续编号;
                        对象.insert("id".into(), json!(编号));
                        待登记 = Some((编号, 原始编号));
                    } else if !方法 {
                        let Some(编号) = 原始编号.filter(|_| 编号有效) else { let _ = 回复.send(Err(连接错误::客户端消息无效)); continue; };
                        let 合法 = (对象.contains_key("result") ^ 对象.contains_key("error"))
                            && (!对象.contains_key("error") || 对象.get("error").is_some_and(|错误| 错误.is_object() && 错误.get("code").is_some_and(Value::is_i64) && 错误.get("message").is_some_and(Value::is_string)));
                        if !合法 || !待处理服务端请求.remove(&编号.to_string()) {
                            let _ = 回复.send(Err(连接错误::客户端消息无效)); continue;
                        }
                    }
                    let 令牌 = 待登记.as_ref().map(|(编号, _)| *编号);
                    if let Some((编号, 原始编号)) = 待登记 {
                        客户端编号.lock().expect("client IDs").insert(原始编号.to_string());
                        待回复.insert(编号, 待处理回复::客户端(原始编号));
                    }
                    let 结果 = 写入并处理!(&消息, '连接循环, 令牌.map(|编号| (编号, &回复)));
                    if 结果.is_err() { let _ = 回复.send(Err(连接错误::已断开)); break; }
                    let 确认失败 = 回复.send(Ok(令牌)).is_err();
                    let mut 处理 = 事件处理 { 待回复: &mut 待回复, 已取消: &mut 已取消请求, 待处理服务端: &mut 待处理服务端请求, 客户端编号: &客户端编号, 待确认: None, 序号: &mut 事件序号, 额度: &事件额度, 溢出: &mut 事件溢出, 空位模式, 空位: &空位 };
                    if 处理.提交暂存(&mut 待发送事件, &mut 暂存事件, 令牌, 确认失败).is_err() { break; }
                }
                Some(命令::取消外部请求 { 令牌, 回复 }) => {
                    if !matches!(待回复.get(&令牌), Some(待处理回复::客户端(_))) {
                        let _ = 回复.send(Ok(false));
                        continue;
                    }
                    // 无法无界保留迟到响应编号；耗尽隔离容量时关闭连接。
                    if 已取消请求.len() >= 已取消请求上限 {
                        let _ = 回复.send(Err(连接错误::请求过多));
                        break;
                    }
                    if let Some(待处理回复::客户端(原始编号)) = 待回复.remove(&令牌) {
                        客户端编号.lock().expect("client IDs").remove(&原始编号.to_string());
                        已取消请求.insert(令牌);
                    }
                    let _ = 回复.send(Ok(true));
                }
                Some(命令::本地屏障 { 回复 }) => {
                    if 回复.is_closed() { continue; }
                    if !空位模式 || 待入队事件.is_some() || 待发送事件.len() >= 事件积压上限 {
                        let _ = 回复.send(Err(连接错误::事件积压));
                        continue;
                    }
                    if !加入事件(&mut 待发送事件, &事件额度, &mut 事件序号, AppServerEvent::Message(Value::Null)) {
                        let _ = 回复.send(Err(连接错误::事件积压));
                        continue;
                    }
                    空位.lock().expect("event slots").insert(事件序号);
                    let _ = 回复.send(Ok(事件序号));
                }
                Some(命令::回复服务端 { 编号, 内容, 回复 }) => {
                    if 流已结束 {
                        let _ = 回复.send(Err(连接错误::已断开));
                        continue;
                    }
                    if 回复.is_closed() {
                        continue;
                    }
                    if !待处理服务端请求.remove(&编号.to_string()) {
                        let _ = 回复.send(Err(连接错误::服务端请求不存在));
                        continue;
                    }
                    let 消息 = match 内容 {
                        服务端回复::结果(结果) => json!({ "id": 编号, "result": 结果 }),
                        服务端回复::错误 { 代码, 消息, 数据 } => {
                            let mut 错误 = json!({ "code": 代码, "message": 消息 });
                            if let Some(数据) = 数据 { 错误["data"] = 数据; }
                            json!({ "id": 编号, "error": 错误 })
                        }
                    };
                    let 结果 = 写入并处理!(&消息, '连接循环, None);
                    if 结果.is_err() { let _ = 回复.send(Err(连接错误::已断开)); break; }
                    let _ = 回复.send(Ok(()));
                }
                None => break,
            }},
            许可 = 事件发送.reserve(), if !待发送事件.is_empty() => {
                let Ok(许可) = 许可 else { break };
                let 事件 = 待发送事件.pop_front().expect("pending event");
                许可.send(事件);
                if 流已结束 && 待发送事件.is_empty() { break; }
            },
            许可 = 事件额度.clone().acquire_many_owned(待入队事件.as_ref().map(|(_, 预算)| *预算).unwrap_or(0) as u32), if !流已结束 && !准备读取 && 待入队事件.is_some() && 待发送事件.len() < 事件积压上限 - 1 => {
                match 许可 { Ok(许可) => { drop(许可); 准备读取 = true; }, Err(_) => break }
            },
            _ = async { tokio::time::sleep_until(消费截止.expect("deadline")).await }, if 消费截止.is_some() => {
                事件溢出 = true; break;
            },
            事件 = async { if let Some((事件, _)) = 待入队事件.take() { Ok(事件) } else { 进程.next_event().await } }, if !流已结束 && 待发送事件.len() < 事件积压上限 - 1 && (待入队事件.is_none() || 准备读取) => {
                准备读取 = false;
                if let Ok(项) = &事件 {
                    let 预算 = 读取事件预算(项);
                    if 事件额度.available_permits() < 预算 {
                        待入队事件 = 事件.ok().map(|事件| (事件, 预算));
                        continue;
                    }
                }
                match 事件 {
                Ok(事件 @ (AppServerEvent::Response(_) | AppServerEvent::ServerRequest(_))) => {
                    let mut 处理 = 事件处理 { 待回复: &mut 待回复, 已取消: &mut 已取消请求, 待处理服务端: &mut 待处理服务端请求, 客户端编号: &客户端编号, 待确认: None, 序号: &mut 事件序号, 额度: &事件额度, 溢出: &mut 事件溢出, 空位模式, 空位: &空位 };
                    if 处理.处理(&mut 待发送事件, 事件, 0).is_err() { break; }
                }
                Ok(事件) => {
                    if let AppServerEvent::Notification(消息) = &事件
                        && 消息.get("method").and_then(Value::as_str) == Some("serverRequest/resolved")
                        && let Some(编号) = 消息.pointer("/params/requestId")
                    {
                        待处理服务端请求.remove(&编号.to_string());
                    }
                    if matches!(事件, AppServerEvent::StdoutClosed) {
                        流已结束 = true;
                        等待清理后的退出状态 = true;
                        待回复.clear();
                        if !加入事件(&mut 待发送事件, &事件额度, &mut 事件序号, 事件) { 事件溢出 = true; break; }
                        // stdout 关闭可能先于正常退出；短暂等待真实退出码，再回收仍存活的进程树。
                        let 状态 = tokio::time::timeout(std::time::Duration::from_millis(250), async {
                            loop {
                                if let Some(状态) = 进程.try_wait().await? { break Ok::<_, super::app_server::AppServerError>(状态); }
                                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                            }
                        }).await;
                        if let Ok(Ok(状态)) = 状态 {
                            等待清理后的退出状态 = false;
                            if !加入事件(&mut 待发送事件, &事件额度, &mut 事件序号, AppServerEvent::Exited(状态)) {
                                事件溢出 = true; break;
                            }
                        }
                        continue;
                    }
                    if matches!(事件, AppServerEvent::Exited(_)) {
                        流已结束 = true;
                        待回复.clear();
                    }
                    if !加入事件(&mut 待发送事件, &事件额度, &mut 事件序号, 事件) { 事件溢出 = true; break; }
                },
                Err(_) => break,
            }},
            _ = 事件发送.closed() => break,
        }
    }
    // 关闭时不能丢弃已作为内部响应水位发布的暂存事件。
    if 空位模式 && !暂存事件.is_empty() {
        标记首项空位(&mut 暂存事件, &客户端编号, &空位);
        待发送事件.append(&mut 暂存事件);
    }
    if 事件溢出 {
        for (_, 回复) in 待回复.drain() {
            if let 待处理回复::内部(回复) | 待处理回复::有序(_, 回复) = 回复 {
                let _ = 回复.send(Err(连接错误::事件积压));
            }
        }
    }
    drop(待回复);
    // 已取得许可的生产者可能尚未入队；有限等待后仍未交付的屏障保持未知。
    结束排队请求(&mut 命令接收, Duration::from_millis(250)).await;
    drop(命令接收);
    drop(关闭接收);
    let 报告 = 进程.清理报告().await;
    let 清理后的退出状态 = 等待清理后的退出状态.then_some(报告.root_status).flatten();
    let 清理结果 = 清理报告结果(&报告);
    // Windows 的 stdin 写入可能仍由 Tokio 后台阻塞任务持有；必须在 drop 前等待。
    let 写入已终结 = if 写入进行中 {
        matches!(
            tokio::time::timeout(Duration::from_secs(10), 进程.等待已派发写入()).await,
            Ok(Ok(()))
        )
    } else {
        false
    };
    let 进程退出状态 = 进程.取写入时退出状态();
    drop(进程);
    清理发送.send_replace(Some(报告));
    // 未确认时 sender 被丢弃，接收方必须将其视为未知。
    if let Some(屏障) = 活动写入屏障.take()
        && 写入已终结
    {
        let _ = 屏障.send(写入终结::已派发写入结束且写端关闭);
    }
    if let Some(回复) = 关闭回复 {
        let _ = 回复.send(清理结果);
    }
    // 已发布的响应水位可能覆盖内部队列；进程回收后仍按序交付这些事件。
    while let Some(事件) = 待发送事件.pop_front() {
        if 事件发送.send(事件).await.is_err() {
            return;
        }
    }
    if let Some((事件, 预算)) = 待入队事件
        && !matches!(事件, AppServerEvent::Response(_))
    {
        let 许可 = tokio::select! {
            许可 = 事件额度.clone().acquire_many_owned(预算 as u32) => match 许可 {
                Ok(许可) => 许可,
                Err(_) => return,
            },
            _ = 事件发送.closed() => return,
        };
        let Some(下一序号) = 事件序号.checked_add(1) else {
            return;
        };
        事件序号 = 下一序号;
        if 事件发送.send((事件序号, 事件, 许可)).await.is_err() {
            return;
        }
    }
    // 已读取事件先排空；清理取得的状态可能来自终止，不代表进程树已确认。
    if let Some(状态) = 进程退出状态.or(清理后的退出状态)
        && 加入事件(
            &mut 待发送事件,
            &事件额度,
            &mut 事件序号,
            AppServerEvent::Exited(状态),
        )
        && let Some(事件) = 待发送事件.pop_front()
    {
        let _ = 事件发送.send(事件).await;
    }
}

async fn 结束排队请求(命令接收: &mut mpsc::Receiver<命令>, 期限: Duration) {
    命令接收.close();
    let 排空 = async {
        while let Some(命令) = 命令接收.recv().await {
            if let 命令::请求 {
                写入跟踪: Some(跟踪),
                ..
            } = 命令
            {
                let _ = 跟踪.终结.send(写入终结::未发送);
            }
        }
    };
    let _ = tokio::time::timeout(期限, 排空).await;
}

// 活跃请求与已取消编号分别受限；上游结果未知，不重放请求。
fn 回收已取消内部请求(
    待回复: &mut HashMap<u64, 待处理回复>,
    已取消: &mut HashSet<u64>,
) -> bool {
    let 已关闭: Vec<u64> = 待回复
        .iter()
        .filter_map(|(编号, 回复)| {
            matches!(回复, 待处理回复::内部(回复) | 待处理回复::有序(_, 回复) if 回复.is_closed())
                .then_some(*编号)
        })
        .collect();
    if 已关闭.len() > 已取消请求上限.saturating_sub(已取消.len()) {
        return false;
    }
    for 编号 in 已关闭 {
        待回复.remove(&编号);
        已取消.insert(编号);
    }
    true
}

fn 加入事件(
    队列: &mut VecDeque<(u64, AppServerEvent, OwnedSemaphorePermit)>,
    额度: &Arc<Semaphore>,
    序号: &mut u64,
    事件: AppServerEvent,
) -> bool {
    let 字节 = match &事件 {
        AppServerEvent::Notification(值)
        | AppServerEvent::ServerRequest(值)
        | AppServerEvent::Response(值)
        | AppServerEvent::Message(值) => match serde_json::to_vec(值) {
            Ok(编码) => 编码.len(),
            Err(_) => return false,
        },
        AppServerEvent::Stderr(值) => 值.len(),
        _ => 0,
    };
    if 队列.len() >= 事件积压上限 || 字节 > 事件积压字节上限 {
        return false;
    }
    let Ok(许可) = Arc::clone(额度).try_acquire_many_owned(字节 as u32) else {
        return false;
    };
    let Some(下一序号) = 序号.checked_add(1) else {
        return false;
    };
    *序号 = 下一序号;
    队列.push_back((下一序号, 事件, 许可));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::app_server::tests::test_app_server;

    #[tokio::test]
    async fn 原始请求被拒绝前不派发写入() {
        let mut 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let 记录 = Arc::new(Mutex::new(Vec::new()));
        进程.写入记录测试钩子 = Some(记录.clone());
        let (连接, _事件) = Codex连接::启动(进程);

        for 编号 in 0..外部待回复上限 {
            连接
                .发送原始可取消(json!({"id": 编号, "method": "test/request"}))
                .await
                .unwrap();
        }
        assert_eq!(记录.lock().unwrap().len(), 外部待回复上限);
        assert!(matches!(
            连接
                .发送原始可取消(json!({"id": 33, "method": "test/rejected"}))
                .await,
            Err(连接错误::请求过多)
        ));
        assert!(matches!(
            连接
                .发送原始可取消(
                    json!({"id": "x".repeat(客户端编号字节上限 + 1), "method": "test/oversized"})
                )
                .await,
            Err(连接错误::客户端消息无效)
        ));
        let 已写 = 记录.lock().unwrap().clone();
        assert_eq!(已写.len(), 外部待回复上限);
        assert!(已写.iter().all(|消息| 消息["method"] == "test/request"));
        let _ = 连接.关闭().await;
    }
    use std::time::Duration;

    type 竞争闸门 = (bool, oneshot::Sender<()>, oneshot::Receiver<()>);
    static 写入竞争闸门: std::sync::OnceLock<Mutex<HashMap<String, 竞争闸门>>> =
        std::sync::OnceLock::new();
    static 测试暂存完成: Mutex<Option<oneshot::Sender<()>>> = Mutex::new(None);

    pub(super) fn 通知测试暂存完成() {
        if let Some(发送) = 测试暂存完成.lock().unwrap().take() {
            let _ = 发送.send(());
        }
    }

    pub(super) async fn 等待写入竞争闸门(方法: &str, 已开始: bool) {
        let 闸门 = {
            let mut 表 = 写入竞争闸门.get_or_init(Default::default).lock().unwrap();
            if 表.get(方法).is_some_and(|项| 项.0 == 已开始) {
                表.remove(方法)
            } else {
                None
            }
        };
        if let Some((_, 到达, 放行)) = 闸门 {
            let _ = 到达.send(());
            let _ = 放行.await;
        }
    }

    #[tokio::test]
    async fn 有序撤销与写入启动原子竞争() {
        for 写入先行 in [false, true] {
            let 方法 = if 写入先行 {
                "test/race-after"
            } else {
                "test/race-before"
            };
            let (到达, 等待到达) = oneshot::channel();
            let (放行, 等待放行) = oneshot::channel();
            assert!(
                写入竞争闸门
                    .get_or_init(Default::default)
                    .lock()
                    .unwrap()
                    .insert(方法.into(), (写入先行, 到达, 等待放行))
                    .is_none()
            );
            let 进程 = test_app_server(
                r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/seen"}'); Start-Sleep -Seconds 60"#,
                r#"IFS= read -r a; printf '%s\n' '{"method":"fixture/seen"}'; exec sleep 60"#,
            ).await;
            let (连接, mut 流) = Codex连接::启动带空位(进程);
            let (_, mut 请求, 屏障) = 连接.发起有序内部请求(方法, json!({})).unwrap();
            tokio::time::timeout(Duration::from_secs(10), 等待到达)
                .await
                .unwrap()
                .unwrap();
            请求.取消();
            let mut 写入 = Box::pin(屏障.等待());
            assert!(
                tokio::time::timeout(Duration::from_millis(100), &mut 写入)
                    .await
                    .is_err()
            );
            放行.send(()).unwrap();
            let 结果 = tokio::time::timeout(Duration::from_secs(10), 写入)
                .await
                .unwrap()
                .unwrap();
            if 写入先行 {
                assert_eq!(结果, 写入终结::已写完整帧);
                let (_, 项) = tokio::time::timeout(Duration::from_secs(10), 流.recv有序项())
                    .await
                    .unwrap()
                    .unwrap();
                assert!(
                    matches!(项, 连接流项::事件(AppServerEvent::Notification(v)) if v["method"] == "fixture/seen")
                );
            } else {
                assert_eq!(结果, 写入终结::未发送);
                assert!(
                    tokio::time::timeout(Duration::from_millis(200), 流.recv有序项())
                        .await
                        .is_err()
                );
            }
            let _ = 连接.关闭().await;
        }
    }

    #[tokio::test]
    async fn 有序响应等待应用期间保留字节额度() {
        let 额度 = Arc::new(Semaphore::new(64));
        let 许可 = 额度.clone().acquire_many_owned(48).await.unwrap();
        let (发送, 接收) = mpsc::channel(1);
        let 空位 = Arc::new(Mutex::new(HashSet::from([1])));
        let 注册表 = Arc::new(Mutex::new(HashMap::from([(
            7,
            Arc::new(AtomicU8::new(写入完成)),
        )])));
        let mut 流 = Codex事件接收器(接收, Arc::new(Mutex::new(HashSet::new())), 空位, 注册表);
        发送
            .send((
                1,
                AppServerEvent::Message(json!({"id":7,"result":{}})),
                许可,
            ))
            .await
            .unwrap();
        let Some((1, 连接流项::有序响应 { 响应, .. })) = 流.recv有序项().await else {
            panic!("missing ordered response")
        };
        assert_eq!(额度.available_permits(), 16);
        drop(响应);
        assert_eq!(额度.available_permits(), 64);
    }

    #[tokio::test]
    async fn 本地屏障位于已编号通知之后() {
        let 进程 = test_app_server(
            r#"for($i=0;$i -lt 10;$i++){[Console]::Out.WriteLine('{"method":"old"}')}; $r=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$r.id+',"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"i=0; while [ "$i" -lt 10 ]; do printf '%s\n' '{"method":"old"}'; i=$((i+1)); done; IFS= read -r r; printf '%s\n' '{"id":1,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 流) = Codex连接::启动带空位(进程);
        let 响应 = 连接.请求带事件水位("probe", json!({})).await.unwrap();
        assert_eq!(响应.事件水位, 10);
        let 屏障 = 连接.本地屏障().await.unwrap();
        assert_eq!(屏障, 11);
        for 序号 in 1..=10 {
            assert!(
                matches!(流.recv有序项().await, Some((n, 连接流项::事件(AppServerEvent::Notification(_)))) if n == 序号)
            );
        }
        assert!(matches!(流.recv有序项().await, Some((11, 连接流项::空位))));
        let _ = 连接.关闭().await;
    }

    #[tokio::test]
    async fn 有序响应接近上游大小上限仍可交付() {
        let 进程 = test_app_server(
            r#"$r=[Console]::In.ReadLine()|ConvertFrom-Json; $data='x' * 8388583; [Console]::Out.WriteLine('{"id":'+$r.id+',"result":"'+$data+'"}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r r; printf '{"id":1,"result":"'; head -c 8388583 /dev/zero | tr '\0' x; printf '"}\n'; exec sleep 60"#,
        ).await;
        let (连接, mut 流) = Codex连接::启动带空位(进程);
        连接.有序编号.store(u64::MAX - 1, Ordering::Relaxed);
        let (标识, _请求, 屏障) = 连接.发起有序内部请求("large", json!({})).unwrap();
        assert_eq!(屏障.等待().await.unwrap(), 写入终结::已写完整帧);
        let Some((
            1,
            连接流项::有序响应 {
                标识: 实际,
                mut 响应,
                确认,
                ..
            },
        )) = tokio::time::timeout(Duration::from_secs(30), 流.recv有序项())
            .await
            .unwrap()
        else {
            panic!("large response missing")
        };
        assert_eq!(实际, 标识);
        assert_eq!(
            响应.尝试应用().unwrap()["result"].as_str().unwrap().len(),
            8388583
        );
        let _ = 确认.send(true);
        let _ = 连接.关闭().await;
    }

    #[tokio::test]
    async fn 有序提前响应遇关闭写入失败不可应用() {
        let 进程 = test_app_server(
            r#"$s=[Console]::OpenStandardInput(); $b=New-Object byte[] 4096; $n=$s.Read($b,0,$b.Length); if($n -le 0){exit 2}; [Console]::Out.WriteLine('{"id":1,"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"id":1,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 流) = Codex连接::启动带空位(进程);
        let (_, _请求, 屏障) = 连接
            .发起有序内部请求("large", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
            .unwrap();
        let Some((
            1,
            连接流项::有序响应 {
                mut 响应, 确认, ..
            },
        )) = tokio::time::timeout(Duration::from_secs(10), 流.recv有序项())
            .await
            .unwrap()
        else {
            panic!("early response missing")
        };
        assert!(响应.尝试应用().is_none());
        let _ = tokio::time::timeout(Duration::from_secs(20), 连接.关闭())
            .await
            .expect("close blocked");
        assert!(!matches!(屏障.等待().await, Ok(写入终结::已写完整帧)));
        assert!(响应.尝试应用().is_none());
        let _ = 确认.send(false);
    }

    #[tokio::test]
    async fn 有序内部响应在通知之间交付并支持一次确认() {
        let 进程 = test_app_server(
            r#"$req=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"before"}'); [Console]::Out.WriteLine('{"id":'+$req.id+',"result":{"ok":true}}'); [Console]::Out.WriteLine('{"method":"after"}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r req; printf '%s\n' '{"method":"before"}' '{"id":1,"result":{"ok":true}}' '{"method":"after"}'; exec sleep 60"#,
        ).await;
        let (连接, mut 流) = Codex连接::启动带空位(进程);
        let (标识, _请求, 屏障) = 连接.发起有序内部请求("probe", json!({})).unwrap();
        assert!(matches!(屏障.等待().await.unwrap(), 写入终结::已写完整帧));
        assert!(
            matches!(流.recv有序项().await, Some((1, 连接流项::事件(AppServerEvent::Notification(v)))) if v["method"] == "before")
        );
        let Some((
            2,
            连接流项::有序响应 {
                标识: 收到标识,
                mut 响应,
                确认,
                完成,
            },
        )) = 流.recv有序项().await
        else {
            panic!("ordered response missing")
        };
        assert_eq!(收到标识, 标识);
        assert_eq!(响应.尝试应用().unwrap()["result"], json!({"ok":true}));
        确认.send(true).unwrap();
        assert!(完成.await.unwrap());
        assert!(
            matches!(流.recv有序项().await, Some((3, 连接流项::事件(AppServerEvent::Notification(v)))) if v["method"] == "after")
        );
        let _ = 连接.关闭().await;
    }

    #[tokio::test]
    async fn 有序响应确认丢弃和关闭不会等待消费者() {
        let 进程 = test_app_server(
            r#"$req=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$req.id+',"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r req; printf '%s\n' '{"id":1,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 流) = Codex连接::启动带空位(进程);
        let (_, _请求, 屏障) = 连接.发起有序内部请求("probe", json!({})).unwrap();
        assert_eq!(屏障.等待().await.unwrap(), 写入终结::已写完整帧);
        let Some((1, 连接流项::有序响应 { 确认, 完成, .. })) = 流.recv有序项().await
        else {
            panic!("ordered response missing")
        };
        tokio::time::timeout(Duration::from_secs(10), 连接.关闭())
            .await
            .expect("关闭等待了响应确认")
            .ok();
        drop(确认);
        assert!(完成.await.is_err());
    }

    #[tokio::test]
    async fn 有序请求入队前注册受限且取消释放名额() {
        let (命令, _接收) = mpsc::channel(1);
        let (关闭请求, _) = mpsc::channel(1);
        let (_清理发送, 清理结果) = watch::channel(None);
        let 连接 = Codex连接 {
            命令,
            关闭请求,
            清理结果,
            有序编号: Arc::new(AtomicU64::new(1)),
            空位模式: true,
            有序注册表: Arc::new(Mutex::new(HashMap::new())),
        };
        let mut 请求 = Vec::new();
        for _ in 0..待回复上限 {
            请求.push(连接.发起有序内部请求("probe", json!({})).unwrap().1);
        }
        assert!(matches!(
            连接.发起有序内部请求("probe", json!({})),
            Err(连接错误::请求过多)
        ));
        请求.pop().unwrap().取消();
        assert!(连接.发起有序内部请求("probe", json!({})).is_ok());
    }

    #[tokio::test]
    async fn 有序请求入队前取消不写帧且标识不复用() {
        let (命令, mut 接收) = mpsc::channel(1);
        let (关闭请求, _) = mpsc::channel(1);
        let (_清理发送, 清理结果) = watch::channel(None);
        let (占位回复, _占位接收) = oneshot::channel();
        命令
            .try_send(命令::请求 {
                方法: "placeholder".into(),
                参数: json!({}),
                回复: 占位回复,
                写入跟踪: None,
                有序标识: None,
            })
            .unwrap_or_else(|_| panic!("queue"));
        let 连接 = Codex连接 {
            命令,
            关闭请求,
            清理结果,
            有序编号: Arc::new(AtomicU64::new(1)),
            空位模式: true,
            有序注册表: Arc::new(Mutex::new(HashMap::new())),
        };
        let (首个, mut 响应, 屏障) = 连接.发起有序内部请求("cancelled", json!({})).unwrap();
        响应.取消();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), 屏障.等待())
                .await
                .unwrap()
                .unwrap(),
            写入终结::未发送
        );
        assert!(matches!(接收.try_recv(), Ok(命令::请求 { .. })));
        let (下个, mut 响应, 屏障) = 连接.发起有序内部请求("cancelled", json!({})).unwrap();
        assert_ne!(首个, 下个);
        响应.取消();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), 屏障.等待())
                .await
                .unwrap()
                .unwrap(),
            写入终结::未发送
        );
        assert!(matches!(
            接收.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn 有序请求取消后迟到响应不污染新请求() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine() | ConvertFrom-Json; $b=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$a.id+',"result":{"old":true}}'); [Console]::Out.WriteLine('{"id":'+$b.id+',"result":{"new":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; IFS= read -r b; printf '%s\n' '{"id":1,"result":{"old":true}}' '{"id":2,"result":{"new":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 流) = Codex连接::启动带空位(进程);
        let (_, mut 旧请求, 旧屏障) = 连接.发起有序内部请求("old", json!({})).unwrap();
        assert_eq!(旧屏障.等待().await.unwrap(), 写入终结::已写完整帧);
        旧请求.取消();
        let (新标识, _新请求, 新屏障) = 连接.发起有序内部请求("new", json!({})).unwrap();
        assert_eq!(新屏障.等待().await.unwrap(), 写入终结::已写完整帧);
        let Some((
            1,
            连接流项::有序响应 {
                标识,
                mut 响应,
                确认,
                完成,
            },
        )) = 流.recv有序项().await
        else {
            panic!("ordered response missing")
        };
        assert_eq!(标识, 新标识);
        assert_eq!(响应.尝试应用().unwrap()["result"], json!({"new":true}));
        确认.send(false).unwrap();
        assert!(!完成.await.unwrap());
        let _ = 连接.关闭().await;
    }

    #[tokio::test]
    async fn 有序请求取消后无新命令的迟到响应不可应用() {
        let 进程 = test_app_server(
            r#"$req=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"ready"}'); Start-Sleep -Seconds 1; [Console]::Out.WriteLine('{"id":'+$req.id+',"result":{"late":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r req; printf '%s\n' '{"method":"ready"}'; sleep 1; printf '%s\n' '{"id":1,"result":{"late":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 流) = Codex连接::启动带空位(进程);
        let (_, mut 请求, 屏障) = 连接.发起有序内部请求("probe", json!({})).unwrap();
        assert_eq!(屏障.等待().await.unwrap(), 写入终结::已写完整帧);
        assert!(matches!(
            流.recv有序项().await,
            Some((1, 连接流项::事件(AppServerEvent::Notification(_))))
        ));
        请求.取消();
        let Some((
            2,
            连接流项::有序响应 {
                mut 响应,
                确认,
                完成,
                ..
            },
        )) = tokio::time::timeout(Duration::from_secs(10), 流.recv有序项())
            .await
            .unwrap()
        else {
            panic!("late ordered response missing")
        };
        assert!(响应.尝试应用().is_none());
        确认.send(false).unwrap();
        assert!(!完成.await.unwrap());
        let _ = 连接.关闭().await;
    }

    #[tokio::test]
    async fn 有序响应写入未终结前不可应用且取消后仍不可应用() {
        let 进程 = test_app_server(
            r#"$stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $n=$stream.Read($buffer,0,$buffer.Length); if ($n -le 0) { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"early":true}}'); Start-Sleep -Seconds 2; $reader=[IO.StreamReader]::new($stream); $null=$reader.ReadLine(); Start-Sleep -Seconds 60"#,
            r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"id":1,"result":{"early":true}}'; sleep 2; IFS= read -r rest; exec sleep 60"#,
        ).await;
        let (连接, mut 流) = Codex连接::启动带空位(进程);
        let (_, mut 请求, 屏障) = 连接
            .发起有序内部请求("large", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
            .unwrap();
        let Some((
            1,
            连接流项::有序响应 {
                mut 响应,
                确认,
                完成,
                ..
            },
        )) = tokio::time::timeout(Duration::from_secs(10), 流.recv有序项())
            .await
            .unwrap()
        else {
            panic!("early response missing")
        };
        assert!(响应.尝试应用().is_none());
        请求.取消();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(15), 屏障.等待())
                .await
                .unwrap()
                .unwrap(),
            写入终结::已写完整帧
        );
        assert!(响应.尝试应用().is_none());
        确认.send(false).unwrap();
        assert!(!完成.await.unwrap());
        let _ = 连接.关闭().await;
    }

    // Keep any bytes read past the first newline for the next JSON-RPC frame.
    #[cfg(windows)]
    const WINDOWS_READ_REMAINDER: &str = "$input_stream=if($null -ne $stdin){$stdin}else{$stream}; $reader=[IO.StreamReader]::new($input_stream); $null=$reader.ReadLine();";

    fn windows_read_remainder() -> &'static str {
        #[cfg(windows)]
        {
            WINDOWS_READ_REMAINDER
        }
        #[cfg(not(windows))]
        {
            ""
        }
    }

    #[tokio::test]
    async fn 写入阻塞期间根进程退出保留通知和真实退出码() {
        验证写入中退出(false, false).await;
    }

    #[tokio::test]
    async fn 未确认提前响应后的通知和退出保持顺序() {
        验证写入中退出(true, false).await;
    }

    #[tokio::test]
    async fn 写入被关闭时保留未确认响应之后的通知() {
        let (已暂存, 等待暂存) = oneshot::channel();
        assert!(测试暂存完成.lock().unwrap().replace(已暂存).is_none());
        let 进程 = test_app_server(
            r#"$s=[Console]::OpenStandardInput(); $b=New-Object byte[] 4096; $n=0; while($n -lt 4096){$n += $s.Read($b,$n,4096-$n)}; [Console]::Out.WriteLine('{"id":1,"result":{}}'); [Console]::Out.WriteLine('{"method":"test/staged-before-close"}'); [Console]::Out.Flush(); Start-Sleep -Seconds 60"#,
            r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"id":1,"result":{}}' '{"method":"test/staged-before-close"}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 发送连接 = 连接.clone();
        let 发送 = tokio::spawn(async move {
            发送连接.发送原始(json!({"id":"client", "method":"big", "params":{"data":"x".repeat(2 * 1024 * 1024)}})).await
        });
        tokio::time::timeout(Duration::from_secs(10), 等待暂存)
            .await
            .unwrap()
            .unwrap();
        let 关闭连接 = 连接.clone();
        let 关闭 = tokio::spawn(async move { 关闭连接.关闭().await });
        let 通知 = tokio::time::timeout(Duration::from_secs(20), async {
            while let Some((_, 项)) = 事件.recv有序项().await {
                if let 连接流项::事件(AppServerEvent::Notification(v)) = 项
                    && v["method"] == "test/staged-before-close"
                {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap();
        assert!(通知);
        assert!(发送.await.unwrap().is_err());
        let _ = 关闭.await.unwrap();
    }

    #[tokio::test]
    async fn 提前响应空位后仍按连续水位交付退出() {
        验证写入中退出(true, true).await;
    }

    async fn 验证写入中退出(提前响应: bool, 空位模式: bool) {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-write-exit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        if 提前响应 {
            std::fs::write(目录.join("early-response"), b"1").unwrap();
        }
        let 程序 = 目录.join(format!("upstream{}", std::env::consts::EXE_SUFFIX));
        let 源码 = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/write_exit_upstream.rs");
        assert!(
            std::process::Command::new("rustc")
                .arg(&源码)
                .arg("-o")
                .arg(&程序)
                .status()
                .unwrap()
                .success()
        );
        let 进程 = AppServerProcess::spawn(&程序, &目录, None).await.unwrap();
        let (连接, mut 事件) = if 空位模式 {
            Codex连接::启动带空位(进程)
        } else {
            Codex连接::启动(进程)
        };
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv有序项()).await.unwrap(), Some((1, 连接流项::事件(AppServerEvent::Notification(v)))) if v["method"] == "ready")
        );
        let (mut 响应, 屏障, 外部) = if 提前响应 {
            let 发送连接 = 连接.clone();
            let 任务 = tokio::spawn(async move {
                发送连接.发送原始(json!({"id":"client", "method":"big", "params":{"data": "x".repeat(2 * 1024 * 1024)}})).await
            });
            (None, None, Some(任务))
        } else {
            let (响应, 屏障) =
                连接.发起内部请求("big", json!({"data": "x".repeat(2 * 1024 * 1024)}));
            (Some(响应), Some(屏障), None)
        };
        let mut 收到通知 = false;
        let mut 退出次数 = 0;
        let mut 水位 = 1;
        let mut 空位数 = 0;
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some((序号, 项)) = 事件.recv有序项().await {
                assert_eq!(序号, 水位 + 1);
                水位 = 序号;
                let 事件 = match 项 {
                    连接流项::空位 => {
                        空位数 += 1;
                        continue;
                    }
                    连接流项::事件(事件) => 事件,
                    连接流项::有序响应 { .. } => panic!("unexpected ordered response"),
                };
                match 事件 {
                    AppServerEvent::Notification(v) if v["method"] == "before-exit" => {
                        收到通知 = true
                    }
                    AppServerEvent::Exited(状态) => {
                        assert!(收到通知, "退出事件越过前序通知");
                        assert_eq!(状态.code(), Some(7));
                        退出次数 += 1;
                    }
                    AppServerEvent::Response(_) => panic!("未确认的提前响应不能交付"),
                    _ => {}
                }
            }
        })
        .await
        .expect("事件流未结束");
        assert!(收到通知);
        assert_eq!(空位数, usize::from(空位模式));
        assert_eq!(退出次数, 1, "必须恰好交付一次真实退出状态");
        if let Some(响应) = 响应.as_mut() {
            assert!(响应.等待().await.is_err());
        }
        if let Some(屏障) = 屏障 {
            assert!(!matches!(屏障.等待().await, Ok(写入终结::已写完整帧)));
        }
        if let Some(外部) = 外部 {
            assert!(外部.await.unwrap().is_err());
        }
        let 报告 = 连接.清理报告().await.unwrap();
        assert_eq!(报告.root_status.and_then(|状态| 状态.code()), Some(7));
        assert!(matches!(
            报告.tree,
            TreeCleanup::Unknown { .. } | TreeCleanup::Failed { .. }
        ));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 写入阻塞期间标准输出关闭后交付清理取得的根状态() {
        验证写入中关闭标准输出(false, false).await;
    }

    #[tokio::test]
    async fn 写入阻塞时标准输出关闭保留提前响应之后的顺序() {
        验证写入中关闭标准输出(true, false).await;
    }

    #[tokio::test]
    async fn 写入阻塞时标准输出关闭保留空位之后的顺序() {
        验证写入中关闭标准输出(true, true).await;
    }

    async fn 验证写入中关闭标准输出(提前响应: bool, 空位模式: bool) {
        static 目录序号: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-write-stdout-close-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            目录序号.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
        ));
        std::fs::create_dir(&目录).unwrap();
        if 提前响应 {
            std::fs::write(目录.join("early-response"), b"1").unwrap();
        }
        let 程序 = 目录.join(format!("upstream{}", std::env::consts::EXE_SUFFIX));
        let 源码 = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/write_stdout_close_upstream.rs");
        assert!(
            std::process::Command::new("rustc")
                .arg(&源码)
                .arg("-o")
                .arg(&程序)
                .status()
                .unwrap()
                .success()
        );
        let 进程 = AppServerProcess::spawn(&程序, &目录, None).await.unwrap();
        let (连接, mut 事件) = if 空位模式 {
            Codex连接::启动带空位(进程)
        } else {
            Codex连接::启动(进程)
        };
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv有序项()).await.unwrap(), Some((1, 连接流项::事件(AppServerEvent::Notification(v)))) if v["method"] == "ready")
        );
        let (mut 响应, 屏障, 外部) = if 提前响应 {
            let 发送连接 = 连接.clone();
            let 任务 = tokio::spawn(async move {
                发送连接.发送原始(json!({"id":"client", "method":"big", "params":{"data": "x".repeat(2 * 1024 * 1024)}})).await
            });
            (None, None, Some(任务))
        } else {
            let (响应, 屏障) =
                连接.发起内部请求("big", json!({"data": "x".repeat(2 * 1024 * 1024)}));
            (Some(响应), Some(屏障), None)
        };
        let mut 收到通知 = false;
        let mut 退出次数 = 0;
        let mut stdout关闭次数 = 0;
        let mut 退出状态 = None;
        let mut 水位 = 1;
        let mut 空位数 = 0;
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some((序号, 项)) = 事件.recv有序项().await {
                assert_eq!(序号, 水位 + 1);
                水位 = 序号;
                let 事件 = match 项 {
                    连接流项::空位 => {
                        空位数 += 1;
                        continue;
                    }
                    连接流项::事件(事件) => 事件,
                    连接流项::有序响应 { .. } => panic!("unexpected ordered response"),
                };
                match 事件 {
                    AppServerEvent::Notification(v) if v["method"] == "before-close" => {
                        收到通知 = true
                    }
                    AppServerEvent::StdoutClosed => {
                        assert!(收到通知);
                        stdout关闭次数 += 1;
                    }
                    AppServerEvent::Exited(状态) => {
                        assert_eq!(stdout关闭次数, 1);
                        退出状态 = Some(状态);
                        assert!(收到通知, "退出事件越过前序通知");
                        退出次数 += 1;
                    }
                    AppServerEvent::Response(_) => panic!("未确认的提前响应不能交付"),
                    _ => {}
                }
            }
        })
        .await
        .expect("事件流未结束");
        let 报告 = 连接.清理报告().await.unwrap();
        assert!(收到通知);
        assert_eq!(空位数, usize::from(空位模式));
        assert_eq!(stdout关闭次数, 1, "必须交付一次标准输出关闭事件");
        assert_eq!(退出次数, 1, "必须恰好交付一次真实退出状态");
        if let Some(响应) = 响应.as_mut() {
            assert!(响应.等待().await.is_err());
        }
        if let Some(屏障) = 屏障 {
            assert!(!matches!(屏障.等待().await, Ok(写入终结::已写完整帧)));
        }
        if let Some(外部) = 外部 {
            assert!(外部.await.unwrap().is_err());
        }
        assert_eq!(报告.root_status, 退出状态);
        assert!(matches!(报告.tree, TreeCleanup::Unknown { .. }));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 标准输出关闭后的清理等待被关闭中断() {
        验证标准输出关闭后清理等待被中断(false, false).await;
        验证标准输出关闭后清理等待被中断(false, true).await;
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn 标准输出关闭后的清理等待被写入期限中断() {
        验证标准输出关闭后清理等待被中断(true, false).await;
        验证标准输出关闭后清理等待被中断(true, true).await;
    }

    #[cfg(windows)]
    async fn 验证标准输出关闭后清理等待被中断(超时: bool, 提前响应: bool) {
        static 目录序号: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-close-cancel-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            目录序号.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&目录).unwrap();
        if 提前响应 {
            std::fs::write(目录.join("early-response"), b"1").unwrap();
        }
        let 程序 = 目录.join("upstream.exe");
        let 源码 = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/write_stdout_close_upstream.rs");
        assert!(
            std::process::Command::new("rustc")
                .arg(&源码)
                .arg("-o")
                .arg(&程序)
                .status()
                .unwrap()
                .success()
        );
        let mut 进程 = AppServerProcess::spawn(&程序, &目录, None).await.unwrap();
        let (已进入, 进入) = oneshot::channel();
        let (放行, 等待放行) = std::sync::mpsc::channel();
        let (已中断, 中断) = oneshot::channel();
        let (已挂起, 挂起) = oneshot::channel();
        let (触发超时, 等待超时) = oneshot::channel();
        进程.清理等待已挂起测试钩子 = Some(已挂起);
        进程.标准输出关闭清理测试钩子 = Some((已进入, 等待放行));
        进程.写入结束测试钩子 = Some(已中断);
        if 超时 {
            进程.写入超时测试钩子 = Some(等待超时);
        }
        let (连接, mut 事件) = Codex连接::启动含消费期限(
            进程,
            Duration::from_secs(30),
            提前响应,
            Duration::from_secs(20),
        );
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv有序项()).await.unwrap(),
            Some((1, 连接流项::事件(AppServerEvent::Notification(v)))) if v["method"] == "ready")
        );
        let (mut 响应, 屏障, 外部) = if 提前响应 {
            let 发送连接 = 连接.clone();
            let 任务 = tokio::spawn(async move {
                发送连接.发送原始(json!({"id":"client", "method":"big", "params":{"data":"x".repeat(2 * 1024 * 1024)}})).await
            });
            (None, None, Some(任务))
        } else {
            let (响应, 屏障) =
                连接.发起内部请求("big", json!({"data":"x".repeat(2 * 1024 * 1024)}));
            (Some(响应), Some(屏障), None)
        };
        // 采集回调仅在读取 stdout EOF 后由 fail_stdout_closed 启动。
        tokio::time::timeout(Duration::from_secs(8), 进入)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(2), 挂起)
            .await
            .unwrap()
            .unwrap();
        let 关闭任务 = if 超时 {
            触发超时.send(()).expect("write timeout receiver closed");
            None
        } else {
            let 副本 = 连接.clone();
            Some(tokio::spawn(async move { 副本.关闭().await }))
        };
        // 此时快照线程仍被闸门阻塞；只有 close/期限能使写 future 返回。
        let 原因 = tokio::time::timeout(Duration::from_secs(6), 中断)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(原因, if 超时 { "timeout" } else { "close" });
        放行.send(()).unwrap();
        let mut 水位 = 1;
        let mut 项目 = Vec::new();
        let mut 状态 = None;
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some((序号, 项)) = 事件.recv有序项().await {
                assert_eq!(序号, 水位 + 1);
                水位 = 序号;
                match 项 {
                    连接流项::空位 => 项目.push("slot"),
                    连接流项::事件(AppServerEvent::Notification(v))
                        if v["method"] == "before-close" =>
                    {
                        项目.push("before")
                    }
                    连接流项::事件(AppServerEvent::StdoutClosed) => 项目.push("stdout"),
                    连接流项::事件(AppServerEvent::Exited(s)) => {
                        状态 = Some(s);
                        项目.push("exit");
                    }
                    连接流项::事件(AppServerEvent::Response(_)) => panic!("未确认响应被交付"),
                    _ => panic!("unexpected event"),
                }
            }
        })
        .await
        .expect("事件流未结束");
        assert_eq!(
            项目,
            if 提前响应 {
                vec!["slot", "before", "stdout", "exit"]
            } else {
                vec!["before", "stdout", "exit"]
            }
        );
        if let Some(mut 响应) = 响应.take() {
            assert!(响应.等待().await.is_err());
        }
        if let Some(屏障) = 屏障 {
            let 结果 = 屏障.等待().await;
            eprintln!(
                "barrier after {}: {结果:?}",
                if 超时 { "timeout" } else { "close" }
            );
            assert!(matches!(
                结果,
                Err(_) | Ok(写入终结::已派发写入结束且写端关闭)
            ));
        }
        if let Some(任务) = 外部 {
            assert!(任务.await.unwrap().is_err());
        }
        if let Some(任务) = 关闭任务 {
            assert!(matches!(任务.await.unwrap(), Ok(())));
        }
        let 报告 = 连接.清理报告().await.unwrap();
        assert!(状态.is_some());
        assert_eq!(报告.root_status, 状态);
        assert!(matches!(报告.tree, TreeCleanup::Unknown { .. }));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows夹具保留同次读取中的下一帧() {
        let 脚本 = r#"$bytes=[Text.Encoding]::UTF8.GetBytes("tail`n{""id"":7}`n"); $stream=[IO.MemoryStream]::new($bytes); READ_REMAINDER $next=$reader.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"next","params":{"id":'+$next.id+'}}'); Start-Sleep -Seconds 60"#
            .replace("READ_REMAINDER", WINDOWS_READ_REMAINDER);
        let 进程 = test_app_server(&脚本, "").await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 事件 = tokio::time::timeout(Duration::from_secs(10), 事件.recv())
            .await
            .unwrap();
        assert!(matches!(事件, Some(AppServerEvent::Notification(v)) if v["params"]["id"] == 7));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 外部超时取消回收名额并隔离复用编号的迟到响应() {
        let 进程 = test_app_server(
            r#"$first=[Console]::In.ReadLine() | ConvertFrom-Json; $second=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$first.id+',"result":{"which":"late"}}'); [Console]::Out.WriteLine('{"id":'+$second.id+',"result":{"which":"current"}}'); $barrier=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$barrier.id+',"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r first; IFS= read -r second; printf '%s\n' '{"id":1,"result":{"which":"late"}}' '{"id":2,"result":{"which":"current"}}'; IFS= read -r barrier; printf '%s\n' '{"id":3,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 旧令牌 = 连接
            .发送原始可取消(json!({"id":"reuse","method":"old"}))
            .await
            .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(30), 事件.recv())
                .await
                .is_err()
        );
        assert!(连接.取消外部请求(旧令牌).await.unwrap());
        let 新令牌 = 连接
            .发送原始可取消(json!({"id":"reuse","method":"new"}))
            .await
            .unwrap();
        assert_ne!(旧令牌, 新令牌);
        assert!(!连接.取消外部请求(旧令牌).await.unwrap());
        连接.请求("barrier", json!({})).await.unwrap();
        assert!(
            !连接.取消外部请求(新令牌).await.unwrap(),
            "响应已入队时不能丢弃客户端编号"
        );
        assert!(matches!(
            连接
                .发送原始(json!({"id":"reuse","method":"duplicate"}))
                .await,
            Err(连接错误::客户端消息无效)
        ));
        assert!(
            matches!(事件.recv().await, Some(AppServerEvent::Response(值)) if 值["id"] == "reuse" && 值["result"]["which"] == "current")
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(30), 事件.recv())
                .await
                .is_err()
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 取消令牌回收外部容量且不影响内部请求() {
        let 进程 = test_app_server(
            r#"for ($i=0; $i -lt 33; $i++) { $null=[Console]::In.ReadLine() }; $inner=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$inner.id+',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"i=0; while [ "$i" -lt 33 ]; do IFS= read -r request; i=$((i+1)); done; IFS= read -r inner; printf '%s\n' '{"id":34,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let mut 令牌 = Vec::new();
        for 编号 in 0..32 {
            令牌.push(
                连接
                    .发送原始可取消(json!({"id":编号,"method":"external"}))
                    .await
                    .unwrap(),
            );
        }
        assert!(matches!(
            连接
                .发送原始可取消(json!({"id":99,"method":"external"}))
                .await,
            Err(连接错误::请求过多)
        ));
        assert!(连接.取消外部请求(令牌[0]).await.unwrap());
        连接
            .发送原始可取消(json!({"id":99,"method":"external"}))
            .await
            .unwrap();
        assert_eq!(
            连接.请求("internal", json!({})).await.unwrap(),
            json!({"ok":true})
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 迟到响应隔离容量耗尽时关闭连接() {
        let 进程 = test_app_server(
            r#"while ($null -ne [Console]::In.ReadLine()) {}"#,
            r#"while IFS= read -r request; do :; done"#,
        )
        .await;
        let (连接, _事件) = Codex连接::启动(进程);
        for 编号 in 0..已取消请求上限 {
            let 令牌 = 连接
                .发送原始可取消(json!({"id":编号,"method":"external"}))
                .await
                .unwrap();
            assert!(连接.取消外部请求(令牌).await.unwrap());
        }
        let 令牌 = 连接
            .发送原始可取消(json!({"id":"last","method":"external"}))
            .await
            .unwrap();
        assert!(matches!(
            连接.取消外部请求(令牌).await,
            Err(连接错误::请求过多)
        ));
        assert!(matches!(
            连接.请求("after", json!({})).await,
            Err(连接错误::已断开)
        ));
    }

    #[tokio::test]
    async fn 溢出关闭仍交付已发布水位覆盖的事件() {
        let 进程 = test_app_server(
            r#"$req=[Console]::In.ReadLine(); for ($i=0; $i -lt 20; $i++) { [Console]::Out.WriteLine('{"method":"notice"}') }; [Console]::Out.WriteLine('{"id":1,"result":{}}'); for ($i=0; $i -lt 100; $i++) { [Console]::Out.WriteLine('{"method":"notice"}') }; Start-Sleep -Seconds 60"#,
            r#"IFS= read -r req; i=0; while [ "$i" -lt 20 ]; do printf '%s\n' '{"method":"notice"}'; i=$((i+1)); done; printf '%s\n' '{"id":1,"result":{}}'; i=0; while [ "$i" -lt 100 ]; do printf '%s\n' '{"method":"notice"}'; i=$((i+1)); done; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) =
            Codex连接::启动含消费期限(进程, 整帧写入期限, false, Duration::from_secs(2));
        let 响应 = tokio::time::timeout(
            Duration::from_secs(10),
            连接.请求带事件水位("target", json!({})),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(响应.事件水位, 20);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(matches!(
            连接.请求("after-overflow", json!({})).await,
            Err(连接错误::已断开 | 连接错误::事件积压)
        ));
        for 序号 in 1..=响应.事件水位 {
            let (实际, _) = tokio::time::timeout(Duration::from_secs(10), 事件.recv带序号())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(实际, 序号);
        }
    }

    #[tokio::test]
    async fn 外部编号在事件取出前保持占用并限制长度() {
        let 进程 = test_app_server(
            r#"$first=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$first.id+',"result":{}}'); $barrier=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$barrier.id+',"result":{}}'); $last=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$last.id+',"result":{}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r first; printf '%s\n' '{"id":1,"result":{}}'; IFS= read -r barrier; printf '%s\n' '{"id":2,"result":{}}'; IFS= read -r last; printf '%s\n' '{"id":3,"result":{}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        连接
            .发送原始(json!({"id":"same","method":"first"}))
            .await
            .unwrap();
        连接.请求("barrier", json!({})).await.unwrap();
        assert!(matches!(
            连接
                .发送原始(json!({"id":"same","method":"duplicate"}))
                .await,
            Err(连接错误::客户端消息无效)
        ));
        assert!(matches!(
            连接
                .发送原始(json!({"id":"x".repeat(4097),"method":"large"}))
                .await,
            Err(连接错误::客户端消息无效)
        ));
        assert!(
            matches!(事件.recv().await, Some(AppServerEvent::Response(值)) if 值["id"] == "same")
        );
        连接
            .发送原始(json!({"id":"same","method":"last"}))
            .await
            .unwrap();
        assert!(
            matches!(事件.recv().await, Some(AppServerEvent::Response(值)) if 值["id"] == "same")
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 非法审批错误不消费待处理登记() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"id":"approval","method":"approval"}'); $reply=[Console]::In.ReadLine() | ConvertFrom-Json; if ($reply.error.code -ne -1 -or $reply.error.message -ne 'no') { exit 2 }; [Console]::Out.WriteLine('{"method":"verified"}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"id":"approval","method":"approval"}'; IFS= read -r reply; case "$reply" in *'"code":-1'*'"message":"no"'*) ;; *) exit 2;; esac; printf '%s\n' '{"method":"verified"}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        assert!(matches!(
            事件.recv().await,
            Some(AppServerEvent::ServerRequest(_))
        ));
        for 错误 in [
            json!({}),
            json!({"code":1.5,"message":"no"}),
            json!({"code":-1,"message":1}),
        ] {
            assert!(matches!(
                连接.发送原始(json!({"id":"approval","error":错误})).await,
                Err(连接错误::客户端消息无效)
            ));
        }
        连接
            .发送原始(json!({"id":"approval","error":{"code":-1,"message":"no"}}))
            .await
            .unwrap();
        assert!(
            matches!(事件.recv().await, Some(AppServerEvent::Notification(值)) if 值["method"] == "verified")
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 外部请求满额仍保留内部请求容量() {
        let 进程 = test_app_server(
            r#"for ($external_request_count=0; $external_request_count -lt 32; $external_request_count++) { $null=[Console]::In.ReadLine() }; $internal_request=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$internal_request.id+',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"external_request_count=0; while [ "$external_request_count" -lt 32 ]; do IFS= read -r external_request; external_request_count=$((external_request_count+1)); done; IFS= read -r internal_request; printf '%s\n' '{"id":33,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        for 编号 in 0..32 {
            连接
                .发送原始(json!({"id":编号,"method":"external"}))
                .await
                .unwrap();
        }
        assert!(matches!(
            连接.发送原始(json!({"id":99,"method":"external"})).await,
            Err(连接错误::请求过多)
        ));
        assert_eq!(
            连接.请求("internal", json!({})).await.unwrap(),
            json!({"ok":true})
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 外部请求与内部请求共用连接并按序还原编号() {
        let 进程 = test_app_server(
            r#"$外部请求=[Console]::In.ReadLine() | ConvertFrom-Json; $内部请求=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"before"}'); [Console]::Out.WriteLine('{"id":' + $外部请求.id + ',"error":{"code":-1,"message":"rejected"}}'); [Console]::Out.WriteLine('{"method":"after"}'); [Console]::Out.WriteLine('{"id":' + $内部请求.id + ',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r external_request; IFS= read -r internal_request; printf '%s\n' '{"method":"before"}' '{"id":1,"error":{"code":-1,"message":"rejected"}}' '{"method":"after"}' '{"id":2,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        连接
            .发送原始(json!({"id":1,"method":"outer","params":{}}))
            .await
            .unwrap();
        assert!(matches!(
            连接.发送原始(json!({"id":1,"method":"duplicate"})).await,
            Err(连接错误::客户端消息无效)
        ));
        let 副本 = 连接.clone();
        let 内部 =
            tokio::spawn(async move { 副本.请求带事件水位("inner", json!({})).await.unwrap() });
        let 响应 = tokio::time::timeout(Duration::from_secs(10), 内部)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(响应.事件水位, 3);
        assert_eq!(响应.结果.unwrap(), json!({"ok":true}));
        let (_, 第一) = 事件.recv带序号().await.unwrap();
        let (_, 第二) = 事件.recv带序号().await.unwrap();
        let (_, 第三) = 事件.recv带序号().await.unwrap();
        assert!(matches!(第一, AppServerEvent::Notification(v) if v["method"] == "before"));
        assert!(
            matches!(第二, AppServerEvent::Response(v) if v == json!({"id":1,"error":{"code":-1,"message":"rejected"}}))
        );
        assert!(matches!(第三, AppServerEvent::Notification(v) if v["method"] == "after"));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 原始通知和审批回复保留服务端编号() {
        let 进程 = test_app_server(
            r#"$n=[Console]::In.ReadLine() | ConvertFrom-Json; if ($n.method -ne 'initialized') { exit 3 }; [Console]::Out.WriteLine('{"id":"approval-1","method":"approve"}'); $r=[Console]::In.ReadLine() | ConvertFrom-Json; if ($r.id -ne 'approval-1' -or $r.result.decision -ne 'accept') { exit 4 }; [Console]::Out.WriteLine('{"method":"approved"}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r n; case "$n" in *initialized*) ;; *) exit 3 ;; esac; printf '%s\n' '{"id":"approval-1","method":"approve"}'; IFS= read -r r; case "$r" in *approval-1*accept*) ;; *) exit 4 ;; esac; printf '%s\n' '{"method":"approved"}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        连接
            .发送原始(json!({"method":"initialized"}))
            .await
            .unwrap();
        let 请求 = tokio::time::timeout(Duration::from_secs(10), 事件.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(请求, AppServerEvent::ServerRequest(v) if v["id"] == "approval-1"));
        连接
            .发送原始(json!({"id":"approval-1","result":{"decision":"accept"}}))
            .await
            .unwrap();
        assert!(matches!(
            连接.发送原始(json!({"id":"approval-1","result":{}})).await,
            Err(连接错误::客户端消息无效)
        ));
        let 通知 = tokio::time::timeout(Duration::from_secs(10), 事件.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(通知, AppServerEvent::Notification(v) if v["method"] == "approved"));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 标准输出关闭后保留真实退出码和已发送响应() {
        let 进程 = test_app_server(
            r#"$r=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":' + $r.id + ',"result":{"ok":true}}'); exit 7"#,
            r#"IFS= read -r r; printf '%s\n' '{"id":1,"result":{"ok":true}}'; exit 7"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        连接
            .发送原始(json!({"id":"client","method":"probe"}))
            .await
            .unwrap();
        let mut 已响应 = false;
        let mut 退出码 = None;
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(项) = 事件.recv().await {
                match 项 {
                    AppServerEvent::Response(v) => {
                        已响应 = v["id"] == "client" && v["result"]["ok"] == true
                    }
                    AppServerEvent::Exited(status) => {
                        退出码 = status.code();
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(已响应);
        assert_eq!(退出码, Some(7));
        let 报告 = tokio::time::timeout(Duration::from_secs(10), 连接.清理报告())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(报告.root_status.and_then(|status| status.code()), Some(7));
        assert!(matches!(报告.tree, TreeCleanup::Unknown { .. }));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 标准输出先关闭时按序交付清理取得的根状态() {
        let 进程 = test_app_server(
            r#"Add-Type -TypeDefinition 'using System; using System.Runtime.InteropServices; public static class TestStdout { [DllImport("kernel32.dll")] public static extern IntPtr GetStdHandle(int n); [DllImport("kernel32.dll")] public static extern bool CloseHandle(IntPtr h); }'; [Console]::Out.WriteLine('{"method":"before"}'); [Console]::Out.Flush(); [void][TestStdout]::CloseHandle([TestStdout]::GetStdHandle(-11)); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"method":"before"}'; exec 1>&-; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let mut 顺序 = Vec::new();
        let mut 退出状态 = None;
        tokio::time::timeout(Duration::from_secs(20), async {
            while let Some((序号, 项)) = 事件.recv带序号().await {
                顺序.push(序号);
                match 项 {
                    AppServerEvent::Notification(v) => assert_eq!(v["method"], "before"),
                    AppServerEvent::StdoutClosed => {}
                    AppServerEvent::Exited(状态) => {
                        退出状态 = Some(状态);
                    }
                    _ => panic!("意外事件: {项:?}"),
                }
            }
        })
        .await
        .expect("退出事件未排空");
        let 报告 = 连接.清理报告().await.unwrap();
        assert_eq!(顺序, vec![1, 2, 3]);
        assert!(退出状态.is_some());
        assert_eq!(退出状态, 报告.root_status);
        assert!(matches!(报告.tree, TreeCleanup::Unknown { .. }));
    }

    #[test]
    fn 清理失败与未知不会报告成功() {
        let mut 报告 = CleanupReport {
            root_status: None,
            root_wait_error: None,
            先前根进程等待错误: None,
            tree: TreeCleanup::Unknown {
                reason: "unverified".into(),
            },
            confirmed_snapshot_processes: None,
            snapshot_error: None,
        };
        assert!(matches!(清理报告结果(&报告), Err(连接错误::回收未知)));
        报告.tree = TreeCleanup::Failed {
            reason: "injected failure".into(),
        };
        assert!(
            matches!(清理报告结果(&报告), Err(连接错误::回收失败(reason)) if reason == "injected failure")
        );
        报告.root_wait_error = Some("root wait failed".into());
        assert!(
            matches!(清理报告结果(&报告), Err(连接错误::回收失败(reason)) if reason == "root wait failed")
        );
    }

    #[tokio::test]
    async fn 清理任务丢失时查询和关闭均报告未知() {
        let (命令, _) = mpsc::channel(1);
        let (关闭请求, _) = mpsc::channel(1);
        let (发送, 清理结果) = watch::channel(None);
        drop(发送);
        let 连接 = Codex连接 {
            命令,
            关闭请求,
            清理结果,
            有序编号: Arc::new(AtomicU64::new(1)),
            空位模式: false,
            有序注册表: Arc::new(Mutex::new(HashMap::new())),
        };
        assert!(matches!(连接.清理报告().await, Err(连接错误::回收未知)));
        assert!(matches!(连接.关闭().await, Err(连接错误::回收未知)));
    }

    #[test]
    fn 写入确认取消后先到的外部响应被丢弃() {
        let (确认, 接收) = oneshot::channel();
        drop(接收);
        let mut 待回复 = HashMap::from([
            (1, 待处理回复::客户端(json!("cancelled"))),
            (2, 待处理回复::客户端(json!("other"))),
        ]);
        let mut 已取消 = HashSet::new();
        let mut 待处理服务端 = HashSet::new();
        let 客户端编号 = Arc::new(Mutex::new(HashSet::from([
            json!("cancelled").to_string(),
            json!("other").to_string(),
        ])));
        let mut 序号 = 0;
        let 额度 = Arc::new(Semaphore::new(事件积压字节上限));
        let mut 溢出 = false;
        let mut 队列 = VecDeque::new();
        let mut 处理 = 事件处理 {
            待回复: &mut 待回复,
            已取消: &mut 已取消,
            待处理服务端: &mut 待处理服务端,
            客户端编号: &客户端编号,
            待确认: Some((1, &确认)),
            序号: &mut 序号,
            额度: &额度,
            溢出: &mut 溢出,
            空位模式: false,
            空位: &Arc::new(Mutex::new(HashSet::new())),
        };
        处理
            .处理(
                &mut 队列,
                AppServerEvent::Response(json!({"id":1,"result":{}})),
                0,
            )
            .unwrap();
        处理
            .处理(
                &mut 队列,
                AppServerEvent::Response(json!({"id":2,"result":{}})),
                0,
            )
            .unwrap();
        assert!(!待回复.contains_key(&1));
        assert!(
            !客户端编号
                .lock()
                .unwrap()
                .contains(&json!("cancelled").to_string())
        );
        assert_eq!(序号, 1);
        assert!(matches!(&队列[0].1, AppServerEvent::Response(v) if v["id"] == "other"));
    }

    #[tokio::test]
    async fn 取消后不得读取已入槽的内部响应() {
        let (发送, 接收) = oneshot::channel();
        let (取消, _) = watch::channel(false);
        let mut 响应 = 内部请求响应 {
            接收,
            取消,
            有序状态: None,
        };
        assert!(
            发送
                .send(Ok(带事件水位的响应 {
                    结果: Ok(json!({})),
                    事件水位: 0
                }))
                .is_ok()
        );
        响应.取消();
        assert!(matches!(响应.等待().await, Err(连接错误::已断开)));
    }

    #[tokio::test]
    async fn 关闭排空已获许可的请求且有界退出() {
        let (发送, mut 接收) = mpsc::channel(2);
        let 许可 = 发送.clone().reserve_owned().await.unwrap();
        let 遗失许可 = 发送.reserve_owned().await.unwrap();
        let (回复, _) = oneshot::channel();
        let (终结, 屏障) = oneshot::channel();
        let (_, 取消) = watch::channel(false);
        let 任务 = tokio::spawn(async move {
            结束排队请求(&mut 接收, Duration::from_millis(200)).await;
        });
        tokio::task::yield_now().await;
        许可.send(命令::请求 {
            方法: "test".into(),
            参数: json!({}),
            回复,
            有序标识: None,
            写入跟踪: Some(写入跟踪 { 取消, 终结 }),
        });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), 写入终结屏障(屏障).等待())
                .await
                .unwrap()
                .unwrap(),
            写入终结::未发送
        );
        tokio::time::timeout(Duration::from_secs(2), 任务)
            .await
            .unwrap()
            .unwrap();
        let (回复, _) = oneshot::channel();
        let (终结, 屏障) = oneshot::channel();
        let (_, 取消) = watch::channel(false);
        let _ = 遗失许可.send(命令::请求 {
            方法: "late".into(),
            参数: json!({}),
            回复,
            有序标识: None,
            写入跟踪: Some(写入跟踪 { 取消, 终结 }),
        });
        assert!(matches!(
            写入终结屏障(屏障).等待().await,
            Err(连接错误::已断开)
        ));
    }

    #[tokio::test]
    async fn 暂存满时内部响应不占事件槽而下一通知仍受限() {
        let (确认, _确认接收) = oneshot::channel();
        let (内部发送, 内部接收) = oneshot::channel();
        let mut 待回复 = HashMap::from([
            (1, 待处理回复::客户端(json!("client"))),
            (2, 待处理回复::内部(内部发送)),
        ]);
        let mut 已取消 = HashSet::from([3]);
        let mut 待处理服务端 = HashSet::new();
        let 客户端编号 = Arc::new(Mutex::new(HashSet::from([json!("client").to_string()])));
        let 空位 = Arc::new(Mutex::new(HashSet::new()));
        let mut 序号 = 0;
        let 额度 = Arc::new(Semaphore::new(事件积压字节上限));
        let mut 溢出 = false;
        let mut 队列 = 事件队列::new();
        let mut 暂存 = 事件队列::new();
        let mut 暂存序号 = 0;
        for _ in 0..20 {
            assert!(加入事件(
                &mut 队列,
                &额度,
                &mut 序号,
                AppServerEvent::Notification(json!({"method":"before"}))
            ));
        }
        let mut 处理 = 事件处理 {
            待回复: &mut 待回复,
            已取消: &mut 已取消,
            待处理服务端: &mut 待处理服务端,
            客户端编号: &客户端编号,
            待确认: Some((1, &确认)),
            序号: &mut 序号,
            额度: &额度,
            溢出: &mut 溢出,
            空位模式: true,
            空位: &空位,
        };
        处理
            .暂存或处理(
                &mut 队列,
                &mut 暂存,
                &mut 暂存序号,
                AppServerEvent::Response(json!({"id":1,"result":{}})),
            )
            .unwrap();
        for _ in 21..事件积压上限 {
            处理
                .暂存或处理(
                    &mut 队列,
                    &mut 暂存,
                    &mut 暂存序号,
                    AppServerEvent::Notification(json!({"method":"staged"})),
                )
                .unwrap();
        }
        assert_eq!(队列.len() + 暂存.len(), 事件积压上限);
        处理
            .暂存或处理(
                &mut 队列,
                &mut 暂存,
                &mut 暂存序号,
                AppServerEvent::Response(json!({"id":2,"result":{"ok":true}})),
            )
            .unwrap();
        let mut 内部接收 = 内部接收;
        let 响应 = 内部接收.try_recv().expect("内部响应应立即结算").unwrap();
        assert_eq!(响应.事件水位, 事件积压上限 as u64);
        处理
            .暂存或处理(
                &mut 队列,
                &mut 暂存,
                &mut 暂存序号,
                AppServerEvent::Response(json!({"id":3,"result":{}})),
            )
            .unwrap();
        assert!(
            处理
                .暂存或处理(
                    &mut 队列,
                    &mut 暂存,
                    &mut 暂存序号,
                    AppServerEvent::Notification(json!({"method":"overflow"}))
                )
                .is_err()
        );
        assert!(溢出);
    }

    #[tokio::test]
    async fn 空位立即释放大响应字节许可并保持顺序() {
        let (确认, 确认接收) = oneshot::channel();
        let mut 待回复 = HashMap::from([(1, 待处理回复::客户端(json!("client")))]);
        let mut 已取消 = HashSet::new();
        let mut 待处理服务端 = HashSet::new();
        let 客户端编号 = Arc::new(Mutex::new(HashSet::from([json!("client").to_string()])));
        let 空位 = Arc::new(Mutex::new(HashSet::new()));
        let mut 序号 = 0;
        let 额度 = Arc::new(Semaphore::new(1024));
        let mut 溢出 = false;
        let mut 队列 = 事件队列::new();
        let mut 暂存 = 事件队列::new();
        let mut 暂存序号 = 0;
        {
            let mut 处理 = 事件处理 {
                待回复: &mut 待回复,
                已取消: &mut 已取消,
                待处理服务端: &mut 待处理服务端,
                客户端编号: &客户端编号,
                待确认: Some((1, &确认)),
                序号: &mut 序号,
                额度: &额度,
                溢出: &mut 溢出,
                空位模式: true,
                空位: &空位,
            };
            处理
                .暂存或处理(
                    &mut 队列,
                    &mut 暂存,
                    &mut 暂存序号,
                    AppServerEvent::Response(json!({"id":1,"result":"x".repeat(800)})),
                )
                .unwrap();
        }
        assert!(额度.available_permits() < 224);
        drop(确认接收);
        assert!(确认.send(Ok(Some(1))).is_err());
        let mut 处理 = 事件处理 {
            待回复: &mut 待回复,
            已取消: &mut 已取消,
            待处理服务端: &mut 待处理服务端,
            客户端编号: &客户端编号,
            待确认: None,
            序号: &mut 序号,
            额度: &额度,
            溢出: &mut 溢出,
            空位模式: true,
            空位: &空位,
        };
        处理.提交暂存(&mut 队列, &mut 暂存, Some(1), true).unwrap();
        assert_eq!(额度.available_permits(), 1024);
        assert_eq!(队列.len(), 1);
        assert!(matches!(队列[0].1, AppServerEvent::Message(Value::Null)));
        处理
            .处理(
                &mut 队列,
                AppServerEvent::Notification(json!({"method":"after","data":"y".repeat(800)})),
                0,
            )
            .unwrap();
        let (发送, 接收) = mpsc::channel(2);
        let mut 接收 =
            Codex事件接收器(接收, 客户端编号, 空位, Arc::new(Mutex::new(HashMap::new())));
        for 事件 in 队列 {
            发送.send(事件).await.unwrap();
        }
        assert!(matches!(接收.recv有序项().await, Some((1, 连接流项::空位))));
        assert!(
            matches!(接收.recv有序项().await, Some((2, 连接流项::事件(AppServerEvent::Notification(通知正文)))) if 通知正文["method"] == "after")
        );
    }

    #[tokio::test]
    async fn 暂存的内部响应及时结算且取消产生有序空位() {
        for 取消 in [false, true] {
            let (确认, mut 确认接收) = oneshot::channel();
            let (内部发送, 内部接收) = oneshot::channel();
            let mut 待回复 = HashMap::from([
                (1, 待处理回复::客户端(json!("client"))),
                (2, 待处理回复::内部(内部发送)),
            ]);
            let mut 已取消 = HashSet::new();
            let mut 待处理服务端 = HashSet::new();
            let 客户端编号 = Arc::new(Mutex::new(HashSet::from([json!("client").to_string()])));
            let 空位 = Arc::new(Mutex::new(HashSet::new()));
            let mut 序号 = 0;
            let 额度 = Arc::new(Semaphore::new(事件积压字节上限));
            let mut 溢出 = false;
            let mut 队列 = 事件队列::new();
            let mut 暂存 = 事件队列::new();
            let mut 暂存序号 = 0;
            {
                let mut 处理 = 事件处理 {
                    待回复: &mut 待回复,
                    已取消: &mut 已取消,
                    待处理服务端: &mut 待处理服务端,
                    客户端编号: &客户端编号,
                    待确认: Some((1, &确认)),
                    序号: &mut 序号,
                    额度: &额度,
                    溢出: &mut 溢出,
                    空位模式: true,
                    空位: &空位,
                };
                for 事件 in [
                    AppServerEvent::Response(json!({"id":1,"result":{}})),
                    AppServerEvent::Notification(json!({"method":"notice"})),
                    AppServerEvent::ServerRequest(json!({"id":"approval","method":"approve"})),
                    AppServerEvent::Response(json!({"id":2,"result":{"ok":true}})),
                ] {
                    处理
                        .暂存或处理(&mut 队列, &mut 暂存, &mut 暂存序号, 事件)
                        .unwrap();
                }
            }
            let 响应 = 内部接收.await.unwrap().unwrap();
            assert_eq!(响应.事件水位, 3);
            assert!(队列.is_empty());
            let 确认接收 = if 取消 {
                drop(确认接收);
                None
            } else {
                assert!(matches!(
                    确认接收.try_recv(),
                    Err(oneshot::error::TryRecvError::Empty)
                ));
                Some(确认接收)
            };
            let 确认失败 = 确认.send(Ok(Some(1))).is_err();
            assert_eq!(确认失败, 取消);
            let mut 处理 = 事件处理 {
                待回复: &mut 待回复,
                已取消: &mut 已取消,
                待处理服务端: &mut 待处理服务端,
                客户端编号: &客户端编号,
                待确认: None,
                序号: &mut 序号,
                额度: &额度,
                溢出: &mut 溢出,
                空位模式: true,
                空位: &空位,
            };
            处理
                .提交暂存(&mut 队列, &mut 暂存, Some(1), 确认失败)
                .unwrap();
            if let Some(接收) = 确认接收 {
                assert!(matches!(接收.await, Ok(Ok(Some(1)))));
            }
            let (发送, 接收) = mpsc::channel(4);
            let mut 接收 =
                Codex事件接收器(接收, 客户端编号, 空位, Arc::new(Mutex::new(HashMap::new())));
            for 事件 in 队列 {
                发送.send(事件).await.unwrap();
            }
            let (序号, 第一) = 接收.recv有序项().await.unwrap();
            assert_eq!(序号, 1);
            assert!(if 取消 {
                matches!(第一, 连接流项::空位)
            } else {
                matches!(第一, 连接流项::事件(AppServerEvent::Response(v)) if v["id"] == "client")
            });
            assert!(matches!(
                接收.recv有序项().await,
                Some((2, 连接流项::事件(AppServerEvent::Notification(_))))
            ));
            assert!(matches!(
                接收.recv有序项().await,
                Some((3, 连接流项::事件(AppServerEvent::ServerRequest(_))))
            ));
        }
    }

    #[tokio::test]
    async fn 阻塞外部写入时内部响应带完整水位并保留流顺序() {
        for 模式 in ["success", "cancel", "close", "timeout"] {
            let 目录 = std::env::temp_dir().join(format!(
                "twinny-fifo-{}-{}-{}",
                std::process::id(),
                模式,
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&目录).unwrap();
            let 放行 = 目录.join("release");
            let windows_fixture_script = r#"$first=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"ready"}'); $stdin=[Console]::OpenStandardInput(); $prefetch_buffer=New-Object byte[] 4096; $total_bytes_read=0; while ($total_bytes_read -lt $prefetch_buffer.Length) { $bytes_read=$stdin.Read($prefetch_buffer,$total_bytes_read,$prefetch_buffer.Length-$total_bytes_read); if ($bytes_read -eq 0) { exit 2 }; $total_bytes_read += $bytes_read }; [Console]::Out.WriteLine('{"id":2,"result":{"external":true}}'); [Console]::Out.WriteLine('{"method":"notice"}'); [Console]::Out.WriteLine('{"id":"approval","method":"approve"}'); [Console]::Out.WriteLine('{"id":'+$first.id+',"result":{"internal":true}}'); while (!(Test-Path -LiteralPath 'RELEASE')) { Start-Sleep -Milliseconds 10 }; READ_REMAINDER Start-Sleep -Seconds 60"#
                .replace("RELEASE", &放行.to_string_lossy().replace("'", "''"))
                .replace("READ_REMAINDER", windows_read_remainder());
            let unix_fixture_script = r#"IFS= read -r first; printf '%s\n' '{"method":"ready"}'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"id":2,"result":{"external":true}}' '{"method":"notice"}' '{"id":"approval","method":"approve"}' '{"id":1,"result":{"internal":true}}'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r remainder; exec sleep 60"#
                .replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
            let 进程 = test_app_server(&windows_fixture_script, &unix_fixture_script).await;
            let (连接, mut 事件) = Codex连接::启动含模式(进程, Duration::from_secs(5), true);
            let 内部连接 = 连接.clone();
            let 内部 = tokio::spawn(async move {
                内部连接.请求带事件水位("inner", json!({})).await
            });
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(10), 事件.recv有序项())
                    .await
                    .unwrap(),
                Some((1, 连接流项::事件(AppServerEvent::Notification(_))))
            ));
            let 外部连接 = 连接.clone();
            let mut 外部 = tokio::spawn(async move {
                外部连接.发送原始(json!({"id":"client","method":"external","params":{"payload":"x".repeat(2 * 1024 * 1024)}})).await
            });
            let 响应 = tokio::time::timeout(Duration::from_secs(10), 内部)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert_eq!(响应.结果.unwrap(), json!({"internal":true}));
            assert_eq!(响应.事件水位, 4);
            assert!(!外部.is_finished());
            assert!(
                tokio::time::timeout(Duration::from_millis(100), 事件.recv有序项())
                    .await
                    .is_err()
            );
            if 模式 == "cancel" {
                外部.abort();
                let _ = (&mut 外部).await;
            }
            if 模式 == "close" {
                assert!(matches!(连接.关闭().await, Ok(())));
            } else if 模式 == "timeout" {
                assert!(
                    tokio::time::timeout(Duration::from_secs(10), 外部)
                        .await
                        .unwrap()
                        .unwrap()
                        .is_err()
                );
            } else {
                std::fs::write(&放行, "release").unwrap();
                if 模式 == "success" {
                    外部.await.unwrap().unwrap();
                }
            }
            let 第一 = tokio::time::timeout(Duration::from_secs(10), 事件.recv有序项())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(第一.0, 2);
            assert!(if 模式 == "success" {
                matches!(第一.1, 连接流项::事件(AppServerEvent::Response(v)) if v["id"] == "client")
            } else {
                matches!(第一.1, 连接流项::空位)
            });
            assert!(
                matches!(事件.recv有序项().await, Some((3, 连接流项::事件(AppServerEvent::Notification(v)))) if v["method"] == "notice")
            );
            assert!(
                matches!(事件.recv有序项().await, Some((4, 连接流项::事件(AppServerEvent::ServerRequest(v)))) if v["id"] == "approval")
            );
            if 模式 == "success" || 模式 == "cancel" {
                assert!(matches!(连接.关闭().await, Ok(())));
            }
            std::fs::remove_dir_all(目录).unwrap();
        }
    }

    #[test]
    fn 提前响应等待确认并按序提交或丢弃() {
        for 取消 in [false, true] {
            let (确认, 接收) = oneshot::channel();
            let mut 接收 = Some(接收);
            let mut 待回复 = HashMap::from([(1, 待处理回复::客户端(json!("same")))]);
            let mut 已取消 = HashSet::new();
            let mut 待处理服务端 = HashSet::new();
            let 客户端编号 = Arc::new(Mutex::new(HashSet::from([json!("same").to_string()])));
            let mut 序号 = 0;
            let 额度 = Arc::new(Semaphore::new(事件积压字节上限));
            let mut 溢出 = false;
            let mut 队列 = 事件队列::new();
            let mut 暂存 = 事件队列::new();
            let mut 暂存序号 = 0;
            {
                let mut 处理 = 事件处理 {
                    待回复: &mut 待回复,
                    已取消: &mut 已取消,
                    待处理服务端: &mut 待处理服务端,
                    客户端编号: &客户端编号,
                    待确认: Some((1, &确认)),
                    序号: &mut 序号,
                    额度: &额度,
                    溢出: &mut 溢出,
                    空位模式: false,
                    空位: &Arc::new(Mutex::new(HashSet::new())),
                };
                处理
                    .暂存或处理(
                        &mut 队列,
                        &mut 暂存,
                        &mut 暂存序号,
                        AppServerEvent::Response(json!({"id":1,"result":{}})),
                    )
                    .unwrap();
                处理
                    .暂存或处理(
                        &mut 队列,
                        &mut 暂存,
                        &mut 暂存序号,
                        AppServerEvent::Notification(json!({"method":"after"})),
                    )
                    .unwrap();
                assert!(队列.is_empty());
                assert_eq!(暂存.len(), 2);
                if 取消 {
                    drop(接收.take());
                }
            }
            let 失败 = 确认.send(Ok(Some(1))).is_err();
            assert_eq!(失败, 取消);
            let mut 处理 = 事件处理 {
                待回复: &mut 待回复,
                已取消: &mut 已取消,
                待处理服务端: &mut 待处理服务端,
                客户端编号: &客户端编号,
                待确认: None,
                序号: &mut 序号,
                额度: &额度,
                溢出: &mut 溢出,
                空位模式: false,
                空位: &Arc::new(Mutex::new(HashSet::new())),
            };
            处理.提交暂存(&mut 队列, &mut 暂存, Some(1), 失败).unwrap();
            if 取消 {
                assert!(
                    !客户端编号
                        .lock()
                        .unwrap()
                        .contains(&json!("same").to_string())
                );
                assert!(
                    matches!(&队列[0], (1, AppServerEvent::Notification(v), _) if v["method"] == "after")
                );
                assert_eq!(队列.len(), 1);
            } else {
                assert!(
                    matches!(&队列[0], (1, AppServerEvent::Response(v), _) if v["id"] == "same")
                );
                assert!(
                    matches!(&队列[1], (2, AppServerEvent::Notification(v), _) if v["method"] == "after")
                );
            }
        }
    }

    #[tokio::test]
    async fn 接收通道未读事件占用额度直到读取或丢弃() {
        let 额度 = Arc::new(Semaphore::new(事件积压字节上限));
        let mut 队列 = VecDeque::new();
        let mut 序号 = 0;
        let (发送, 接收) = mpsc::channel(事件容量);
        let mut 接收 = Codex事件接收器(
            接收,
            Arc::new(Mutex::new(HashSet::new())),
            Arc::new(Mutex::new(HashSet::new())),
            Arc::new(Mutex::new(HashMap::new())),
        );
        let 大事件 = || AppServerEvent::Stderr("x".repeat(5 * 1024 * 1024));
        assert!(加入事件(&mut 队列, &额度, &mut 序号, 大事件()));
        发送.send(队列.pop_front().unwrap()).await.unwrap();
        assert!(!加入事件(&mut 队列, &额度, &mut 序号, 大事件()));
        assert!(matches!(接收.recv().await, Some(AppServerEvent::Stderr(_))));
        assert!(加入事件(&mut 队列, &额度, &mut 序号, 大事件()));
        发送.send(队列.pop_front().unwrap()).await.unwrap();
        drop(接收);
        assert!(加入事件(&mut 队列, &额度, &mut 序号, 大事件()));
    }

    #[tokio::test]
    async fn 响应水位覆盖请求前积压和响应前通知() {
        let 进程 = test_app_server(
            r#"$prepare=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"before"}'); [Console]::Out.WriteLine('{"id":' + $prepare.id + ',"result":{}}'); $target=[Console]::In.ReadLine() | ConvertFrom-Json; for ($count=0; $count -lt 32; $count++) { [Console]::Out.WriteLine('{"method":"during"}') }; [Console]::Out.WriteLine('{"id":' + $target.id + ',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r prepare; printf '%s\n' '{"method":"before"}' '{"id":1,"result":{}}'; IFS= read -r target; count=0; while [ "$count" -lt 32 ]; do printf '%s\n' '{"method":"during"}'; count=$((count+1)); done; printf '%s\n' '{"id":2,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        连接.请求("prepare", json!({})).await.unwrap();
        let 响应 = tokio::time::timeout(
            Duration::from_secs(10),
            连接.请求带事件水位("target", json!({})),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(响应.事件水位, 33);
        assert_eq!(响应.结果.unwrap(), json!({"ok":true}));
        for 预期 in 1..=响应.事件水位 {
            let (序号, 项) = tokio::time::timeout(Duration::from_secs(10), 事件.recv带序号())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(序号, 预期);
            assert!(matches!(项, AppServerEvent::Notification(_)));
        }
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 无间隔洪峰停读恢复后保持审批和响应顺序() {
        let 进程 = test_app_server(
            r#"$req=[Console]::In.ReadLine() | ConvertFrom-Json; for ($i=0; $i -lt 160; $i++) { [Console]::Out.WriteLine('{"method":"burst","params":{"i":'+$i+'}}') }; [Console]::Out.WriteLine('{"id":"approve","method":"approval","params":{}}'); $reply=[Console]::In.ReadLine() | ConvertFrom-Json; if ($reply.id -ne 'approve') { exit 8 }; [Console]::Out.WriteLine('{"method":"approved"}'); [Console]::Out.WriteLine('{"id":'+$req.id+',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r req; i=0; while [ "$i" -lt 160 ]; do printf '{"method":"burst","params":{"i":%s}}\n' "$i"; i=$((i+1)); done; printf '%s\n' '{"id":"approve","method":"approval","params":{}}'; IFS= read -r reply; case "$reply" in *approve*) ;; *) exit 8;; esac; printf '%s\n' '{"method":"approved"}' '{"id":1,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 副本 = 连接.clone();
        let mut 请求 =
            tokio::spawn(async move { 副本.请求带事件水位("probe", json!({})).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(300), &mut 请求)
                .await
                .is_err()
        );
        for i in 0..160 {
            let (序号, 项) = tokio::time::timeout(Duration::from_secs(15), 事件.recv带序号())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(序号, i + 1);
            assert!(matches!(项, AppServerEvent::Notification(v) if v["params"]["i"] == i));
        }
        let (序号, 项) = tokio::time::timeout(Duration::from_secs(15), 事件.recv带序号())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(序号, 161);
        assert!(matches!(项, AppServerEvent::ServerRequest(v) if v["id"] == "approve"));
        连接
            .回复服务端(json!("approve"), json!({"accepted":true}))
            .await
            .unwrap();
        let 响应 = tokio::time::timeout(Duration::from_secs(15), 请求)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(响应.事件水位, 162);
        assert_eq!(响应.结果.unwrap(), json!({"ok":true}));
        assert!(
            matches!(事件.recv带序号().await, Some((162, AppServerEvent::Notification(v))) if v["method"] == "approved")
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 提前响应暂存满时完整写入仍确认并保持顺序() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-stage-full-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 完成 = 目录.join("read");
        let 启动 = 目录.join("started");
        let 脚本 = r#"[IO.File]::WriteAllText('START','ok'); $stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $read=0; while ($read -lt $buffer.Length) { $n=$stream.Read($buffer,$read,$buffer.Length-$read); if ($n -eq 0) { exit 2 }; $read += $n }; [Console]::Out.WriteLine('{"id":1,"result":{"ok":true}}'); for ($i=0; $i -lt 70; $i++) { [Console]::Out.WriteLine('{"method":"burst","params":{"i":'+$i+'}}') }; READ_REMAINDER [IO.File]::WriteAllText('DONE','ok'); Start-Sleep -Seconds 60"#.replace("READ_REMAINDER", windows_read_remainder()).replace("DONE", &完成.to_string_lossy().replace("'", "''")).replace("START", &启动.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#": > 'START'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"id":1,"result":{"ok":true}}'; i=0; while [ $i -lt 70 ]; do printf '{"method":"burst","params":{"i":%s}}\n' "$i"; i=$((i+1)); done; IFS= read -r remainder; : > 'DONE'; exec sleep 60"#.replace("DONE", &完成.to_string_lossy().replace("'", "'\\''")).replace("START", &启动.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 事件) = Codex连接::启动含消费期限(
            进程,
            Duration::from_secs(5),
            true,
            Duration::from_secs(5),
        );
        tokio::time::timeout(Duration::from_secs(15), async {
            while !启动.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("上游未启动");
        let 副本 = 连接.clone();
        let 发送 = tokio::spawn(async move {
            副本.发送原始可取消(json!({"id":"client","method":"request","params":{"payload":"x".repeat(2 * 1024 * 1024)}})).await
        });
        tokio::time::timeout(Duration::from_secs(15), async {
            while !完成.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("上游未读取完整请求");
        let _令牌 = tokio::time::timeout(Duration::from_secs(4), 发送)
            .await
            .expect("完整写入未确认")
            .unwrap()
            .unwrap();
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv有序项()).await.unwrap(), Some((1, 连接流项::事件(AppServerEvent::Response(v)))) if v["id"] == "client")
        );
        for i in 0..70 {
            assert!(
                matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv有序项()).await.unwrap(), Some((序号, 连接流项::事件(AppServerEvent::Notification(v)))) if 序号 == i+2 && v["params"]["i"] == i)
            );
        }
        assert!(matches!(连接.关闭().await, Ok(())));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 审批写入中恢复额度后继续读取后续输出() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-pump-resume-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 已发送 = 目录.join("sent");
        let 已读 = 目录.join("read");
        let 脚本 = r#"$data='x' * (5 * 1024 * 1024); [Console]::Out.WriteLine('{"method":"big","params":{"i":0,"data":"'+$data+'"}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approval"}'); [Console]::Out.WriteLine('{"method":"big","params":{"i":1,"data":"'+$data+'"}}'); [IO.File]::WriteAllText('SENT','ok'); $stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $read=0; while ($read -lt $buffer.Length) { $n=$stream.Read($buffer,$read,$buffer.Length-$read); if ($n -eq 0) { exit 2 }; $read += $n }; [IO.File]::WriteAllText('READ','ok'); $extra='y' * (1024 * 1024); [Console]::Out.WriteLine('{"method":"after","params":{"data":"'+$extra+'"}}'); $reader=[IO.StreamReader]::new($stream); $rest=$reader.ReadLine(); $reply=([Text.Encoding]::UTF8.GetString($buffer)+$rest) | ConvertFrom-Json; if ($reply.id -ne 'approval' -or $reply.result.payload.Length -ne (2 * 1024 * 1024)) { exit 9 }; [Console]::Out.WriteLine('{"method":"done"}'); $probe=$reader.ReadLine() | ConvertFrom-Json; if ($probe.method -ne 'probe') { exit 10 }; [Console]::Out.WriteLine('{"id":'+$probe.id+',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#.replace("SENT", &已发送.to_string_lossy().replace("'", "''")).replace("READ", &已读.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#"data=$(head -c 5242880 /dev/zero | tr '\000' x); printf '{"method":"big","params":{"i":0,"data":"%s"}}\n' "$data"; printf '%s\n' '{"id":"approval","method":"approval"}'; printf '{"method":"big","params":{"i":1,"data":"%s"}}\n' "$data"; : > 'SENT'; head -c 4096 >/dev/null; : > 'READ'; extra=$(head -c 1048576 /dev/zero | tr '\000' y); printf '{"method":"after","params":{"data":"%s"}}\n' "$extra"; IFS= read -r remainder; printf '%s\n' '{"method":"done"}'; IFS= read -r probe; case "$probe" in *probe*) ;; *) exit 10;; esac; printf '%s\n' '{"id":1,"result":{"ok":true}}'; exec sleep 60"#.replace("SENT", &已发送.to_string_lossy().replace("'", "'\\''")).replace("READ", &已读.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 事件) = Codex连接::启动含消费期限(
            进程,
            Duration::from_secs(6),
            false,
            Duration::from_secs(10),
        );
        let (序号, 首帧, 保留额度) = tokio::time::timeout(Duration::from_secs(20), 事件.0.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(序号, 1);
        assert!(matches!(首帧, AppServerEvent::Notification(v) if v["params"]["i"] == 0));
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号()).await.unwrap(), Some((2, AppServerEvent::ServerRequest(v))) if v["id"] == "approval")
        );
        tokio::time::timeout(Duration::from_secs(20), async {
            while !已发送.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let 副本 = 连接.clone();
        let 回复 = tokio::spawn(async move {
            副本
                .回复服务端(
                    json!("approval"),
                    json!({"payload":"x".repeat(2 * 1024 * 1024)}),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !已读.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("上游未开始读取审批帧");
        drop(保留额度);
        tokio::time::timeout(Duration::from_secs(10), 回复)
            .await
            .expect("额度恢复后写入未完成")
            .unwrap()
            .unwrap();
        for (序号, 方法) in [(3, "big"), (4, "after"), (5, "done")] {
            assert!(
                matches!(tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号()).await.unwrap(), Some((n, AppServerEvent::Notification(v))) if n == 序号 && v["method"] == 方法)
            );
        }
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), 连接.请求("probe", json!({})))
                .await
                .unwrap()
                .unwrap(),
            json!({"ok":true})
        );
        assert!(matches!(连接.关闭().await, Ok(())));
        std::fs::remove_dir_all(目录).unwrap();
    }

    async fn 检查大帧待额度时审批回复(原始: bool) {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-pending-approval-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 已发送 = 目录.join("sent");
        let 脚本 = r#"$data='x' * (5 * 1024 * 1024); [Console]::Out.WriteLine('{"method":"big","params":{"i":0,"data":"'+$data+'"}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approval"}'); [Console]::Out.WriteLine('{"method":"big","params":{"i":1,"data":"'+$data+'"}}'); [IO.File]::WriteAllText('SENT','ok'); $reply=[Console]::In.ReadLine() | ConvertFrom-Json; if ($reply.id -ne 'approval') { exit 9 }; [Console]::Out.WriteLine('{"method":"approved"}'); Start-Sleep -Seconds 60"#.replace("SENT", &已发送.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#"data=$(head -c 5242880 /dev/zero | tr '\000' x); printf '{"method":"big","params":{"i":0,"data":"%s"}}\n' "$data"; printf '%s\n' '{"id":"approval","method":"approval"}'; printf '{"method":"big","params":{"i":1,"data":"%s"}}\n' "$data"; : > 'SENT'; IFS= read -r reply; case "$reply" in *approval*) ;; *) exit 9;; esac; printf '%s\n' '{"method":"approved"}'; exec sleep 60"#.replace("SENT", &已发送.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 事件) = Codex连接::启动含消费期限(
            进程,
            Duration::from_secs(10),
            false,
            Duration::from_secs(5),
        );
        let (序号, 首帧, 保留额度) = tokio::time::timeout(Duration::from_secs(20), 事件.0.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(序号, 1);
        assert!(matches!(首帧, AppServerEvent::Notification(v) if v["params"]["i"] == 0));
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号()).await.unwrap(), Some((2, AppServerEvent::ServerRequest(v))) if v["id"] == "approval")
        );
        tokio::time::timeout(Duration::from_secs(20), async {
            while !已发送.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("上游未完成大帧写入");
        let 副本 = 连接.clone();
        let mut 回复 = tokio::spawn(async move {
            if 原始 {
                副本
                    .发送原始(json!({"id":"approval","result":{"accepted":true}}))
                    .await
            } else {
                副本
                    .回复服务端(json!("approval"), json!({"accepted":true}))
                    .await
            }
        });
        let 提前 = tokio::time::timeout(Duration::from_secs(2), &mut 回复).await;
        drop(保留额度);
        assert!(提前.is_ok(), "已交付审批的回复被后续大帧阻塞");
        提前.unwrap().unwrap().unwrap();
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号()).await.unwrap(), Some((3, AppServerEvent::Notification(v))) if v["params"]["i"] == 1)
        );
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号()).await.unwrap(), Some((4, AppServerEvent::Notification(v))) if v["method"] == "approved")
        );
        assert!(matches!(连接.关闭().await, Ok(())));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 审批已交付且后续大帧待额度时仍可回复() {
        检查大帧待额度时审批回复(false).await;
    }

    #[tokio::test]
    async fn 原始审批回复不被后续待额度大帧阻塞() {
        检查大帧待额度时审批回复(true).await;
    }

    #[tokio::test]
    async fn 大帧待额度时审批写入阻塞按期限关闭() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-pending-approval-block-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 已发送 = 目录.join("sent");
        let 脚本 = r#"$data='x' * (5 * 1024 * 1024); [Console]::Out.WriteLine('{"method":"big","params":{"i":0,"data":"'+$data+'"}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approval"}'); [Console]::Out.WriteLine('{"method":"big","params":{"i":1,"data":"'+$data+'"}}'); [IO.File]::WriteAllText('SENT','ok'); Start-Sleep -Seconds 60"#.replace("SENT", &已发送.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#"data=$(head -c 5242880 /dev/zero | tr '\000' x); printf '{"method":"big","params":{"i":0,"data":"%s"}}\n' "$data"; printf '%s\n' '{"id":"approval","method":"approval"}'; printf '{"method":"big","params":{"i":1,"data":"%s"}}\n' "$data"; : > 'SENT'; exec sleep 60"#.replace("SENT", &已发送.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 事件) = Codex连接::启动含消费期限(
            进程,
            Duration::from_secs(2),
            false,
            Duration::from_secs(10),
        );
        let (序号, 首帧, 保留额度) = tokio::time::timeout(Duration::from_secs(20), 事件.0.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(序号, 1);
        assert!(matches!(首帧, AppServerEvent::Notification(v) if v["params"]["i"] == 0));
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号()).await.unwrap(), Some((2, AppServerEvent::ServerRequest(v))) if v["id"] == "approval")
        );
        tokio::time::timeout(Duration::from_secs(20), async {
            while !已发送.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("上游未完成大帧写入");
        let 开始 = tokio::time::Instant::now();
        let 结果 = tokio::time::timeout(
            Duration::from_secs(15),
            连接.回复服务端(
                json!("approval"),
                json!({"payload":"x".repeat(2 * 1024 * 1024)}),
            ),
        )
        .await
        .unwrap();
        assert!(开始.elapsed() >= Duration::from_secs(2));
        assert!(matches!(结果, Err(连接错误::已断开)));
        drop(保留额度);
        assert!(matches!(连接.关闭().await, Ok(())));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 审批写中额度恢复后不再使用旧消费截止() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-capacity-restored-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 已发送 = 目录.join("sent");
        let 已读 = 目录.join("read");
        let 放行 = 目录.join("release");
        let 脚本 = r#"$data='x' * (5 * 1024 * 1024); [Console]::Out.WriteLine('{"method":"big","params":{"i":0,"data":"'+$data+'"}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approval"}'); [Console]::Out.WriteLine('{"method":"big","params":{"i":1,"data":"'+$data+'"}}'); [IO.File]::WriteAllText('SENT','ok'); $stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $read=0; while ($read -lt $buffer.Length) { $n=$stream.Read($buffer,$read,$buffer.Length-$read); if ($n -eq 0) { exit 2 }; $read += $n }; [IO.File]::WriteAllText('READ','ok'); while (!(Test-Path -LiteralPath 'RELEASE')) { Start-Sleep -Milliseconds 10 }; READ_REMAINDER [Console]::Out.WriteLine('{"method":"approved"}'); Start-Sleep -Seconds 60"#
            .replace("SENT", &已发送.to_string_lossy().replace("'", "''")).replace("READ_REMAINDER", windows_read_remainder()).replace("READ", &已读.to_string_lossy().replace("'", "''")).replace("RELEASE", &放行.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#"data=$(head -c 5242880 /dev/zero | tr '\000' x); printf '{"method":"big","params":{"i":0,"data":"%s"}}\n' "$data"; printf '%s\n' '{"id":"approval","method":"approval"}'; printf '{"method":"big","params":{"i":1,"data":"%s"}}\n' "$data"; : > 'SENT'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; : > 'READ'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r remainder; printf '%s\n' '{"method":"approved"}'; exec sleep 60"#
            .replace("SENT", &已发送.to_string_lossy().replace("'", "'\\''")).replace("READ", &已读.to_string_lossy().replace("'", "'\\''")).replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 事件) = Codex连接::启动含消费期限(
            进程,
            Duration::from_secs(10),
            false,
            Duration::from_secs(3),
        );
        let (序号, 首帧, 保留额度) = tokio::time::timeout(Duration::from_secs(20), 事件.0.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(序号, 1);
        assert!(matches!(首帧, AppServerEvent::Notification(v) if v["params"]["i"] == 0));
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号()).await.unwrap(), Some((2, AppServerEvent::ServerRequest(v))) if v["id"] == "approval")
        );
        tokio::time::timeout(Duration::from_secs(20), async {
            while !已发送.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let 副本 = 连接.clone();
        let mut 回复 = tokio::spawn(async move {
            副本
                .回复服务端(
                    json!("approval"),
                    json!({"payload":"x".repeat(2 * 1024 * 1024)}),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !已读.exists() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("审批写未开始");
        drop(保留额度);
        assert!(
            tokio::time::timeout(Duration::from_secs(4), &mut 回复)
                .await
                .is_err(),
            "额度恢复后仍按旧消费截止断开"
        );
        std::fs::write(&放行, "ok").unwrap();
        tokio::time::timeout(Duration::from_secs(10), 回复)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号()).await.unwrap(), Some((3, AppServerEvent::Notification(v))) if v["params"]["i"] == 1)
        );
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号()).await.unwrap(), Some((4, AppServerEvent::Notification(v))) if v["method"] == "approved")
        );
        assert!(matches!(连接.关闭().await, Ok(())));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 洪峰停读时关闭不等待消费() {
        let 进程 = test_app_server(
            r#"for ($i=0; $i -lt 160; $i++) { [Console]::Out.WriteLine('{"method":"burst","params":{"i":'+$i+'}}') }; Start-Sleep -Seconds 60"#,
            r#"i=0; while [ "$i" -lt 160 ]; do printf '{"method":"burst","params":{"i":%s}}\n' "$i"; i=$((i+1)); done; exec sleep 60"#,
        ).await;
        let (连接, 事件) = Codex连接::启动(进程);
        tokio::time::timeout(Duration::from_secs(15), async {
            while 事件.0.len() < 事件容量 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("接收队列未填满");
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(15), 连接.关闭())
                .await
                .unwrap(),
            Ok(())
        ));
    }

    #[tokio::test]
    async fn 大帧待额度时恢复读取不丢失水位() {
        let 进程 = test_app_server(
            r#"$r=[Console]::In.ReadLine() | ConvertFrom-Json; $data='x' * (5 * 1024 * 1024); [Console]::Out.WriteLine('{"method":"big","params":{"i":0,"data":"'+$data+'"}}'); [Console]::Out.WriteLine('{"method":"big","params":{"i":1,"data":"'+$data+'"}}'); [Console]::Out.WriteLine('{"id":'+$r.id+',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r req; data=$(head -c 5242880 /dev/zero | tr '\000' x); printf '{"method":"big","params":{"i":0,"data":"%s"}}\n' "$data"; printf '{"method":"big","params":{"i":1,"data":"%s"}}\n' "$data"; printf '%s\n' '{"id":1,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 副本 = 连接.clone();
        let mut 请求 =
            tokio::spawn(async move { 副本.请求带事件水位("probe", json!({})).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(500), &mut 请求)
                .await
                .is_err()
        );
        for i in 0..2 {
            let (序号, 项) = tokio::time::timeout(Duration::from_secs(20), 事件.recv带序号())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(序号, i + 1);
            assert!(
                matches!(项, AppServerEvent::Notification(v) if v["params"]["i"] == i && v["params"]["data"].as_str().unwrap().len() == 5 * 1024 * 1024)
            );
        }
        let 响应 = tokio::time::timeout(Duration::from_secs(20), 请求)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(响应.事件水位, 2);
        assert_eq!(响应.结果.unwrap(), json!({"ok":true}));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 双向阻塞时写入期限关闭且不声称完整帧() {
        let 进程 = test_app_server(
            r#"$stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $n=$stream.Read($buffer,0,$buffer.Length); if ($n -eq 0) { exit 2 }; for ($i=0; $i -lt 3000; $i++) { [Console]::Out.WriteLine('{"method":"burst","params":{"i":'+$i+'}}') }; Start-Sleep -Seconds 60"#,
            r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; i=0; while [ "$i" -lt 3000 ]; do printf '{"method":"burst","params":{"i":%s}}\n' "$i"; i=$((i+1)); done; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动含写入期限(进程, Duration::from_secs(2));
        let (mut 响应, 屏障) =
            连接.发起内部请求("blocked", json!({"payload":"x".repeat(2 * 1024 * 1024)}));
        let 终态 = tokio::time::timeout(Duration::from_secs(15), 屏障.等待())
            .await
            .unwrap();
        assert!(matches!(
            终态,
            Err(连接错误::已断开) | Ok(写入终结::已派发写入结束且写端关闭)
        ));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(15), 响应.等待())
                .await
                .unwrap(),
            Err(连接错误::已断开)
        ));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 写帧中洪峰按序送达并在写完后回复审批() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-write-burst-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 放行 = 目录.join("release");
        let 脚本 = r#"$stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $read=0; while ($read -lt $buffer.Length) { $n=$stream.Read($buffer,$read,$buffer.Length-$read); if ($n -eq 0) { exit 2 }; $read += $n }; for ($i=0; $i -lt 160; $i++) { [Console]::Out.WriteLine('{"method":"burst","params":{"i":'+$i+'}}') }; [Console]::Out.WriteLine('{"id":"approval","method":"approval"}'); while (!(Test-Path -LiteralPath 'RELEASE')) { Start-Sleep -Milliseconds 10 }; READ_REMAINDER [Console]::Out.WriteLine('{"id":1,"result":{"ok":true}}'); $reply=$reader.ReadLine() | ConvertFrom-Json; if ($reply.id -ne 'approval') { exit 4 }; [Console]::Out.WriteLine('{"method":"approved"}'); Start-Sleep -Seconds 60"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "''")).replace("READ_REMAINDER", windows_read_remainder());
        let 脚本_unix = r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; i=0; while [ "$i" -lt 160 ]; do printf '{"method":"burst","params":{"i":%s}}\n' "$i"; i=$((i+1)); done; printf '%s\n' '{"id":"approval","method":"approval"}'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r rest; printf '%s\n' '{"id":1,"result":{"ok":true}}'; IFS= read -r reply; case "$reply" in *approval*) ;; *) exit 4;; esac; printf '%s\n' '{"method":"approved"}'; exec sleep 60"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 副本 = 连接.clone();
        let mut 请求 = tokio::spawn(async move {
            副本
                .请求带事件水位("large", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
                .await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        for i in 0..160 {
            let (序号, 项) = tokio::time::timeout(Duration::from_secs(15), 事件.recv带序号())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(序号, i + 1);
            assert!(matches!(项, AppServerEvent::Notification(v) if v["params"]["i"] == i));
        }
        assert!(
            matches!(事件.recv带序号().await, Some((161, AppServerEvent::ServerRequest(v))) if v["id"] == "approval")
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(200), &mut 请求)
                .await
                .is_err()
        );
        let 副本 = 连接.clone();
        let mut 审批 =
            tokio::spawn(async move { 副本.回复服务端(json!("approval"), json!({})).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(200), &mut 审批)
                .await
                .is_err()
        );
        std::fs::write(&放行, "go").unwrap();
        let 响应 = tokio::time::timeout(Duration::from_secs(15), 请求)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(响应.事件水位, 161);
        assert_eq!(响应.结果.unwrap(), json!({"ok":true}));
        tokio::time::timeout(Duration::from_secs(15), 审批)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(15), 事件.recv带序号()).await.unwrap(), Some((162, AppServerEvent::Notification(v))) if v["method"] == "approved")
        );
        assert!(matches!(连接.关闭().await, Ok(())));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 写入期间积压不会提前关闭但写入期限会关闭() {
        let 进程 = test_app_server(
            r#"$stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $read=0; while ($read -lt $buffer.Length) { $n=$stream.Read($buffer,$read,$buffer.Length-$read); if ($n -eq 0) { exit 2 }; $read += $n }; for ($i=0; $i -lt 100; $i++) { [Console]::Out.WriteLine('{"method":"notice"}') }; Start-Sleep -Seconds 60"#,
            r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; i=0; while [ "$i" -lt 100 ]; do printf '%s\n' '{"method":"notice"}'; i=$((i+1)); done; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动含写入期限(进程, Duration::from_secs(2));
        let 开始 = tokio::time::Instant::now();
        let 结果 = tokio::time::timeout(
            Duration::from_secs(10),
            连接.请求("blocked", json!({"payload":"x".repeat(2 * 1024 * 1024)})),
        )
        .await
        .unwrap();
        assert!(开始.elapsed() >= Duration::from_secs(2));
        assert!(matches!(结果, Err(连接错误::已断开)));
        assert!(matches!(
            连接.请求("after", json!({})).await,
            Err(连接错误::已断开)
        ));
    }

    #[tokio::test]
    async fn 写入阻塞时已有积压随消费者放行() {
        let 标识 = format!(
            "twinny-write-backlog-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let 目录 = std::env::temp_dir().join(标识);
        std::fs::create_dir(&目录).unwrap();
        let 已读 = 目录.join("ready");
        let 脚本 = r#"$first=[Console]::In.ReadLine() | ConvertFrom-Json; for ($i=0; $i -lt 30; $i++) { [Console]::Out.WriteLine('{"method":"notice"}') }; [Console]::Out.WriteLine('{"id":'+$first.id+',"result":{}}'); $stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $read=0; while ($read -lt $buffer.Length) { $n=$stream.Read($buffer,$read,$buffer.Length-$read); if ($n -eq 0) { exit 2 }; $read += $n }; [IO.File]::WriteAllText('READY','ready'); Start-Sleep -Seconds 60"#.replace("READY", &已读.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#"IFS= read -r first; i=0; while [ "$i" -lt 30 ]; do printf '%s\n' '{"method":"notice"}'; i=$((i+1)); done; printf '%s\n' '{"id":1,"result":{}}'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; : > 'READY'; exec sleep 60"#.replace("READY", &已读.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 首响应 = 连接.请求带事件水位("first", json!({})).await.unwrap();
        assert_eq!(首响应.事件水位, 30);
        let 副本 = 连接.clone();
        let 大请求 = tokio::spawn(async move {
            副本
                .请求("blocked", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
                .await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !已读.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        for 序号 in 1..=30 {
            let (实际, _) = tokio::time::timeout(Duration::from_secs(10), 事件.recv带序号())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(实际, 序号);
        }
        assert!(!大请求.is_finished());
        assert!(matches!(连接.关闭().await, Ok(())));
        let _ = 大请求.await;
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 写入阻塞期间交付通知响应审批并保持水位() {
        let 标识 = format!(
            "twinny-write-events-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let 目录 = std::env::temp_dir().join(标识);
        std::fs::create_dir(&目录).unwrap();
        let 放行 = 目录.join("release");
        let 脚本 = r#"$first=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"ready"}'); $stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $read=0; while ($read -lt $buffer.Length) { $n=$stream.Read($buffer,$read,$buffer.Length-$read); if ($n -eq 0) { exit 2 }; $read += $n }; [Console]::Out.WriteLine('{"method":"notice","params":{"index":1}}'); [Console]::Out.WriteLine('{"id":'+$first.id+',"result":{"first":true}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approval"}'); [Console]::Out.WriteLine('{"method":"notice","params":{"index":2}}'); while (!(Test-Path -LiteralPath 'RELEASE')) { Start-Sleep -Milliseconds 10 }; READ_REMAINDER [Console]::Out.WriteLine('{"method":"notice","params":{"index":3}}'); [Console]::Out.WriteLine('{"id":2,"result":{"ok":true}}'); $approval=$reader.ReadLine() | ConvertFrom-Json; if ($approval.id -ne 'approval' -or $approval.result.decision -ne 'yes') { exit 4 }; [Console]::Out.WriteLine('{"method":"approved"}'); Start-Sleep -Seconds 60"#
            .replace("RELEASE", &放行.to_string_lossy().replace("'", "''"))
            .replace("READ_REMAINDER", windows_read_remainder());
        let 脚本_unix = r#"IFS= read -r first; printf '%s\n' '{"method":"ready"}'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"method":"notice","params":{"index":1}}' '{"id":1,"result":{"first":true}}' '{"id":"approval","method":"approval"}' '{"method":"notice","params":{"index":2}}'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r remainder; printf '%s\n' '{"method":"notice","params":{"index":3}}' '{"id":2,"result":{"ok":true}}'; IFS= read -r approval; case "$approval" in *'"id":"approval"'*'"decision":"yes"'*|*'"decision":"yes"'*'"id":"approval"'*) ;; *) exit 4;; esac; printf '%s\n' '{"method":"approved"}'; exec sleep 60"#
            .replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 首连接 = 连接.clone();
        let 首请求 =
            tokio::spawn(async move { 首连接.请求带事件水位("first", json!({})).await });
        assert!(matches!(
            事件.recv带序号().await,
            Some((1, AppServerEvent::Notification(_)))
        ));
        let 副本 = 连接.clone();
        let 大请求 = tokio::spawn(async move {
            副本
                .请求带事件水位("blocked", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
                .await
        });
        let (序号, 第一) = tokio::time::timeout(Duration::from_secs(10), 事件.recv带序号())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(序号, 2);
        assert!(matches!(第一, AppServerEvent::Notification(值) if 值["params"]["index"] == 1));
        let 首响应 = tokio::time::timeout(Duration::from_secs(10), 首请求)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(首响应.事件水位, 2);
        assert_eq!(首响应.结果.unwrap(), json!({"first":true}));
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv带序号()).await.unwrap(), Some((3, AppServerEvent::ServerRequest(值))) if 值["id"] == "approval")
        );
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv带序号()).await.unwrap(), Some((4, AppServerEvent::Notification(值))) if 值["params"]["index"] == 2)
        );
        assert!(!大请求.is_finished());
        let 审批连接 = 连接.clone();
        let 审批 = tokio::spawn(async move {
            审批连接
                .回复服务端(json!("approval"), json!({"decision":"yes"}))
                .await
        });
        std::fs::write(&放行, "release").unwrap();
        let 响应 = tokio::time::timeout(Duration::from_secs(10), 大请求)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(响应.事件水位, 5);
        assert_eq!(响应.结果.unwrap(), json!({"ok":true}));
        assert!(
            matches!(事件.recv带序号().await, Some((5, AppServerEvent::Notification(值))) if 值["params"]["index"] == 3)
        );
        tokio::time::timeout(Duration::from_secs(10), 审批)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv带序号()).await.unwrap(), Some((6, AppServerEvent::Notification(值))) if 值["method"] == "approved")
        );
        assert!(matches!(连接.关闭().await, Ok(())));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    #[ignore = "需要指定官方 Codex 可执行文件及隔离目录"]
    async fn 官方进程握手后可通过连接查询账户状态() {
        let 可执行文件 = std::env::var_os("TWINNY_TEST_CODEX").expect("Codex 可执行文件");
        let 主目录 = std::env::var_os("TWINNY_TEST_HOME").expect("隔离目录");
        let mut 进程 = AppServerProcess::spawn(
            &可执行文件,
            &std::env::temp_dir(),
            Some(std::path::Path::new(&主目录)),
        )
        .await
        .unwrap();
        进程
            .initialize(
                99,
                json!({"clientInfo":{"name":"twinny-test","version":"0.1.0"},"capabilities":null}),
            )
            .await
            .unwrap();
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let 账户 = tokio::time::timeout(
            Duration::from_secs(20),
            连接.请求("account/read", json!({"refreshToken":false})),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(账户.get("account").is_some());
        assert!(matches!(连接.关闭().await, Ok(())));
        消费者.await.unwrap();
    }

    #[tokio::test]
    async fn 并发请求按编号匹配乱序响应() {
        let 进程 = test_app_server(
            r#"$首个请求=[Console]::In.ReadLine() | ConvertFrom-Json; $第二个请求=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":' + $第二个请求.id + ',"result":{"method":"' + $第二个请求.method + '"}}'); [Console]::Out.WriteLine('{"id":' + $首个请求.id + ',"result":{"method":"' + $首个请求.method + '"}}'); $第三个请求=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":' + $第三个请求.id + ',"result":{"method":"' + $第三个请求.method + '"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r first_request; IFS= read -r second_request; printf '%s\n' '{"id":2,"result":{"method":"second"}}' '{"id":1,"result":{"method":"first"}}'; IFS= read -r third_request; printf '%s\n' '{"id":3,"result":{"method":"third"}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 第一连接 = 连接.clone();
        let 第一 = tokio::spawn(async move { 第一连接.请求("first", json!({})).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        let 第二连接 = 连接.clone();
        let 第二 = tokio::spawn(async move { 第二连接.请求("second", json!({})).await });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), 第二)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            json!({"method":"second"})
        );
        assert_eq!(第一.await.unwrap().unwrap(), json!({"method":"first"}));
        assert_eq!(
            连接.请求("third", json!({})).await.unwrap(),
            json!({"method":"third"})
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 已发送请求的调用方取消后仍能处理后续响应() {
        let 进程 = test_app_server(
            r#"$首个请求=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"received"}'); $第二个请求=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":' + $首个请求.id + ',"result":{}}'); [Console]::Out.WriteLine('{"id":' + $第二个请求.id + ',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r first_request; printf '%s\n' '{"method":"received"}'; IFS= read -r second_request; printf '%s\n' '{"id":1,"result":{}}' '{"id":2,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 请求连接 = 连接.clone();
        let 请求 = tokio::spawn(async move { 请求连接.请求("first", json!({})).await });
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                .await
                .unwrap(),
            Some(AppServerEvent::Notification(_))
        ));
        请求.abort();
        let _ = 请求.await;
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), 连接.请求("second", json!({})))
                .await
                .unwrap()
                .unwrap(),
            json!({"ok":true})
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 满载只拒绝新请求并回收取消后的内部槽() {
        let 进程 = test_app_server(
            r#"for ($i=0; $i -lt 64; $i++) { $null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"received"}') }; $next=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":1,"result":{"stale":true}}'); [Console]::Out.WriteLine('{"id":'+$next.id+',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"i=0; while [ "$i" -lt 64 ]; do IFS= read -r request; printf '%s\n' '{"method":"received"}'; i=$((i+1)); done; IFS= read -r next; printf '%s\n' '{"id":1,"result":{"stale":true}}' '{"id":65,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let mut 请求集 = Vec::new();
        for _ in 0..待回复上限 {
            let 请求连接 = 连接.clone();
            请求集.push(tokio::spawn(async move {
                请求连接.请求("never", json!({})).await
            }));
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                    .await
                    .unwrap(),
                Some(AppServerEvent::Notification(_))
            ));
        }
        assert!(matches!(
            连接.请求("overflow", json!({})).await,
            Err(连接错误::请求过多)
        ));
        let 首个 = 请求集.remove(0);
        首个.abort();
        let _ = 首个.await;
        let 结果 = tokio::time::timeout(Duration::from_secs(10), 连接.请求("next", json!({})))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(结果, json!({"ok":true}));
        for 请求 in 请求集 {
            请求.abort();
        }
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 关闭可中断阻塞的请求写入并回收进程() {
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 请求连接 = 连接.clone();
        let 请求 = tokio::spawn(async move {
            请求连接
                .请求("test", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
                .await
        });
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert!(!请求.is_finished(), "夹具未阻塞写入");
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(5), 连接.关闭())
                .await
                .expect("关闭被写入阻塞"),
            Ok(())
        ));
        assert!(matches!(请求.await.unwrap(), Err(连接错误::已断开)));
    }

    #[tokio::test]
    async fn 未恢复读取时整帧写入期限关闭并回收连接() {
        let 进程 = test_app_server(
            r#"Start-Sleep -Seconds 3; [Console]::Out.WriteLine('{"method":"fixture/ready"}'); $s=[Console]::OpenStandardInput(); $b=New-Object byte[] 4096; $n=0; while ($n -lt 4096) { $r=$s.Read($b,$n,4096-$n); if ($r -eq 0) { exit 2 }; $n += $r }; [Console]::Out.WriteLine('{"method":"partial"}'); Start-Sleep -Seconds 60"#,
            r#"sleep 3; printf '%s\n' '{"method":"fixture/ready"}'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"method":"partial"}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动含写入期限(进程, Duration::from_secs(2));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(20), 事件.recv()).await.expect("夹具未启动"),
            Some(AppServerEvent::Notification(value)) if value["method"] == "fixture/ready"
        ));
        let 副本 = 连接.clone();
        let 请求 = tokio::spawn(async move {
            副本
                .请求("large", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
                .await
        });
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                .await
                .unwrap(),
            Some(AppServerEvent::Notification(value)) if value["method"] == "partial"
        ));
        请求.abort();
        let _ = 请求.await;
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 连接.请求("next", json!({})))
                .await
                .unwrap(),
            Err(连接错误::已断开)
        ));
        assert!(
            tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn 内部屏障取消排队前确认未发送() {
        let (命令, mut 接收) = mpsc::channel(1);
        let (关闭请求, _) = mpsc::channel(1);
        let (_清理发送, 清理结果) = watch::channel(None);
        let (占位回复, _占位接收) = oneshot::channel();
        命令
            .try_send(命令::请求 {
                方法: "placeholder".into(),
                参数: json!({}),
                回复: 占位回复,
                有序标识: None,
                写入跟踪: None,
            })
            .unwrap_or_else(|_| panic!("queue"));
        let 连接 = Codex连接 {
            命令,
            关闭请求,
            清理结果,
            有序编号: Arc::new(AtomicU64::new(1)),
            空位模式: false,
            有序注册表: Arc::new(Mutex::new(HashMap::new())),
        };
        let (mut 响应, 屏障) = 连接.发起内部请求("cancelled", json!({}));
        响应.取消();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), 屏障.等待())
                .await
                .unwrap()
                .unwrap(),
            写入终结::未发送
        );
        assert!(matches!(接收.try_recv(), Ok(命令::请求 { .. })));
        assert!(matches!(
            接收.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[tokio::test]
    async fn 内部屏障取消已入队请求后不写帧() {
        let 进程 = test_app_server(
            r#"$r = [Console]::In.ReadLine() | ConvertFrom-Json; if ($r.method -ne 'safe' -or $r.id -ne 1) { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r r; case "$r" in *'"method":"safe"'*) printf '%s\n' '{"id":1,"result":{"ok":true}}'; exec sleep 60 ;; *) exit 2 ;; esac"#,
        ).await;
        let (命令发送, 命令接收) = mpsc::channel(命令容量);
        let (关闭发送, 关闭接收) = mpsc::channel(1);
        let (事件发送, _事件接收) = mpsc::channel(事件容量);
        let (回复, 接收) = oneshot::channel();
        let (取消, 取消接收) = watch::channel(false);
        let (终结, 屏障) = oneshot::channel();
        命令发送
            .try_send(命令::请求 {
                方法: "cancelled".into(),
                参数: json!({}),
                回复,
                有序标识: None,
                写入跟踪: Some(写入跟踪 {
                    取消: 取消接收,
                    终结,
                }),
            })
            .unwrap_or_else(|_| panic!("queue"));
        let mut 响应 = 内部请求响应 {
            接收,
            取消,
            有序状态: None,
        };
        响应.取消();
        let 客户端编号 = Arc::new(Mutex::new(HashSet::new()));
        let (清理发送, 清理接收) = watch::channel(None);
        tokio::spawn(运行连接(
            进程,
            命令接收,
            关闭通道 {
                请求: 关闭接收,
                清理: 清理发送,
            },
            事件发送,
            客户端编号,
            整帧写入期限,
            空位配置 {
                启用: false,
                序号: Arc::new(Mutex::new(HashSet::new())),
                消费期限: 消费等待期限,
            },
        ));
        let 连接 = Codex连接 {
            命令: 命令发送,
            关闭请求: 关闭发送,
            清理结果: 清理接收,
            有序编号: Arc::new(AtomicU64::new(1)),
            空位模式: false,
            有序注册表: Arc::new(Mutex::new(HashMap::new())),
        };
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), 写入终结屏障(屏障).等待())
                .await
                .unwrap()
                .unwrap(),
            写入终结::未发送
        );
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), 连接.请求("safe", json!({})))
                .await
                .unwrap()
                .unwrap(),
            json!({"ok":true})
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 写屏障发送端丢失不能当作关闭() {
        let (发送, 接收) = oneshot::channel();
        drop(发送);
        assert!(matches!(
            写入终结屏障(接收).等待().await,
            Err(连接错误::已断开)
        ));
    }

    async fn 测试内部写屏障(提前响应: bool, 关闭连接: bool, 自动超时: bool) {
        static 计数: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-barrier-{}-{}",
            std::process::id(),
            计数.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir(&目录).unwrap();
        let 已读 = 目录.join("ready");
        let 放行 = 目录.join("release");
        let 先回复 = if 提前响应 {
            r#"[Console]::Out.WriteLine('{"id":1,"result":{"early":true}}');"#
        } else {
            ""
        };
        let windows_fixture_script = r#"$stdin=[Console]::OpenStandardInput(); $prefetch_buffer=New-Object byte[] 4096; $total_bytes_read=0; while ($total_bytes_read -lt $prefetch_buffer.Length) { $bytes_read=$stdin.Read($prefetch_buffer,$total_bytes_read,$prefetch_buffer.Length-$total_bytes_read); if ($bytes_read -eq 0) { exit 2 }; $total_bytes_read += $bytes_read }; EARLY [IO.File]::WriteAllText('READY','ready'); while (!(Test-Path -LiteralPath 'RELEASE')) { Start-Sleep -Milliseconds 10 }; READ_REMAINDER LATE $next=$reader.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$next.id+',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#
            .replace("EARLY", 先回复).replace("LATE", if 提前响应 { "" } else { r#"[Console]::Out.WriteLine('{"id":1,"result":{"stale":true}}');"# })
            .replace("READ_REMAINDER", windows_read_remainder())
            .replace("READY", &已读.to_string_lossy().replace("'", "''"))
            .replace("RELEASE", &放行.to_string_lossy().replace("'", "''"));
        let unix_fixture_script = r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; EARLY : > 'READY'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r remainder; LATE IFS= read -r next; printf '%s\n' '{"id":2,"result":{"ok":true}}'; exec sleep 60"#
            .replace("EARLY", if 提前响应 { r#"printf '%s\n' '{"id":1,"result":{"early":true}}';"# } else { "" })
            .replace("LATE", if 提前响应 { "" } else { r#"printf '%s\n' '{"id":1,"result":{"stale":true}}';"# })
            .replace("READY", &已读.to_string_lossy().replace("'", "'\\''"))
            .replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&windows_fixture_script, &unix_fixture_script).await;
        let (连接, mut 事件) = Codex连接::启动含写入期限(
            进程,
            Duration::from_secs(if 自动超时 { 4 } else { 10 }),
        );
        let (mut 响应, 屏障) =
            连接.发起内部请求("first", json!({"payload":"x".repeat(2 * 1024 * 1024)}));
        let mut 屏障等待 = Box::pin(屏障.等待());
        tokio::time::timeout(Duration::from_secs(10), async {
            while !已读.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        if 提前响应 {
            let 结果 = tokio::time::timeout(Duration::from_secs(5), 响应.等待())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(结果.结果.unwrap(), json!({"early":true}));
            assert_eq!(结果.事件水位, 0);
        } else {
            响应.取消();
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut 屏障等待)
                .await
                .is_err()
        );
        // 关闭后写端可能确认已终结，也可能无法确认；两者都不能证明完整帧已送达。
        if 自动超时 {
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(15), &mut 屏障等待)
                    .await
                    .unwrap(),
                Err(连接错误::已断开) | Ok(写入终结::已派发写入结束且写端关闭)
            ));
        } else if 关闭连接 {
            let 关闭 = tokio::spawn({
                let 连接 = 连接.clone();
                async move { 连接.关闭().await }
            });
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(15), &mut 屏障等待)
                    .await
                    .unwrap(),
                Err(连接错误::已断开) | Ok(写入终结::已派发写入结束且写端关闭)
            ));
            assert!(matches!(关闭.await.unwrap(), Ok(())));
        } else {
            std::fs::write(&放行, "release").unwrap();
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(10), &mut 屏障等待)
                    .await
                    .unwrap()
                    .unwrap(),
                写入终结::已写完整帧
            );
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(10), 连接.请求("next", json!({})))
                    .await
                    .unwrap()
                    .unwrap(),
                json!({"ok":true})
            );
            assert!(matches!(
                事件.0.try_recv(),
                Err(mpsc::error::TryRecvError::Empty)
            ));
            assert!(matches!(连接.关闭().await, Ok(())));
        }
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 内部写屏障阻塞期间取消并隔离迟到响应() {
        测试内部写屏障(false, false, false).await;
    }
    #[tokio::test]
    async fn 内部写屏障独立于提前响应() {
        测试内部写屏障(true, false, false).await;
    }
    #[tokio::test]
    async fn 内部写屏障超时后不得声称帧已写完整() {
        测试内部写屏障(false, false, true).await;
    }
    #[tokio::test]
    async fn 内部写屏障关闭时不得声称帧已写完整() {
        测试内部写屏障(false, true, false).await;
    }

    #[tokio::test]
    async fn 无法确认写入终结时返回未知() {
        let (发送, 接收) = oneshot::channel();
        drop(发送);
        assert!(matches!(
            写入终结屏障(接收).等待().await,
            Err(连接错误::已断开)
        ));
    }

    async fn 验证连接结束须等待派发写入的清理(自动超时: bool) {
        let mut 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"method":"started"}'); $流=[Console]::OpenStandardInput(); $缓冲=New-Object byte[] 4096; $已读=0; while ($已读 -lt $缓冲.Length) { $本次=$流.Read($缓冲,$已读,$缓冲.Length-$已读); if ($本次 -eq 0) { exit 2 }; $已读 += $本次 }; [Console]::Out.WriteLine('{"method":"ready"}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"method":"started"}'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"method":"ready"}'; exec sleep 60"#,
        ).await;
        let (进入发送, 进入接收) = oneshot::channel();
        let (放行发送, 放行接收) = oneshot::channel();
        进程.写入等待测试钩子 = Some((进入发送, 放行接收));
        let (连接, mut 事件) = Codex连接::启动含写入期限(
            进程,
            Duration::from_secs(if 自动超时 { 2 } else { 10 }),
        );
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv()).await.unwrap(), Some(AppServerEvent::Notification(v)) if v["method"] == "started")
        );
        let (_响应, 屏障) =
            连接.发起内部请求("blocked", json!({"payload": "x".repeat(2 * 1024 * 1024)}));
        let mut 屏障等待 = Box::pin(屏障.等待());
        let 收到 = tokio::time::timeout(Duration::from_secs(10), 事件.recv())
            .await
            .unwrap();
        assert!(matches!(收到, Some(AppServerEvent::Notification(v)) if v["method"] == "ready"));
        let mut 关闭 = if 自动超时 {
            None
        } else {
            let 连接 = 连接.clone();
            Some(tokio::spawn(async move { 连接.关闭().await }))
        };
        tokio::time::timeout(Duration::from_secs(10), 进入接收)
            .await
            .unwrap()
            .expect("连接关闭必须进入写入清理");
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut 屏障等待)
                .await
                .is_err()
        );
        if let Some(关闭) = &mut 关闭 {
            assert!(
                tokio::time::timeout(Duration::from_millis(100), 关闭)
                    .await
                    .is_err()
            );
        }
        放行发送.send(()).unwrap();
        let 终态 = tokio::time::timeout(Duration::from_secs(10), 屏障等待)
            .await
            .unwrap();
        assert!(matches!(
            终态,
            Err(连接错误::已断开) | Ok(写入终结::已派发写入结束且写端关闭)
        ));
        let 关闭结果 = tokio::time::timeout(Duration::from_secs(10), async {
            match 关闭 {
                Some(关闭) => 关闭.await.unwrap(),
                None => 连接.关闭().await,
            }
        })
        .await
        .expect("关闭未在期限内返回");
        assert!(matches!(关闭结果, Ok(())));
    }

    #[tokio::test]
    async fn 连接关闭须等待派发写入的清理() {
        验证连接结束须等待派发写入的清理(false).await;
    }

    #[tokio::test]
    async fn 写入超时须等待派发写入的清理() {
        验证连接结束须等待派发写入的清理(true).await;
    }

    #[tokio::test]
    async fn 原始发送中断须等待派发写入的清理() {
        let mut 进程 = test_app_server(
            r#"$流=[Console]::OpenStandardInput(); $缓冲=New-Object byte[] 4096; $已读=0; while ($已读 -lt $缓冲.Length) { $本次=$流.Read($缓冲,$已读,$缓冲.Length-$已读); if ($本次 -eq 0) { exit 2 }; $已读 += $本次 }; [Console]::Out.WriteLine('{"method":"ready"}'); Start-Sleep -Seconds 60"#,
            r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"method":"ready"}'; exec sleep 60"#,
        ).await;
        let (进入发送, 进入接收) = oneshot::channel();
        let (放行发送, 放行接收) = oneshot::channel();
        进程.写入等待测试钩子 = Some((进入发送, 放行接收));
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 副本 = 连接.clone();
        let 发送 = tokio::spawn(async move {
            副本
                .发送原始(
                    json!({"method":"blocked","params":{"payload":"x".repeat(2 * 1024 * 1024)}}),
                )
                .await
        });
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv()).await.unwrap(), Some(AppServerEvent::Notification(v)) if v["method"] == "ready")
        );
        let mut 关闭 = tokio::spawn(async move { 连接.关闭().await });
        tokio::time::timeout(Duration::from_secs(10), 进入接收)
            .await
            .unwrap()
            .expect("原始发送中断必须等待写入清理");
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut 关闭)
                .await
                .is_err()
        );
        放行发送.send(()).unwrap();
        assert!(matches!(发送.await.unwrap(), Err(连接错误::已断开)));
        assert!(matches!(关闭.await.unwrap(), Ok(())));
    }

    async fn 验证写入中取消后连接可继续(审批: bool, 原始: bool) {
        static 计数: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let 标识 = format!(
            "twinny-write-cancel-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            计数.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let 目录 = std::env::temp_dir().join(标识);
        std::fs::create_dir(&目录).unwrap();
        let 已读 = 目录.join("ready");
        let 放行 = 目录.join("release");
        let 前置 = if 审批 {
            r#"[Console]::Out.WriteLine('{"id":"approval","method":"approval"}');"#
        } else {
            ""
        };
        let 上游回复 = if 审批 {
            ""
        } else {
            r#"[Console]::Out.WriteLine('{"id":1,"result":{"stale":true}}');"#
        };
        let 脚本 = r#"PREFIX $stream=[Console]::OpenStandardInput(); $buffer=New-Object byte[] 4096; $read=0; while ($read -lt $buffer.Length) { $n=$stream.Read($buffer,$read,$buffer.Length-$read); if ($n -eq 0) { exit 2 }; $read += $n }; [IO.File]::WriteAllText('READY','ready'); while (!(Test-Path -LiteralPath 'RELEASE')) { Start-Sleep -Milliseconds 10 }; READ_REMAINDER LATE $next=$reader.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":'+$next.id+',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#
            .replace("PREFIX", 前置).replace("LATE", 上游回复)
            .replace("READ_REMAINDER", windows_read_remainder())
            .replace("READY", &已读.to_string_lossy().replace("'", "''"))
            .replace("RELEASE", &放行.to_string_lossy().replace("'", "''"));
        let 前置 = if 审批 {
            r#"printf '%s\n' '{"id":"approval","method":"approval"}';"#
        } else {
            ""
        };
        let 上游回复 = if 审批 {
            ""
        } else {
            r#"printf '%s\n' '{"id":1,"result":{"stale":true}}';"#
        };
        let 脚本_unix = r#"PREFIX dd bs=4096 count=1 of=/dev/null 2>/dev/null; : > 'READY'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r remainder; LATE IFS= read -r next; printf '%s\n' 'NEXT'; exec sleep 60"#
            .replace("PREFIX", 前置).replace("LATE", 上游回复)
            .replace("READY", &已读.to_string_lossy().replace("'", "'\\''"))
            .replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"))
            .replace("NEXT", if 审批 { r#"{"id":1,"result":{"ok":true}}"# } else { r#"{"id":2,"result":{"ok":true}}"# });
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        if 审批 {
            assert!(matches!(
                事件.recv().await,
                Some(AppServerEvent::ServerRequest(_))
            ));
        }
        let 请求连接 = 连接.clone();
        let 请求 = tokio::spawn(async move {
            if 审批 {
                请求连接
                    .回复服务端(
                        json!("approval"),
                        json!({"payload":"x".repeat(2 * 1024 * 1024)}),
                    )
                    .await
                    .map(|_| ())
            } else if 原始 {
                请求连接
                    .发送原始可取消(json!({"id":"client","method":"first","params":{"payload":"x".repeat(2 * 1024 * 1024)}}))
                    .await
                    .map(|_| ())
            } else {
                请求连接
                    .请求("first", json!({"payload":"x".repeat(2 * 1024 * 1024)}))
                    .await
                    .map(|_| ())
            }
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !已读.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(!请求.is_finished());
        请求.abort();
        let _ = 请求.await;
        let 后续连接 = 连接.clone();
        let 后续 = tokio::spawn(async move { 后续连接.请求("next", json!({})).await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!后续.is_finished());
        std::fs::write(&放行, "release").unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), 后续)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            json!({"ok":true})
        );
        assert!(
            matches!(事件.0.try_recv(), Err(mpsc::error::TryRecvError::Empty)),
            "迟到外部响应不应交付"
        );
        assert!(matches!(连接.关闭().await, Ok(())));
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 取消写入中的请求等待完整帧并隔离迟到响应() {
        验证写入中取消后连接可继续(false, false).await;
    }

    #[tokio::test]
    async fn 取消写入中的外部请求隔离迟到响应() {
        验证写入中取消后连接可继续(false, true).await;
    }

    #[tokio::test]
    async fn 取消写入中的审批回复后连接仍可继续() {
        验证写入中取消后连接可继续(true, false).await;
    }

    #[tokio::test]
    async fn 已取消且尚未发送的请求不会执行() {
        let 进程 = test_app_server(
            r#"$request = [Console]::In.ReadLine() | ConvertFrom-Json; if ($request.method -ne 'safe' -or $request.id -ne 1) { exit 2 }; [Console]::Out.WriteLine('{"id":1,"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; case "$request" in *'"method":"safe"'*'"id":1'*|*'"id":1'*'"method":"safe"'*) printf '%s\n' '{"id":1,"result":{"ok":true}}'; exec sleep 60 ;; *) exit 2 ;; esac"#,
        ).await;
        let (命令发送, 命令接收) = mpsc::channel(命令容量);
        let (关闭发送, 关闭接收) = mpsc::channel(1);
        let (事件发送, _事件接收) = mpsc::channel(事件容量);
        let (回复, 接收) = oneshot::channel();
        drop(接收);
        命令发送
            .send(命令::请求 {
                方法: "cancelled".into(),
                参数: json!({}),
                回复,
                有序标识: None,
                写入跟踪: None,
            })
            .await
            .unwrap();
        let 客户端编号 = Arc::new(Mutex::new(HashSet::new()));
        let (清理发送, 清理接收) = watch::channel(None);
        tokio::spawn(运行连接(
            进程,
            命令接收,
            关闭通道 {
                请求: 关闭接收,
                清理: 清理发送,
            },
            事件发送,
            客户端编号.clone(),
            整帧写入期限,
            空位配置 {
                启用: false,
                序号: Arc::new(Mutex::new(HashSet::new())),
                消费期限: 消费等待期限,
            },
        ));
        let 连接 = Codex连接 {
            命令: 命令发送,
            关闭请求: 关闭发送,
            清理结果: 清理接收,
            有序编号: Arc::new(AtomicU64::new(1)),
            空位模式: false,
            有序注册表: Arc::new(Mutex::new(HashMap::new())),
        };
        let 结果 = tokio::time::timeout(Duration::from_secs(10), 连接.请求("safe", json!({})))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(结果, json!({"ok": true}));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 已取消且尚未发送的审批回复不会执行() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"id":"approval-1","method":"item/commandExecution/requestApproval","params":{}}'); $回复 = [Console]::In.ReadLine() | ConvertFrom-Json; if ($回复.id -ne 'approval-1' -or $回复.result.decision -ne 'decline') { exit 2 }; [Console]::Out.WriteLine('{"method":"verified"}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"id":"approval-1","method":"item/commandExecution/requestApproval","params":{}}'; IFS= read -r reply; case "$reply" in *'"id":"approval-1"'*'"decision":"decline"'*|*'"decision":"decline"'*'"id":"approval-1"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"verified"}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                .await
                .unwrap()
                .unwrap(),
            AppServerEvent::ServerRequest(_)
        ));
        let (回复, 接收) = oneshot::channel();
        连接
            .命令
            .try_send(命令::回复服务端 {
                编号: json!("approval-1"),
                内容: 服务端回复::结果(json!({"decision":"accept"})),
                回复,
            })
            .unwrap();
        drop(接收);
        连接
            .回复服务端(json!("approval-1"), json!({"decision":"decline"}))
            .await
            .unwrap();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 事件.recv()).await.unwrap().unwrap(),
            AppServerEvent::Notification(value) if value["method"] == "verified"
        ));
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 慢消费者不会丢失事件或中断连接() {
        let 进程 = test_app_server(
            r#"$null = [Console]::In.ReadLine(); for ($i=0; $i -lt 32; $i++) { [Console]::Out.WriteLine('{"method":"notice","params":{"index":' + $i + '}}') }; [Console]::Out.WriteLine('{"id":1,"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; i=0; while [ "$i" -lt 32 ]; do printf '{"method":"notice","params":{"index":%s}}\n' "$i"; i=$((i+1)); done; printf '%s\n' '{"id":1,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 请求连接 = 连接.clone();
        let 请求 = tokio::spawn(async move { 请求连接.请求("test", json!({})).await });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(10), 请求)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
            json!({"ok":true})
        );
        for 索引 in 0..32 {
            let 消息 = tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(
                matches!(消息, AppServerEvent::Notification(value) if value["params"]["index"] == 索引)
            );
        }
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 服务端已解决通知释放审批容量并拒绝迟到回复() {
        let 进程 = test_app_server(
            r#"for ($i=0; $i -lt 65; $i++) { [Console]::Out.WriteLine('{"id":' + $i + ',"method":"item/commandExecution/requestApproval","params":{}}'); [Console]::Out.WriteLine('{"method":"serverRequest/resolved","params":{"threadId":"t","requestId":' + $i + '}}'); $request=[Console]::In.ReadLine() | ConvertFrom-Json; if ($request.method -ne 'ack') { exit 2 }; [Console]::Out.WriteLine('{"id":' + $request.id + ',"result":{}}') }; $request=[Console]::In.ReadLine() | ConvertFrom-Json; [Console]::Out.WriteLine('{"id":' + $request.id + ',"result":{"ok":true}}'); Start-Sleep -Seconds 60"#,
            r#"i=0; while [ "$i" -lt 65 ]; do printf '{"id":%s,"method":"item/commandExecution/requestApproval","params":{}}\n' "$i"; printf '{"method":"serverRequest/resolved","params":{"threadId":"t","requestId":%s}}\n' "$i"; IFS= read -r request; case "$request" in *'"method":"ack"'*) ;; *) exit 2;; esac; printf '{"id":%s,"result":{}}\n' "$((i+1))"; i=$((i+1)); done; IFS= read -r request; printf '%s\n' '{"id":66,"result":{"ok":true}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        for 索引 in 0..65 {
            for _ in 0..2 {
                tokio::time::timeout(Duration::from_secs(10), 事件.recv())
                    .await
                    .unwrap()
                    .expect("审批事件丢失");
            }
            tokio::time::timeout(
                Duration::from_secs(10),
                连接.请求("ack", json!({"index":索引})),
            )
            .await
            .unwrap()
            .unwrap();
        }
        assert!(matches!(
            连接.回复服务端(json!(0), json!({})).await,
            Err(连接错误::服务端请求不存在)
        ));
        assert_eq!(
            连接.请求("probe", json!({})).await.unwrap(),
            json!({"ok":true})
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 未解决审批超过上限时关闭连接() {
        let 进程 = test_app_server(
            r#"for ($i=0; $i -lt 65; $i++) { [Console]::Out.WriteLine('{"id":' + $i + ',"method":"item/commandExecution/requestApproval","params":{}}') }; Start-Sleep -Seconds 60"#,
            r#"i=0; while [ "$i" -lt 65 ]; do printf '{"id":%s,"method":"item/commandExecution/requestApproval","params":{}}\n' "$i"; i=$((i+1)); done; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        tokio::time::timeout(Duration::from_secs(10), async {
            while 事件.recv().await.is_some() {}
        })
        .await
        .expect("审批超限后连接未关闭");
        assert!(matches!(
            连接.请求("after", json!({})).await,
            Err(连接错误::已断开)
        ));
    }

    #[tokio::test]
    async fn 事件积压保持反压直到期限后请求失败并清理连接() {
        let 进程 = test_app_server(
            r#"$null=[Console]::In.ReadLine(); for ($i=0; $i -lt 100; $i++) { [Console]::Out.WriteLine('{"method":"notice"}') }; Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; i=0; while [ "$i" -lt 100 ]; do printf '%s\n' '{"method":"notice"}'; i=$((i+1)); done; exec sleep 60"#,
        ).await;
        let (连接, _事件) =
            Codex连接::启动含消费期限(进程, 整帧写入期限, false, Duration::from_secs(2));
        let 结果 = tokio::time::timeout(Duration::from_secs(10), 连接.请求("test", json!({})))
            .await
            .unwrap();
        assert!(matches!(结果, Err(连接错误::事件积压)));
        assert!(matches!(
            连接.请求("after", json!({})).await,
            Err(连接错误::已断开)
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn 写入失败及背压后暂存通知按序交付() {
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-写入失败排空-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 放行文件 = 目录.join("放行");
        let 完成文件 = 目录.join("写入完成");
        let 脚本 = r#"exec 0<&-; printf '%s\n' '{"method":"ready"}'; while [ ! -f "$1" ]; do sleep 0.01; done; i=0; while [ "$i" -lt 81 ]; do printf '{"method":"notice","params":{"i":%s}}\n' "$i"; i=$((i+1)); done; : > "$2"; exec sleep 5"#;
        let mut 进程 = crate::codex::app_server::tests::test_app_server_with_unix_args(
            脚本,
            &[
                std::ffi::OsStr::new("twinny-test"),
                放行文件.as_os_str(),
                完成文件.as_os_str(),
            ],
        )
        .await;
        let (到达, 等待到达) = oneshot::channel();
        let (放行, 等待放行) = oneshot::channel();
        进程.写入失败测试钩子 = Some((到达, 等待放行));
        let (连接, mut 事件) = Codex连接::启动(进程);
        assert!(
            matches!(事件.recv().await, Some(AppServerEvent::Notification(值)) if 值["method"] == "ready")
        );
        let 请求 = tokio::spawn(async move { 连接.请求("test", json!({})).await });
        tokio::time::timeout(Duration::from_secs(5), 等待到达)
            .await
            .unwrap()
            .unwrap();
        std::fs::write(&放行文件, "").unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !完成文件.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("夹具未写完通知");
        放行.send(()).unwrap();
        let 结果 = tokio::time::timeout(Duration::from_secs(5), 请求)
            .await
            .unwrap()
            .unwrap();
        assert!(结果.is_err());
        let mut 下个 = 0;
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(事件) = 事件.recv().await {
                if let AppServerEvent::Notification(值) = 事件 {
                    assert_eq!(值["params"]["i"], 下个);
                    下个 += 1;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(下个, 事件容量 + 事件积压上限 + 1);
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 事件通道满时自然退出先清理再按序交付() {
        let 进程 = test_app_server(
            r#"for ($i=0; $i -lt 20; $i++) { [Console]::Out.WriteLine('{"method":"notice","params":{"i":'+$i+'}}') }; exit 7"#,
            r#"i=0; while [ "$i" -lt 20 ]; do printf '{"method":"notice","params":{"i":%s}}\n' "$i"; i=$((i+1)); done; exit 7"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        tokio::time::timeout(Duration::from_secs(15), async {
            while 事件.0.len() < 事件容量 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("接收通道未填满");
        let 报告 = tokio::time::timeout(Duration::from_secs(5), 连接.清理报告())
            .await
            .expect("未消费时清理被队列排空阻塞")
            .unwrap();
        assert_eq!(报告.root_status.and_then(|s| s.code()), Some(7));
        assert!(matches!(
            报告.tree,
            TreeCleanup::Unknown { .. } | TreeCleanup::Failed { .. }
        ));
        let mut 下一通知 = 0;
        let mut 退出码 = None;
        let mut 最后序号 = 0;
        tokio::time::timeout(Duration::from_secs(15), async {
            while let Some((序号, 项)) = 事件.recv带序号().await {
                assert_eq!(序号, 最后序号 + 1);
                最后序号 = 序号;
                match 项 {
                    AppServerEvent::Notification(v) => {
                        assert_eq!(v["params"]["i"], 下一通知);
                        下一通知 += 1;
                    }
                    AppServerEvent::Exited(s) => {
                        assert_eq!(下一通知, 20);
                        退出码 = s.code();
                    }
                    _ => {}
                }
            }
        })
        .await
        .expect("恢复读取后事件未排空");
        assert_eq!(下一通知, 20);
        assert_eq!(退出码, Some(7));
    }

    #[tokio::test]
    async fn 事件未消费时进程退出仍释放待处理请求() {
        let 进程 = test_app_server(
            r#"$null=[Console]::In.ReadLine(); for ($i=0; $i -lt 32; $i++) { [Console]::Out.WriteLine('{"method":"notice"}') }; exit 0"#,
            r#"IFS= read -r request; i=0; while [ "$i" -lt 32 ]; do printf '%s\n' '{"method":"notice"}'; i=$((i+1)); done; exit 0"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 连接.请求("test", json!({})))
                .await
                .unwrap(),
            Err(连接错误::已断开)
        ));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), 连接.关闭())
                .await
                .unwrap(),
            Ok(())
        ));
    }

    #[tokio::test]
    async fn 服务端请求可返回结构化错误且不可重复回复() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"id":"approval-1","method":"item/tool/call","params":{}}'); $回复 = [Console]::In.ReadLine() | ConvertFrom-Json; if ($回复.id -ne 'approval-1' -or $回复.error.code -ne -32603 -or $回复.error.data.reason -ne 'denied' -or $null -ne $回复.result) { exit 2 }; [Console]::Out.WriteLine('{"method":"verified"}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"id":"approval-1","method":"item/tool/call","params":{}}'; IFS= read -r reply; case "$reply" in *'"id":"approval-1"'*'"code":-32603'*'"reason":"denied"'*|*'"code":-32603'*'"reason":"denied"'*'"id":"approval-1"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"verified"}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 请求 = tokio::time::timeout(Duration::from_secs(10), 事件.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(请求, AppServerEvent::ServerRequest(_)));
        连接
            .回复服务端错误(
                json!("approval-1"),
                -32603,
                "failed".into(),
                Some(json!({"reason":"denied"})),
            )
            .await
            .unwrap();
        assert!(matches!(
            连接.回复服务端(json!("approval-1"), json!({})).await,
            Err(连接错误::服务端请求不存在)
        ));
        assert!(
            matches!(tokio::time::timeout(Duration::from_secs(10), 事件.recv()).await.unwrap().unwrap(), AppServerEvent::Notification(value) if value["method"] == "verified")
        );
        assert!(matches!(连接.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 远端错误保留结构但不向日志泄露内容() {
        let 进程 = test_app_server(
            r#"$null = [Console]::In.ReadLine(); [Console]::Out.WriteLine('{"id":1,"error":{"code":-32000,"message":"sensitive-token"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"id":1,"error":{"code":-32000,"message":"sensitive-token"}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let 错误 = tokio::time::timeout(Duration::from_secs(10), 连接.请求("test", json!({})))
            .await
            .unwrap()
            .unwrap_err();
        assert!(!错误.to_string().contains("sensitive-token"));
        assert!(!format!("{错误:?}").contains("sensitive-token"));
        assert!(matches!(错误, 连接错误::远端(value) if value["message"] == "sensitive-token"));
        let 清理错误 = 连接错误::回收失败("sensitive-token".into());
        assert!(!清理错误.to_string().contains("sensitive-token"));
        assert!(!format!("{清理错误:?}").contains("sensitive-token"));
        assert!(matches!(连接.关闭().await, Ok(())));
    }
}
