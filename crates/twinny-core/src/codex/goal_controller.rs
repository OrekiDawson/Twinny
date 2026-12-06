use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch},
    time::Instant,
};

use super::{
    app_server::AppServerEvent,
    connection::{Codex事件接收器, Codex连接, 连接流项, 连接错误},
    goal_projection::{目标事件路由, 目标投影, 目标投影错误},
};

/// WIP：尚未接入生产，恢复流程也尚未迁移。
/// 必须从连接启动起独占并按序消费事件，不得先使用无序号接收接口。
/// 调用方必须持续消费事件；消费停止或积压时关闭唯一连接。
pub enum 目标控制事件 {
    /// 仅划分控制器已入队事件，不证明上游读取边界或远端结算。
    恢复本地事件屏障 {
        操作: String,
        线程: String,
        代次: u64,
        请求令牌: u64,
    },
    /// 仅证明该 RPC 水位内的事件及派生事件已先入队，不代表远端 settled。
    恢复响应屏障 {
        操作: String,
        线程: String,
        代次: u64,
        请求令牌: u64,
        上游水位: u64,
    },
    /// 本地未知后已消费到响应水位；不代表远端执行完成或可释放租约。
    响应水位已应用 {
        操作: String,
        线程: String,
        代次: u64,
    },
    上游 {
        序号: u64,
        操作: Option<String>,
        线程: Option<String>,
        事件: AppServerEvent,
    },
    服务端请求 {
        序号: u64,
        操作: Option<String>,
        线程: Option<String>,
        请求: Value,
    },
    /// 投影确认新的活动轮次；对应原始通知已先发送。
    轮次开始 {
        操作: String,
        线程: String,
        轮次: String,
    },
    目标变化 {
        操作: String,
        线程: String,
        目标: Option<Value>,
        已清除: bool,
        来源: 目标更新来源,
        轮次: Option<String>,
    },
    消息 {
        操作: String,
        线程: String,
        标识: String,
        内容: String,
        阶段: Option<String>,
    },
    结果 {
        操作: String,
        线程: String,
        状态: String,
        轮次: Option<String>,
        轮次状态: Option<String>,
        目标: Option<Value>,
        文本: String,
    },
    失败 {
        操作: String,
        线程: String,
        代码: 目标失败代码,
        原因: String,
    },
    可重试错误 {
        操作: String,
        线程: String,
        参数: Value,
    },
    上游错误 {
        操作: String,
        线程: String,
        参数: Value,
    },
}

// 未消费事件（包括接收通道中的事件）共享额度。保守计量 JSON 的节点和容器，
// 而不是仅计量序列化文本；超限时失败关闭，不丢弃旧事件后继续运行。
const 目标事件字节上限: usize = 64 * 1024 * 1024;
const 目标事件数量上限: usize = 8192;
const 目标事件消费时限: Duration = Duration::from_secs(5);

fn 值占用(值: &Value) -> usize {
    let 基础 = std::mem::size_of::<Value>() + 64;
    match 值 {
        Value::String(内容) => 基础.saturating_add(内容.capacity()),
        Value::Array(项) => 项.iter().fold(
            基础.saturating_add(
                项.capacity()
                    .saturating_sub(项.len())
                    .saturating_mul(std::mem::size_of::<Value>()),
            ),
            |总, 值| 总.saturating_add(值占用(值)),
        ),
        Value::Object(项) => 项.iter().fold(基础, |总, (键, 值)| {
            总.saturating_add(键.capacity())
                .saturating_add(64)
                .saturating_add(值占用(值))
        }),
        _ => 基础,
    }
}

fn 事件占用(事件: &目标控制事件) -> usize {
    let s = |值: &String| 值.capacity();
    let o = |值: &Option<String>| 值.as_ref().map_or(0, s);
    let (字符串, 值) = match 事件 {
        目标控制事件::上游 {
            操作, 线程, 事件,
        ..
        } => {
            let (字符串, 值) = match 事件 {
                AppServerEvent::Notification(v)
                | AppServerEvent::ServerRequest(v)
                | AppServerEvent::Response(v)
                | AppServerEvent::Message(v) => (0, Some(v)),
                AppServerEvent::Stderr(v) => (v.capacity(), None),
                _ => (0, None),
            };
            (o(操作).saturating_add(o(线程)).saturating_add(字符串), 值)
        }
        目标控制事件::服务端请求 {
            操作, 线程, 请求,
        ..
        } => (o(操作).saturating_add(o(线程)), Some(请求)),
        目标控制事件::恢复本地事件屏障 { 操作, 线程, .. }
        | 目标控制事件::恢复响应屏障 { 操作, 线程, .. }
        | 目标控制事件::响应水位已应用 { 操作, 线程, .. } => {
            (s(操作).saturating_add(s(线程)), None)
        }
        目标控制事件::轮次开始 {
            操作, 线程, 轮次
        } => (
            s(操作).saturating_add(s(线程)).saturating_add(s(轮次)),
            None,
        ),
        目标控制事件::目标变化 {
            操作,
            线程,
            目标,
            轮次,
            ..
        } => (
            s(操作).saturating_add(s(线程)).saturating_add(o(轮次)),
            目标.as_ref(),
        ),
        目标控制事件::消息 {
            操作,
            线程,
            标识,
            内容,
            阶段,
        } => (
            s(操作)
                .saturating_add(s(线程))
                .saturating_add(s(标识))
                .saturating_add(s(内容))
                .saturating_add(o(阶段)),
            None,
        ),
        目标控制事件::结果 {
            操作,
            线程,
            状态,
            轮次,
            轮次状态,
            目标,
            文本,
        } => (
            s(操作)
                .saturating_add(s(线程))
                .saturating_add(s(状态))
                .saturating_add(o(轮次))
                .saturating_add(o(轮次状态))
                .saturating_add(s(文本)),
            目标.as_ref(),
        ),
        目标控制事件::失败 {
            操作, 线程, 原因,
        ..
        } => (
            s(操作).saturating_add(s(线程)).saturating_add(s(原因)),
            None,
        ),
        目标控制事件::可重试错误 {
            操作, 线程, 参数
        }
        | 目标控制事件::上游错误 {
            操作, 线程, 参数
        } => (s(操作).saturating_add(s(线程)), Some(参数)),
    };
    256_usize
        .saturating_add(字符串)
        .saturating_add(值.map_or(0, 值占用))
}

struct 受限目标事件 {
    事件: 目标控制事件,
    _字节: OwnedSemaphorePermit,
    _数量: OwnedSemaphorePermit,
}

/// 唯一消费者；读取后释放事件额度。is_empty 同时检查待发送批次。
pub struct 目标事件接收器 {
    接收: mpsc::Receiver<受限目标事件>,
    数量: Arc<Semaphore>,
}

impl 目标事件接收器 {
    pub async fn recv(&mut self) -> Option<目标控制事件> {
        self.接收.recv().await.map(|项| 项.事件)
    }
    pub fn is_empty(&self) -> bool {
        self.数量.available_permits() == 目标事件数量上限
    }
    pub fn len(&self) -> usize {
        目标事件数量上限 - self.数量.available_permits()
    }
}

struct 目标事件队列 {
    发送: mpsc::Sender<受限目标事件>,
    待发送: Mutex<VecDeque<受限目标事件>>,
    字节: Arc<Semaphore>,
    数量: Arc<Semaphore>,
    批次起点: Mutex<Option<usize>>,
}

struct 目标事件批次<'a>(&'a 目标事件队列);

impl Drop for 目标事件批次<'_> {
    fn drop(&mut self) {
        self.0.提交批次();
    }
}

impl 目标事件队列 {
    fn try_send(&self, 事件: 目标控制事件) -> Result<(), ()> {
        let 结果 = (|| {
            if self.发送.is_closed() {
                return Err(());
            }
            let 字节 = 事件占用(&事件);
            if 字节 > 目标事件字节上限 {
                return Err(());
            }
            let 字节 = self
                .字节
                .clone()
                .try_acquire_many_owned(字节 as u32)
                .map_err(|_| ())?;
            let 数量 = self.数量.clone().try_acquire_owned().map_err(|_| ())?;
            self.待发送
                .lock()
                .expect("事件队列锁")
                .push_back(受限目标事件 {
                    事件,
                    _字节: 字节,
                    _数量: 数量,
                });
            Ok(())
        })();
        if 结果.is_err() {
            self.撤销批次();
        }
        结果
    }
    fn 开始批次(&self) {
        let mut 起点 = self.批次起点.lock().expect("批次锁");
        assert!(起点.is_none(), "事件批次不能嵌套");
        *起点 = Some(self.待发送.lock().expect("事件队列锁").len());
    }
    fn 批次(&self) -> 目标事件批次<'_> {
        self.开始批次();
        目标事件批次(self)
    }
    fn 提交批次(&self) {
        *self.批次起点.lock().expect("批次锁") = None;
    }
    fn 撤销批次(&self) {
        if let Some(起点) = self.批次起点.lock().expect("批次锁").take() {
            self.待发送.lock().expect("事件队列锁").truncate(起点);
        }
    }
    fn 待发送(&self) -> bool {
        !self.待发送.lock().expect("事件队列锁").is_empty()
    }
    fn 取出(&self) -> Option<受限目标事件> {
        self.待发送.lock().expect("事件队列锁").pop_front()
    }
}

/// 稳定错误码由结构化失败原因决定；远端错误内容不进入通用失败事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 目标失败代码 {
    缺失,
    暂停,
    超时,
    结果未知,
    失败,
    聚合错误,
}

impl 目标失败代码 {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::缺失 => "CODEX_THREAD_GOAL_MISSING",
            Self::暂停 => "CODEX_THREAD_GOAL_PAUSED",
            Self::超时 => "CODEX_THREAD_GOAL_TIMEOUT",
            Self::结果未知 => "CODEX_THREAD_GOAL_OUTCOME_UNKNOWN",
            Self::失败 => "CODEX_THREAD_GOAL_FAILED",
            Self::聚合错误 => "CODEX_THREAD_GOAL_AGGREGATION_ERROR",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum 目标更新来源 {
    通知,
    快照,
}

/// 设置是显式的上游写入，可能覆盖已有目标；获取不会激活暂停的目标。
pub enum 目标操作 {
    设置 {
        objective: String,
    },
    获取,
    /// 只建立投影；恢复设置期间不发起上游请求或发布终态。
    恢复跟踪,
}

pub struct 目标启动参数 {
    pub 操作: String,
    pub 线程: String,
    pub 动作: 目标操作,
    pub 请求超时: Duration,
    /// 零表示不设置 Goal 完成期限；请求超时仍独立生效。
    pub 完成超时: Duration,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum 恢复请求错误 {
    #[error("Recovery ownership was lost; the request outcome may be unknown")]
    租约失权,
    #[error("The Goal does not exist")]
    目标缺失,
    #[error("The official method is not supported")]
    不支持,
    #[error("The official request was rejected")]
    拒绝,
    #[error("The request outcome is unknown")]
    结果未知,
    #[error("The Goal snapshot is invalid or stale")]
    快照无效,
    #[error("The recovery request is invalid or unavailable")]
    不可用,
    #[error("The controller is closed")]
    已关闭,
}

/// 本地截止结果与有序上游事件独立；不代表上游已终止。
#[derive(Debug)]
pub struct 本地结果未知 {
    pub 操作: String,
    pub 线程: String,
    pub 代次: u64,
}

/// 恢复请求本地截止；不代表上游终态或租约可以释放。
#[derive(Debug)]
pub struct 恢复本地结果未知 {
    pub 操作: String,
    pub 线程: String,
    pub 代次: u64,
    pub 请求令牌: u64,
}

/// 运行锁失权的本地提示；不代表远端终态、回调结算或租约可释放。
#[derive(Debug, PartialEq, Eq)]
pub struct 运行租约失权通知 {
    pub 操作: String,
    pub 线程: String,
    pub 代次: u64,
}

#[derive(Clone, Copy)]
pub enum 恢复本地操作 {
    开始周期,
    就绪,
}

enum 命令 {
    启动(目标启动参数, oneshot::Sender<Result<u64, String>>),
    恢复本地操作 {
        操作: String,
        线程: String,
        代次: u64,
        请求令牌: u64,
        动作: 恢复本地操作,
        检查: Arc<dyn Fn() -> bool + Send + Sync>,
        回复: oneshot::Sender<Result<(), String>>,
    },
    恢复请求 {
        线程: String,
        绑定: Option<(String, u64)>,
        方法: String,
        参数: Value,
        超时: Duration,
        请求令牌: Option<u64>,
        屏障标记: Option<Arc<std::sync::atomic::AtomicBool>>,
        租约检查: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
        回复: oneshot::Sender<Result<Value, 恢复请求错误>>,
    },
    暂停请求 {
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
        租约检查: Arc<dyn Fn() -> bool + Send + Sync>,
        回复: oneshot::Sender<Result<Value, 恢复请求错误>>,
    },
    新激活周期(
        String,
        Option<Arc<dyn Fn() -> bool + Send + Sync>>,
        oneshot::Sender<Result<(), String>>,
    ),
    恢复就绪(
        String,
        Option<Arc<dyn Fn() -> bool + Send + Sync>>,
        oneshot::Sender<Result<(), String>>,
    ),
    租约失权(String, oneshot::Sender<bool>),
    租约失权按代次(Option<String>, String, u64, oneshot::Sender<bool>),
    运行租约失权(String, u64, oneshot::Sender<Result<bool, String>>),
    停止(String, oneshot::Sender<bool>),
    关闭(oneshot::Sender<Result<(), 连接错误>>),
}

struct 运行中 {
    操作: String,
    代次: u64,
    截止: Option<Instant>,
    已响应: bool,
    最近快照相关通知序号: u64,
    请求超时: Duration,
    补充回读次数: u8,
    恢复准备中: bool,
    完成超时: Duration,
    恢复请求中: bool,
    恢复回复: Option<oneshot::Sender<Result<Value, 恢复请求错误>>>,
    恢复取消: Option<watch::Sender<bool>>,
    恢复令牌: Option<u64>,
    恢复屏障标记: Option<Arc<std::sync::atomic::AtomicBool>>,
    恢复本地已报告: bool,
    激活周期已开始: bool,
    激活写入已发: bool,
    本地已报告: bool,
    运行锁已失权: bool,
}

struct 恢复响应 {
    线程: String,
    代次: u64,
    方法: String,
    结果: Result<Value, 恢复请求错误>,
    结果未知: bool,
    事件水位: u64,
    截止: Instant,
}

struct 暂停等待 {
    线程: String,
    检查: Arc<dyn Fn() -> bool + Send + Sync>,
    回复: oneshot::Sender<Result<Value, 恢复请求错误>>,
    _取消: watch::Sender<bool>,
}

type 请求保护 = (
    Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    watch::Receiver<bool>,
);
type 恢复屏障保护 = (
    Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    Arc<std::sync::atomic::AtomicBool>,
);

struct 请求结果 {
    线程: String,
    代次: u64,
    结果: Result<Value, (目标失败代码, String)>,
    方法: &'static str,
    结果未知: bool,
    事件水位: u64,
    截止: Instant,
}

#[derive(Clone)]
pub struct 目标控制器 {
    命令: mpsc::Sender<命令>,
    连接: Codex连接,
}

type 启动结果 = (
    目标控制器,
    目标事件接收器,
    Option<mpsc::Receiver<本地结果未知>>,
    Option<mpsc::Receiver<恢复本地结果未知>>,
    Option<mpsc::Receiver<运行租约失权通知>>,
);

impl 目标控制器 {
    /// 接收已初始化连接的唯一事件接收器；不得再由其他任务读取该接收器。
    pub fn 启动(
        连接: Codex连接, 上游: Codex事件接收器
    ) -> (Self, 目标事件接收器) {
        Self::启动于水位(连接, 上游, 0)
    }

    /// 握手阶段独占消费者须先按序处理所有事件及空位，再以最后处理序号移交接收器。
    /// 水位不得跳过、重放或与另一个消费者共享；移交后不再读取该接收器。
    pub fn 启动于水位(
        连接: Codex连接,
        上游: Codex事件接收器,
        已应用水位: u64,
    ) -> (Self, 目标事件接收器) {
        let (控制器, 事件, _, _, _) =
            Self::启动内部(连接, 上游, 已应用水位, false, false, false);
        (控制器, 事件)
    }

    /// 本地通知独立于有序上游事件，容量耗尽或接收端关闭时控制器关闭。
    pub fn 启动带本地通知(
        连接: Codex连接,
        上游: Codex事件接收器,
        已应用水位: u64,
    ) -> (Self, 目标事件接收器, mpsc::Receiver<本地结果未知>) {
        let (控制器, 事件, 本地, _, _) =
            Self::启动内部(连接, 上游, 已应用水位, true, false, false);
        (控制器, 事件, 本地.expect("启用时必须有接收器"))
    }

    /// 两个本地队列分别有界；任一队列满或关闭时失败关闭控制器。
    pub fn 启动带恢复本地通知(
        连接: Codex连接,
        上游: Codex事件接收器,
        已应用水位: u64,
    ) -> (
        Self,
        目标事件接收器,
        mpsc::Receiver<本地结果未知>,
        mpsc::Receiver<恢复本地结果未知>,
    ) {
        let (控制, 事件, 本地, 恢复本地, _) =
            Self::启动内部(连接, 上游, 已应用水位, true, true, false);
        (控制, 事件, 本地.expect("已启用"), 恢复本地.expect("已启用"))
    }

    /// 失权提示独立于上游流；队列满或接收端关闭时封存并关闭控制器。
    pub fn 启动带运行租约通知(
        连接: Codex连接,
        上游: Codex事件接收器,
        已应用水位: u64,
    ) -> (
        Self,
        目标事件接收器,
        mpsc::Receiver<本地结果未知>,
        mpsc::Receiver<恢复本地结果未知>,
        mpsc::Receiver<运行租约失权通知>,
    ) {
        let (控制, 事件, 本地, 恢复, 失权) =
            Self::启动内部(连接, 上游, 已应用水位, true, true, true);
        (
            控制,
            事件,
            本地.expect("已启用"),
            恢复.expect("已启用"),
            失权.expect("已启用"),
        )
    }

    fn 启动内部(
        连接: Codex连接,
        上游: Codex事件接收器,
        已应用水位: u64,
        启用本地: bool,
        启用恢复本地: bool,
        启用运行失权: bool,
    ) -> 启动结果 {
        let (命令发送, 命令接收) = mpsc::channel(64);
        let (事件发送, 事件接收) = mpsc::channel(128);
        let 数量 = Arc::new(Semaphore::new(目标事件数量上限));
        let 事件队列 = 目标事件队列 {
            发送: 事件发送,
            待发送: Mutex::new(VecDeque::new()),
            字节: Arc::new(Semaphore::new(目标事件字节上限)),
            数量: 数量.clone(),
            批次起点: Mutex::new(None),
        };
        let 事件接收 = 目标事件接收器 {
            接收: 事件接收,
            数量,
        };
        let (本地发送, 本地接收) = if 启用本地 {
            let (发送, 接收) = mpsc::channel(128);
            (Some(发送), Some(接收))
        } else {
            (None, None)
        };
        let (恢复本地发送, 恢复本地接收) = if 启用恢复本地 {
            let (发送, 接收) = mpsc::channel(64);
            (Some(发送), Some(接收))
        } else {
            (None, None)
        };
        let (失权发送, 失权接收) = if 启用运行失权 {
            let (发送, 接收) = mpsc::channel(64);
            (Some(发送), Some(接收))
        } else {
            (None, None)
        };
        tokio::spawn(运行(
            连接.clone(),
            上游,
            命令接收,
            事件队列,
            本地发送,
            (恢复本地发送, 失权发送),
            已应用水位,
        ));
        (
            Self {
                命令: 命令发送,
                连接,
            },
            事件接收,
            本地接收,
            恢复本地接收,
            失权接收,
        )
    }

    /// 确认跟踪已建立；上游请求和最终结果通过事件异步返回。
    pub async fn 开始(&self, 参数: 目标启动参数) -> Result<(), String> {
        self.开始带代次(参数).await.map(|_| ())
    }

    /// 代次由控制器分配，在同一控制器生命周期内不会复用。
    pub async fn 开始带代次(&self, 参数: 目标启动参数) -> Result<u64, String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::启动(参数, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())?
    }

    /// 恢复期间仅允许指定线程的官方恢复方法；必须持续消费事件并回复审批。
    /// 只有处理完响应水位之前的所有事件后才返回；远端错误文本不会被转发。
    pub async fn 恢复请求(
        &self,
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
    ) -> Result<Value, 恢复请求错误> {
        self.恢复请求带检查(线程, 方法, 参数, 超时, None).await
    }

    /// 非阻塞提交；令牌按提交顺序严格递增且永不复用。成功只代表入队。
    /// 租约检查闭包须捕获所有所需租约；响应与写入屏障互相独立。
    pub fn 发起恢复请求带令牌(
        &self,
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
        请求令牌: u64,
        租约检查: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<oneshot::Receiver<Result<Value, 恢复请求错误>>, 恢复请求错误> {
        self.发起恢复请求内部(线程, 方法, 参数, 超时, 请求令牌, 租约检查, None, None)
    }

    /// 标记只在关联屏障成功入队后置 true；结果未知或拒绝可能没有屏障。
    pub(crate) fn 发起恢复请求带屏障(
        &self,
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
        请求令牌: u64,
        保护: 恢复屏障保护,
    ) -> Result<oneshot::Receiver<Result<Value, 恢复请求错误>>, 恢复请求错误> {
        self.发起恢复请求内部(线程, 方法, 参数, 超时, 请求令牌, 保护.0, Some(保护.1), None)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn 发起恢复请求带代次屏障(
        &self,
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
        请求令牌: u64,
        保护: 恢复屏障保护,
        绑定: (String, u64),
    ) -> Result<oneshot::Receiver<Result<Value, 恢复请求错误>>, 恢复请求错误> {
        self.发起恢复请求内部(
            线程,
            方法,
            参数,
            超时,
            请求令牌,
            保护.0,
            Some(保护.1),
            Some(绑定),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn 发起恢复请求内部(
        &self,
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
        请求令牌: u64,
        租约检查: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
        屏障标记: Option<Arc<std::sync::atomic::AtomicBool>>,
        绑定: Option<(String, u64)>,
    ) -> Result<oneshot::Receiver<Result<Value, 恢复请求错误>>, 恢复请求错误> {
        let (回复, 接收) = oneshot::channel();
        self.命令
            .try_send(命令::恢复请求 {
                线程,
                绑定,
                方法,
                参数,
                超时,
                请求令牌: Some(请求令牌),
                屏障标记,
                租约检查,
                回复,
            })
            .map_err(|错误| match 错误 {
                mpsc::error::TrySendError::Full(_) => 恢复请求错误::不可用,
                mpsc::error::TrySendError::Closed(_) => 恢复请求错误::已关闭,
            })?;
        Ok(接收)
    }

    /// 异步便捷接口；并发调用方应先有序调用非阻塞发起接口。
    pub async fn 恢复请求带令牌(
        &self,
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
        请求令牌: u64,
    ) -> Result<Value, 恢复请求错误> {
        self.发起恢复请求带令牌(线程, 方法, 参数, 超时, 请求令牌, None)?
            .await
            .map_err(|_| 恢复请求错误::已关闭)?
    }

    pub(crate) async fn 恢复请求带检查(
        &self,
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
        租约检查: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<Value, 恢复请求错误> {
        self.恢复请求内部(线程, 方法, 参数, 超时, 租约检查, None)
            .await
    }

    async fn 恢复请求内部(
        &self,
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
        租约检查: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
        请求令牌: Option<u64>,
    ) -> Result<Value, 恢复请求错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::恢复请求 {
                线程,
                绑定: None,
                方法,
                参数,
                超时,
                请求令牌,
                屏障标记: None,
                租约检查,
                回复: 发送,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    /// WIP：供用户暂停使用，独立于 Goal 跟踪；响应等待唯一接收器应用到事件水位。
    /// 调用方必须持有同一线程的恢复锁并清除持久恢复意图。
    pub(crate) async fn 用户暂停请求(
        &self,
        线程: String,
        方法: String,
        参数: Value,
        超时: Duration,
        租约检查: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<Value, 恢复请求错误> {
        let (回复, 接收) = oneshot::channel();
        self.命令
            .send(命令::暂停请求 {
                线程,
                方法,
                参数,
                超时,
                租约检查,
                回复,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    /// 在发送激活写入之前调用；失败后不得继续使用原投影，须核对上游状态。
    pub async fn 开始恢复激活周期(&self, 线程: String) -> Result<(), String> {
        self.开始恢复激活周期带检查(线程, None).await
    }

    pub(crate) async fn 开始恢复激活周期带检查(
        &self,
        线程: String,
        检查: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::新激活周期(线程, 检查, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())?
    }

    /// 全部恢复 RPC 和持久状态操作成功后，开启终态输出及可选完成超时。
    pub async fn 恢复就绪(&self, 线程: String) -> Result<(), String> {
        self.恢复就绪带检查(线程, None).await
    }

    pub(crate) fn 发起带屏障恢复本地操作(
        &self,
        操作: String,
        线程: String,
        代次: u64,
        请求令牌: u64,
        动作: 恢复本地操作,
        检查: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<oneshot::Receiver<Result<(), String>>, String> {
        let (回复, 接收) = oneshot::channel();
        self.命令
            .try_send(命令::恢复本地操作 {
                操作,
                线程,
                代次,
                请求令牌,
                动作,
                检查,
                回复,
            })
            .map_err(|_| "控制器不可用".to_owned())?;
        Ok(接收)
    }

    pub(crate) async fn 恢复就绪带检查(
        &self,
        线程: String,
        检查: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::恢复就绪(线程, 检查, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())?
    }

    /// 租约监视器发现失权时立即调用。已发送的 RPC 仍可能在上游执行；
    /// 本地等待立即返回租约失权，线程封存，迟到响应仅用于清理连接。
    /// 调用返回后不得继续持久化或激活；重新获取锁后须独立核对上游。
    pub async fn 恢复租约失权(&self, 线程: String) -> Result<bool, String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::租约失权(线程, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())
    }

    /// 只封存执行时仍匹配操作和代次的跟踪，不代表远端执行结束。
    pub async fn 恢复租约失权绑定(
        &self,
        操作: String,
        线程: String,
        代次: u64,
    ) -> Result<bool, String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::租约失权按代次(Some(操作), 线程, 代次, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())
    }

    pub(crate) async fn 恢复租约失权按代次(
        &self,
        线程: String,
        代次: u64,
    ) -> Result<bool, String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::租约失权按代次(None, 线程, 代次, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())
    }

    /// 仅封存匹配代次；提示不表示上游停止，也不解除调用侧关联或写入守卫。
    pub async fn 运行租约失权(&self, 线程: String, 代次: u64) -> Result<bool, String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::运行租约失权(线程, 代次, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())?
    }

    /// 只停止本地跟踪，不修改官方 Goal 或中断上游轮次。
    /// 结果未确认的线程在此控制器生命周期内不能重新跟踪。
    pub async fn 结束跟踪(&self, 线程: String) -> Result<bool, String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::停止(线程, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())
    }

    pub async fn 回复服务端(&self, 编号: Value, 结果: Value) -> Result<(), 连接错误> {
        self.连接.回复服务端(编号, 结果).await
    }

    pub async fn 回复服务端错误(
        &self,
        编号: Value,
        代码: i64,
        消息: String,
        数据: Option<Value>,
    ) -> Result<(), 连接错误> {
        self.连接.回复服务端错误(编号, 代码, 消息, 数据).await
    }

    pub async fn 关闭(&self) -> Result<(), 连接错误> {
        let (发送, 接收) = oneshot::channel();
        if self.命令.send(命令::关闭(发送)).await.is_ok()
            && let Ok(结果) = 接收.await
        {
            return 结果;
        }
        self.连接.关闭().await
    }

    /// 独立于 Goal 结果与上游 Exited；自然退出或显式关闭后可反复读取。
    pub async fn 清理报告(&self) -> Result<crate::process::CleanupReport, 连接错误> {
        self.连接.清理报告().await
    }
}

async fn 运行(
    连接: Codex连接,
    mut 上游: Codex事件接收器,
    mut 命令: mpsc::Receiver<命令>,
    事件: 目标事件队列,
    本地: Option<mpsc::Sender<本地结果未知>>,
    (恢复本地, 运行失权): (
        Option<mpsc::Sender<恢复本地结果未知>>,
        Option<mpsc::Sender<运行租约失权通知>>,
    ),
    mut 已应用水位: u64,
) {
    let mut 路由 = 目标事件路由::default();
    let mut 活动 = HashMap::<String, 运行中>::new();
    let mut 不确定线程 = HashSet::<String>::new();
    let (请求发送, mut 请求接收) = mpsc::channel::<请求结果>(64);
    let (恢复发送, mut 恢复接收) = mpsc::channel::<恢复响应>(64);
    let mut 待恢复响应 = Vec::<恢复响应>::new();
    let (暂停发送, mut 暂停接收) = mpsc::channel::<恢复响应>(64);
    let mut 待暂停响应 = Vec::<恢复响应>::new();
    let mut 暂停请求序号 = 0_u64;
    let mut 暂停等待项 = HashMap::<u64, 暂停等待>::new();
    let mut 代次 = 0_u64;
    let mut 最近恢复令牌: Option<u64> = None;
    let mut 未完成请求 = 0_usize;
    let mut 待应用响应 = Vec::<请求结果>::new();
    let mut 时钟 = tokio::time::interval(Duration::from_millis(50));
    let mut 关闭回复 = None;
    let mut 消费截止 = None;
    '控制循环: loop {
        if 事件.待发送() {
            消费截止.get_or_insert_with(|| Instant::now() + 目标事件消费时限);
        } else {
            消费截止 = None;
        }
        let 当前 = Instant::now();
        for 响应 in &待恢复响应 {
            if 当前 >= 响应.截止 && 活动.get(&响应.线程).is_some_and(|项| 项.代次 == 响应.代次)
            {
                不确定线程.insert(响应.线程.clone());
            }
        }
        for 响应 in &待应用响应 {
            if 当前 >= 响应.截止 && 活动.get(&响应.线程).is_some_and(|项| 项.代次 == 响应.代次)
            {
                不确定线程.insert(响应.线程.clone());
            }
        }
        for 响应 in &待恢复响应 {
            if 当前 < 响应.截止 {
                continue;
            }
            let Some(项) = 活动.get_mut(&响应.线程).filter(|项| 项.代次 == 响应.代次)
            else {
                continue;
            };
            不确定线程.insert(响应.线程.clone());
            if let (Some(发送), Some(请求令牌)) = (&恢复本地, 项.恢复令牌)
                && !项.恢复本地已报告
            {
                项.恢复本地已报告 = true;
                if 发送
                    .try_send(恢复本地结果未知 {
                        操作: 项.操作.clone(),
                        线程: 响应.线程.clone(),
                        代次: 项.代次,
                        请求令牌,
                    })
                    .is_err()
                {
                    break '控制循环;
                }
            }
        }
        if let Some(本地) = &本地 {
            for (线程, 项) in &mut 活动 {
                let 已到期 = 项.截止.is_some_and(|截止| 当前 >= 截止)
                    || 待应用响应.iter().any(|响应| {
                        响应.线程 == *线程 && 响应.代次 == 项.代次 && 当前 >= 响应.截止
                    });
                if 已到期 && !项.本地已报告 {
                    不确定线程.insert(线程.clone());
                    项.本地已报告 = true;
                    if 本地
                        .try_send(本地结果未知 {
                            操作: 项.操作.clone(),
                            线程: 线程.clone(),
                            代次: 项.代次,
                        })
                        .is_err()
                    {
                        break '控制循环;
                    }
                }
            }
        }
        while !事件.待发送()
            && let Some(位置) = 待暂停响应.iter().position(|响应| {
                (响应.事件水位 != u64::MAX && 响应.事件水位 <= 已应用水位)
                    || !暂停等待项.contains_key(&响应.代次)
            })
        {
            let 响应 = 待暂停响应.swap_remove(位置);
            let _批次 = 事件.批次();
            未完成请求 -= 1;
            let Some(等待) = 暂停等待项.remove(&响应.代次) else {
                continue;
            };
            let 已失权 = !(等待.检查)();
            let 结果未知 = 响应.结果未知 || 已失权 || 等待.回复.is_closed();
            let 结果 = if 已失权 {
                Err(恢复请求错误::租约失权)
            } else {
                match 响应.结果 {
                    Ok(值)
                        if 响应.方法 == "thread/goal/get"
                            && 值.get("goal") == Some(&Value::Null) =>
                    {
                        Ok(值)
                    }
                    Ok(值)
                        if 值.get("goal").is_some_and(|目标| {
                            目标["threadId"].as_str() == Some(等待.线程.as_str())
                                && 目标["status"].as_str().is_some_and(|状态| !状态.is_empty())
                                && (响应.方法 != "thread/goal/set" || 目标["status"] == "paused")
                        }) =>
                    {
                        Ok(值)
                    }
                    Ok(_) => Err(恢复请求错误::快照无效),
                    Err(错误) => Err(错误),
                }
            };
            let 无效 = matches!(结果, Err(恢复请求错误::快照无效));
            let 必须封存 = 结果未知 || 无效;
            if 必须封存 {
                不确定线程.insert(等待.线程.clone());
                if !失败(
                    &mut 活动,
                    &mut 路由,
                    &事件,
                    &等待.线程,
                    目标失败代码::结果未知,
                    "用户暂停结果未知".into(),
                ) {
                    break '控制循环;
                }
            }
            if 等待.回复.send(结果).is_err() && !必须封存 {
                不确定线程.insert(等待.线程.clone());
                if !失败(
                    &mut 活动,
                    &mut 路由,
                    &事件,
                    &等待.线程,
                    目标失败代码::结果未知,
                    "用户暂停结果未知".into(),
                ) {
                    break '控制循环;
                }
            }
        }
        while !事件.待发送()
            && let Some(位置) = 待恢复响应.iter().position(|响应| {
                (响应.事件水位 != u64::MAX && 响应.事件水位 <= 已应用水位)
                    || 活动
                        .get(&响应.线程)
                        .is_none_or(|项| 项.代次 != 响应.代次 || 项.运行锁已失权)
            })
        {
            let 响应 = 待恢复响应.swap_remove(位置);
            let _批次 = 事件.批次();
            未完成请求 -= 1;
            let Some(项) = 活动
                .get_mut(&响应.线程)
                .filter(|项| 项.代次 == 响应.代次 && 项.恢复准备中 && !项.运行锁已失权)
            else {
                continue;
            };
            项.恢复请求中 = false;
            项.恢复取消 = None;
            let Some(回复) = 项.恢复回复.take() else {
                continue;
            };
            if 回复.is_closed() {
                不确定线程.insert(响应.线程.clone());
                活动.remove(&响应.线程);
                路由.结束跟踪(&响应.线程);
                continue;
            }
            if 响应.结果未知 {
                不确定线程.insert(响应.线程.clone());
            }
            let 结果 = match 响应.结果 {
                _ if 项.本地已报告 || 项.恢复本地已报告 || Instant::now() >= 响应.截止 =>
                {
                    不确定线程.insert(响应.线程.clone());
                    Err(恢复请求错误::结果未知)
                }
                Ok(值)
                    if matches!(响应.方法.as_str(), "thread/goal/get" | "thread/goal/set")
                        && 值.get("goal").is_some_and(|目标| !目标.is_null()) =>
                {
                    let 目标 = &值["goal"];
                    if 目标["threadId"] != 响应.线程
                        || 目标["status"].as_str().is_none_or(str::is_empty)
                    {
                        不确定线程.insert(响应.线程.clone());
                        Err(恢复请求错误::快照无效)
                    } else {
                        let 投影 = 路由.获取(&响应.线程).expect("活动跟踪必须有投影");
                        match 应用有序快照(
                            投影,
                            项.最近快照相关通知序号,
                            响应.事件水位,
                            目标.clone(),
                        ) {
                            Ok(true) => {
                                if 事件
                                    .try_send(目标控制事件::目标变化 {
                                        操作: 项.操作.clone(),
                                        线程: 响应.线程.clone(),
                                        目标: Some(目标.clone()),
                                        已清除: false,
                                        来源: 目标更新来源::快照,
                                        轮次: None,
                                    })
                                    .is_err()
                                {
                                    break '控制循环;
                                }
                                Ok(值)
                            }
                            _ => {
                                不确定线程.insert(响应.线程.clone());
                                Err(恢复请求错误::快照无效)
                            }
                        }
                    }
                }
                Ok(值)
                    if 响应.方法 == "thread/goal/get" && 值.get("goal") == Some(&Value::Null) =>
                {
                    Err(恢复请求错误::目标缺失)
                }
                Ok(_) if matches!(响应.方法.as_str(), "thread/goal/get" | "thread/goal/set") => {
                    不确定线程.insert(响应.线程.clone());
                    Err(恢复请求错误::快照无效)
                }
                结果 => 结果,
            };
            let 目标明确缺失 = matches!(结果, Err(恢复请求错误::目标缺失));
            if !响应.结果未知
                && 响应.事件水位 != u64::MAX
                && !matches!(结果, Err(恢复请求错误::租约失权 | 恢复请求错误::结果未知))
                && let (Some(令牌), Some(标记)) = (项.恢复令牌, 项.恢复屏障标记.take())
            {
                if 事件
                    .try_send(目标控制事件::恢复响应屏障 {
                        操作: 项.操作.clone(),
                        线程: 响应.线程.clone(),
                        代次: 项.代次,
                        请求令牌: 令牌,
                        上游水位: 响应.事件水位,
                    })
                    .is_err()
                {
                    break '控制循环;
                }
                标记.store(true, std::sync::atomic::Ordering::Release);
            }
            if 回复.send(结果).is_err() {
                不确定线程.insert(响应.线程.clone());
            }
            if 目标明确缺失 {
                活动.remove(&响应.线程);
                路由.结束跟踪(&响应.线程);
            }
        }
        while !事件.待发送()
            && let Some(位置) = 待应用响应.iter().position(|响应| {
                (响应.事件水位 != u64::MAX && 响应.事件水位 <= 已应用水位)
                    || 活动
                        .get(&响应.线程)
                        .is_none_or(|项| 项.代次 != 响应.代次 || 项.运行锁已失权)
            })
        {
            let 响应 = 待应用响应.swap_remove(位置);
            let _批次 = 事件.批次();
            未完成请求 -= 1;
            if 活动
                .get(&响应.线程)
                .is_none_or(|项| 项.代次 != 响应.代次 || 项.运行锁已失权)
            {
                continue;
            }
            if 活动.get(&响应.线程).is_some_and(|项| 项.本地已报告) {
                let 项 = 活动.remove(&响应.线程).expect("已确认活动代次");
                路由.结束跟踪(&响应.线程);
                if 事件
                    .try_send(目标控制事件::响应水位已应用 {
                        操作: 项.操作,
                        线程: 响应.线程,
                        代次: 项.代次,
                    })
                    .is_err()
                {
                    break '控制循环;
                }
                continue;
            }
            let mut 结果未知 = 响应.结果未知;
            let 错误 = match 响应.结果 {
                _ if 活动
                    .get(&响应.线程)
                    .is_some_and(|项| 项.截止.is_some_and(|截止| Instant::now() >= 截止)) =>
                {
                    结果未知 = true;
                    Some((目标失败代码::超时, "Goal 等待超时，执行结果未知".into()))
                }
                _ if Instant::now() >= 响应.截止 => {
                    结果未知 = true;
                    Some((目标失败代码::结果未知, "上游请求超时，执行结果未知".into()))
                }
                Ok(值) => match 值.get("goal").filter(|值| !值.is_null()) {
                    Some(目标)
                        if 目标["threadId"] == 响应.线程
                            && 目标["status"].as_str().is_some_and(|值| !值.is_empty()) =>
                    {
                        let 项 = 活动.get_mut(&响应.线程).unwrap();
                        项.已响应 = true;
                        let 投影 = 路由.获取(&响应.线程).unwrap();
                        let 回读 = 应用有序快照(
                            投影,
                            项.最近快照相关通知序号,
                            响应.事件水位,
                            目标.clone(),
                        );
                        match 回读 {
                            Ok(true) => {
                                if 事件
                                    .try_send(目标控制事件::目标变化 {
                                        操作: 项.操作.clone(),
                                        线程: 响应.线程.clone(),
                                        目标: Some(目标.clone()),
                                        已清除: false,
                                        来源: 目标更新来源::快照,
                                        轮次: None,
                                    })
                                    .is_err()
                                {
                                    break '控制循环;
                                }
                                None
                            }
                            Ok(false) if 投影.当前目标().is_none() && !投影.目标已清除() => {
                                if !允许补充回读(&mut 项.补充回读次数) {
                                    结果未知 = true;
                                    Some((
                                        目标失败代码::结果未知,
                                        "Goal 状态被更新，回读后仍无法确认".into(),
                                    ))
                                } else {
                                    项.已响应 = false;
                                    未完成请求 += 1;
                                    派发请求(
                                        连接.clone(),
                                        请求发送.clone(),
                                        响应.线程.clone(),
                                        响应.代次,
                                        项.请求超时,
                                        "thread/goal/get",
                                        json!({"threadId":响应.线程}),
                                    );
                                    None
                                }
                            }
                            Ok(false) => None,
                            Err(错误) => {
                                结果未知 = true;
                                Some((目标失败代码::聚合错误, 错误.to_string()))
                            }
                        }
                    }
                    _ if 响应.方法 == "thread/goal/get" && 值.get("goal") == Some(&Value::Null) => {
                        Some((目标失败代码::缺失, "未找到 Goal".into()))
                    }
                    _ => {
                        结果未知 = true;
                        Some((目标失败代码::结果未知, "上游未返回有效的 Goal".into()))
                    }
                },
                Err(错误) => Some(错误),
            };
            if let Some((代码, 错误)) = 错误 {
                if 结果未知 {
                    不确定线程.insert(响应.线程.clone());
                }
                if !失败(&mut 活动, &mut 路由, &事件, &响应.线程, 代码, 错误) {
                    break '控制循环;
                }
            } else if !输出(&mut 活动, &mut 不确定线程, &mut 路由, &事件, &响应.线程)
            {
                break '控制循环;
            }
        }
        tokio::select! {
            _ = 事件.发送.closed() => break,
            _ = async { tokio::time::sleep_until(消费截止.expect("仅在有截止时启用")).await }, if 消费截止.is_some() => break,
            许可 = 事件.发送.reserve(), if 事件.待发送() => {
                let Ok(许可) = 许可 else { break; };
                if let Some(项) = 事件.取出() { 许可.send(项); }
                消费截止 = None;
            },
            命令值 = 命令.recv() => match 命令值 {
                Some(命令::启动(参数, 回复)) => {
                    if 回复.is_closed() { continue; }
                    if 不确定线程.len() >= 128 { let _ = 回复.send(Err("待核对线程过多".into())); continue; }
                    if 不确定线程.contains(&参数.线程) { let _ = 回复.send(Err("此线程的上游执行结果未知，必须先重新核对".into())); continue; }
                    if 参数.操作.is_empty() || 参数.操作.len() > 1024 || 活动.values().any(|项| 项.操作 == 参数.操作) || 参数.请求超时.is_zero() {
                        let _ = 回复.send(Err("操作标识或超时无效，或操作标识已被使用".into()));
                        continue;
                    }
                    if 未完成请求 >= 64 { let _ = 回复.send(Err("等待上游响应的请求过多".into())); continue; }
                    let 恢复准备中 = matches!(参数.动作, 目标操作::恢复跟踪);
                    let 截止 = if 参数.完成超时.is_zero() || 恢复准备中 { None } else { let Some(截止) = Instant::now().checked_add(参数.完成超时) else { let _ = 回复.send(Err("完成超时无效".into())); continue; }; Some(截止) };
                    if Instant::now().checked_add(参数.请求超时).is_none() { let _ = 回复.send(Err("请求超时无效".into())); continue; }
                    let Some(下个代次) = 代次.checked_add(1) else { let _ = 回复.send(Err("操作代次耗尽".into())); break; };
                    match 路由.开始跟踪(&参数.线程) {
                        Ok(_) => (),
                        Err(错误) => { let _ = 回复.send(Err(错误.to_string())); continue; }
                    };
                    代次 = 下个代次;
                    let (方法, 请求参数) = match 参数.动作 {
                        目标操作::设置 { objective } => (Some("thread/goal/set"), json!({"threadId":参数.线程,"objective":objective,"status":"active"})),
                        目标操作::获取 => (Some("thread/goal/get"), json!({"threadId":参数.线程})),
                        目标操作::恢复跟踪 => (None, Value::Null),
                    };
                    活动.insert(参数.线程.clone(), 运行中 { 操作: 参数.操作, 代次, 截止, 已响应: false, 最近快照相关通知序号: 0, 请求超时: 参数.请求超时, 补充回读次数: 0, 恢复准备中, 完成超时: 参数.完成超时, 恢复请求中: false, 恢复回复: None, 恢复取消: None, 恢复令牌: None, 恢复屏障标记: None, 恢复本地已报告: false, 激活周期已开始: false, 激活写入已发: false, 本地已报告: false, 运行锁已失权: false });
                    if let Some(方法) = 方法 { 未完成请求 += 1; 派发请求(连接.clone(), 请求发送.clone(), 参数.线程, 下个代次, 参数.请求超时, 方法, 请求参数); }
                    let _ = 回复.send(Ok(下个代次));
                }
                Some(命令::恢复请求 { 线程, 绑定, 方法, 参数, 超时, 请求令牌, 屏障标记, 租约检查, 回复 }) => {
                    if 绑定.as_ref().is_some_and(|(操作, 代次)| !活动.get(&线程).is_some_and(|项| &项.操作 == 操作 && 项.代次 == *代次)) {
                        let _ = 回复.send(Err(恢复请求错误::不可用)); continue;
                    }
                    if 租约检查.as_ref().is_some_and(|检查| !检查()) {
                        不确定线程.insert(线程.clone());
                        if let Some(mut 项) = 活动.remove(&线程) && let Some(等待) = 项.恢复回复.take() {
                            let _ = 等待.send(Err(恢复请求错误::租约失权));
                        }
                        路由.结束跟踪(&线程);
                        let _ = 回复.send(Err(恢复请求错误::租约失权));
                        continue;
                    }
                    if 回复.is_closed() { continue; }
                    if 不确定线程.contains(&线程) { let _ = 回复.send(Err(恢复请求错误::结果未知)); continue; }
                    let Some(项) = 活动.get_mut(&线程).filter(|项| 项.恢复准备中) else { let _ = 回复.send(Err(恢复请求错误::不可用)); continue; };
                    if 项.恢复请求中 || 未完成请求 >= 64 || 超时.is_zero() || Instant::now().checked_add(超时).is_none()
                        || 请求令牌.is_some_and(|令牌| 恢复本地.is_none() || 最近恢复令牌.is_some_and(|最近| 令牌 <= 最近))
                        || !matches!(方法.as_str(), "thread/goal/get" | "thread/goal/set" | "thread/resume" | "thread/settings/update")
                        || 参数.get("threadId").and_then(Value::as_str) != Some(线程.as_str())
                        || (方法 == "thread/goal/set" && 参数["status"] == "active" && (!项.激活周期已开始 || 项.激活写入已发))
                        || (方法 == "thread/goal/set" && (!matches!(参数.get("status").and_then(Value::as_str), Some("paused" | "active")) || 参数.as_object().is_none_or(|对象| 对象.len() != 2))) {
                        let _ = 回复.send(Err(恢复请求错误::不可用)); continue;
                    }
                    if 方法 == "thread/goal/set" && 参数["status"] == "active" { 项.激活写入已发 = true; }
                    项.恢复请求中 = true;
                    项.恢复令牌 = 请求令牌;
                    项.恢复屏障标记 = 屏障标记;
                    项.恢复本地已报告 = false;
                    if let Some(令牌) = 请求令牌 { 最近恢复令牌 = Some(令牌); }
                    项.恢复回复 = Some(回复);
                    let (取消, 取消通知) = watch::channel(false);
                    项.恢复取消 = Some(取消);
                    未完成请求 += 1;
                    派发恢复请求(连接.clone(), 恢复发送.clone(), 线程, 项.代次, (方法, 参数), 超时, (租约检查, 取消通知));
                }
                Some(命令::暂停请求 { 线程, 方法, 参数, 超时, 租约检查, 回复 }) => {
                    if !(租约检查)() {
                        不确定线程.insert(线程.clone());
                        let _ = 回复.send(Err(恢复请求错误::租约失权));
                        if !失败(&mut 活动, &mut 路由, &事件, &线程, 目标失败代码::结果未知, "用户暂停租约失权".into()) { break; }
                        continue;
                    }
                    if 回复.is_closed() { continue; }
                    if 不确定线程.contains(&线程) { let _ = 回复.send(Err(恢复请求错误::结果未知)); continue; }
                    if 线程.is_empty() || 未完成请求 >= 64 || 超时.is_zero() || Instant::now().checked_add(超时).is_none()
                        || 暂停等待项.values().any(|等待| 等待.线程 == 线程)
                        || 参数.get("threadId").and_then(Value::as_str) != Some(线程.as_str())
                        || 参数.as_object().is_none_or(|对象| match 方法.as_str() {
                            "thread/goal/get" => 对象.len() != 1,
                            "thread/goal/set" => 对象.len() != 2 || 参数["status"] != "paused",
                            _ => true,
                        }) {
                        let _ = 回复.send(Err(恢复请求错误::不可用)); continue;
                    }
                    let Some(序号) = 暂停请求序号.checked_add(1) else { let _ = 回复.send(Err(恢复请求错误::不可用)); continue; };
                    暂停请求序号 = 序号;
                    let (取消, 取消通知) = watch::channel(false);
                    暂停等待项.insert(序号, 暂停等待 { 线程: 线程.clone(), 检查: 租约检查.clone(), 回复, _取消: 取消 });
                    未完成请求 += 1;
                    派发恢复请求(连接.clone(), 暂停发送.clone(), 线程, 序号, (方法, 参数), 超时, (Some(租约检查), 取消通知));
                }
                Some(命令::恢复本地操作 { 操作, 线程, 代次, 请求令牌, 动作, 检查, 回复 }) => {
                    let _批次 = 事件.批次();
                    if 回复.is_closed() { continue; }
                    if !活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次) {
                        let _ = 回复.send(Err("目标代次不可用".into()));
                        continue;
                    }
                    if !检查() {
                        不确定线程.insert(线程.clone());
                        if let Some(mut 项) = 活动.remove(&线程) && let Some(等待) = 项.恢复回复.take() { let _ = 等待.send(Err(恢复请求错误::租约失权)); }
                        路由.结束跟踪(&线程);
                        let _ = 回复.send(Err("恢复租约失权".into()));
                        continue;
                    }
                    if 不确定线程.contains(&线程) || !活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次 && 项.恢复准备中 && !项.恢复请求中 && !项.运行锁已失权) {
                        let _ = 回复.send(Err("目标代次不可用".into()));
                        continue;
                    }
                    let 结果 = match 动作 {
                        恢复本地操作::开始周期 => {
                            if 活动.get(&线程).is_some_and(|项| !项.激活周期已开始) && 路由.获取(&线程).is_some_and(|投影| 投影.目标状态() == Some("paused")) {
                                路由.获取(&线程).expect("活动跟踪必须有投影").开始新激活周期();
                                活动.get_mut(&线程).expect("活动跟踪必须存在").激活周期已开始 = true;
                                Ok(())
                            } else { Err("线程未处于可切换周期的恢复阶段") }
                        }
                        恢复本地操作::就绪 => {
                            if 路由.获取(&线程).is_none_or(|投影| 投影.当前目标().is_none() || 投影.目标状态() == Some("paused")) { Err("尚未确认可恢复的目标") }
                            else {
                                let 项 = 活动.get_mut(&线程).expect("活动跟踪必须存在");
                                let 截止 = if 项.完成超时.is_zero() { None } else { Instant::now().checked_add(项.完成超时) };
                                if !项.完成超时.is_zero() && 截止.is_none() { Err("完成超时无效") }
                                else { 项.截止 = 截止; 项.已响应 = true; 项.恢复准备中 = false; Ok(()) }
                            }
                        }
                    };
                    if let Err(原因) = 结果 { let _ = 回复.send(Err(原因.into())); continue; }
                    if matches!(动作, 恢复本地操作::就绪) && !输出(&mut 活动, &mut 不确定线程, &mut 路由, &事件, &线程) { break '控制循环; }
                    if 事件.try_send(目标控制事件::恢复本地事件屏障 { 操作, 线程, 代次, 请求令牌 }).is_err() { break '控制循环; }
                    let _ = 回复.send(Ok(()));
                }
                Some(命令::新激活周期(线程, 检查, 回复)) => {
                    if 检查.as_ref().is_some_and(|检查| !检查()) {
                        不确定线程.insert(线程.clone());
                        if let Some(mut 项) = 活动.remove(&线程) && let Some(等待) = 项.恢复回复.take() { let _ = 等待.send(Err(恢复请求错误::租约失权)); }
                        路由.结束跟踪(&线程);
                        let _ = 回复.send(Err("恢复租约失权".into())); continue;
                    }
                    if 回复.is_closed() { continue; }
                    let 结果 = if 不确定线程.contains(&线程) { Err("此线程的上游执行结果未知，必须先重新核对".into()) }
                    else if 活动.get(&线程).is_some_and(|项| 项.恢复准备中 && !项.恢复请求中 && !项.激活周期已开始)
                        && 路由.获取(&线程).is_some_and(|投影| 投影.目标状态() == Some("paused")) {
                        路由.获取(&线程).expect("活动跟踪必须有投影").开始新激活周期();
                        活动.get_mut(&线程).expect("活动跟踪必须存在").激活周期已开始 = true;
                        Ok(())
                    } else { Err("线程未处于可切换周期的恢复阶段".into()) };
                    let _ = 回复.send(结果);
                }
                Some(命令::恢复就绪(线程, 检查, 回复)) => {
                    let _批次 = 事件.批次();
                    if 检查.as_ref().is_some_and(|检查| !检查()) {
                        不确定线程.insert(线程.clone());
                        if let Some(mut 项) = 活动.remove(&线程) && let Some(等待) = 项.恢复回复.take() { let _ = 等待.send(Err(恢复请求错误::租约失权)); }
                        路由.结束跟踪(&线程);
                        let _ = 回复.send(Err("恢复租约失权".into())); continue;
                    }
                    if 回复.is_closed() { continue; }
                    let 结果 = if 不确定线程.contains(&线程) { Err("此线程的上游执行结果未知，必须先重新核对".into()) }
                    else if 路由.获取(&线程).is_none_or(|投影| 投影.当前目标().is_none() || 投影.目标状态() == Some("paused")) { Err("尚未确认可恢复的目标".into()) }
                    else if let Some(项) = 活动.get_mut(&线程).filter(|项| 项.恢复准备中 && !项.恢复请求中) {
                        let 截止 = if 项.完成超时.is_zero() { None } else { Instant::now().checked_add(项.完成超时) };
                        if !项.完成超时.is_zero() && 截止.is_none() { Err("完成超时无效".into()) }
                        else { 项.截止 = 截止; 项.已响应 = true; 项.恢复准备中 = false; Ok(()) }
                    } else { Err("线程未处于可完成的恢复阶段".into()) };
                    let 成功 = 结果.is_ok();
                    let _ = 回复.send(结果);
                    if 成功 && !输出(&mut 活动, &mut 不确定线程, &mut 路由, &事件, &线程) { break; }
                }
                Some(命令::运行租约失权(线程, 代次, 回复)) => {
                    if !活动.get(&线程).is_some_and(|项| 项.代次 == 代次 && !项.运行锁已失权) {
                        let _ = 回复.send(Ok(false));
                        continue;
                    }
                    不确定线程.insert(线程.clone());
                    let 项 = 活动.get_mut(&线程).expect("已匹配活动代次");
                    项.运行锁已失权 = true;
                    项.截止 = None;
                    // 关闭或其他清理路径不得把本地失权伪装成普通 Goal 失败。
                    项.本地已报告 = true;
                    项.恢复取消 = None;
                    项.恢复令牌 = None;
                    项.恢复本地已报告 = true;
                    if let Some(等待) = 项.恢复回复.take() { let _ = 等待.send(Err(恢复请求错误::租约失权)); }
                    let 暂停项: Vec<_> = 暂停等待项.iter().filter(|(_, 等待)| 等待.线程 == 线程).map(|(序号, _)| *序号).collect();
                    for 序号 in 暂停项 {
                        if let Some(等待) = 暂停等待项.remove(&序号) { let _ = 等待.回复.send(Err(恢复请求错误::租约失权)); }
                    }
                    let 通知 = 运行租约失权通知 { 操作: 项.操作.clone(), 线程, 代次 };
                    if 运行失权.as_ref().is_none_or(|发送| 发送.try_send(通知).is_err()) {
                        let _ = 回复.send(Err("运行租约失权通知不可用".into()));
                        break '控制循环;
                    }
                    let _ = 回复.send(Ok(true));
                }
                Some(命令::租约失权按代次(操作, 线程, 代次, 回复)) => {
                    if !活动.get(&线程).is_some_and(|项| 项.代次 == 代次 && 操作.as_ref().is_none_or(|操作| &项.操作 == 操作)) {
                        let _ = 回复.send(false); continue;
                    }
                    不确定线程.insert(线程.clone());
                    if let Some(mut 项) = 活动.remove(&线程) && let Some(等待) = 项.恢复回复.take() { let _ = 等待.send(Err(恢复请求错误::租约失权)); }
                    let 暂停项: Vec<_> = 暂停等待项.iter().filter(|(_, 等待)| 等待.线程 == 线程).map(|(序号, _)| *序号).collect();
                    for 序号 in 暂停项 {
                        if let Some(等待) = 暂停等待项.remove(&序号) { let _ = 等待.回复.send(Err(恢复请求错误::租约失权)); }
                    }
                    路由.结束跟踪(&线程);
                    let _ = 回复.send(true);
                }
                Some(命令::租约失权(线程, 回复)) | Some(命令::停止(线程, 回复)) => {
                    let 项 = 活动.remove(&线程);
                    let 暂停项: Vec<_> = 暂停等待项.iter().filter(|(_, 等待)| 等待.线程 == 线程).map(|(序号, _)| *序号).collect();
                    let 已存在 = 项.is_some() || !暂停项.is_empty();
                    if 已存在 { 不确定线程.insert(线程.clone()); }
                    for 序号 in 暂停项 {
                        if let Some(等待) = 暂停等待项.remove(&序号) {
                            let _ = 等待.回复.send(Err(恢复请求错误::租约失权));
                        }
                    }
                    if let Some(mut 项) = 项 && let Some(等待) = 项.恢复回复.take() { let _ = 等待.send(Err(恢复请求错误::租约失权)); }
                    路由.结束跟踪(&线程);
                    let _ = 回复.send(已存在);
                }
                Some(命令::关闭(回复)) => { 关闭回复 = Some(回复); break; }
                None => break,
            },
            Some(mut 响应) = 请求接收.recv() => {
                if 本地.is_none() && 响应.事件水位 == u64::MAX { 响应.事件水位 = 0; }
                待应用响应.push(响应);
            },
            Some(mut 响应) = 恢复接收.recv() => {
                if 本地.is_none() && 响应.事件水位 == u64::MAX { 响应.事件水位 = 0; }
                待恢复响应.push(响应);
            },
            Some(mut 响应) = 暂停接收.recv() => {
                if 本地.is_none() && 响应.事件水位 == u64::MAX { 响应.事件水位 = 0; }
                待暂停响应.push(响应);
            },
            事件值 = 上游.recv有序项(), if !事件.待发送() => match 事件值 {
                Some((序号, 流项)) => {
                    if 已应用水位.checked_add(1) != Some(序号) { break; }
                    已应用水位 = 序号;
                    let 连接流项::事件(上游事件) = 流项 else { continue; };
                    let _批次 = 事件.批次();
                    if let AppServerEvent::ServerRequest(请求) = 上游事件 {
                        let 线程 = 请求.pointer("/params/threadId").and_then(Value::as_str).map(str::to_owned);
                        let 操作 = 线程.as_ref().and_then(|线程| 活动.get(线程)).map(|项| 项.操作.clone());
                        if 事件.try_send(目标控制事件::服务端请求 { 序号, 操作, 线程, 请求 }).is_err() { break; }
                        continue;
                    }
                    let 事件线程 = match &上游事件 { AppServerEvent::Notification(消息) => 消息.pointer("/params/threadId").and_then(Value::as_str).map(str::to_owned), _ => None };
                    let 事件操作 = 事件线程.as_ref().and_then(|线程| 活动.get(线程)).map(|项| 项.操作.clone());
                    let 通知 = match &上游事件 { AppServerEvent::Notification(消息) => Some(消息.clone()), _ => None };
                    if 事件.try_send(目标控制事件::上游 { 序号, 操作: 事件操作, 线程: 事件线程, 事件: 上游事件 }).is_err() { break; }
                    if let Some(消息) = &通知 {
                        let 线程 = 消息.pointer("/params/threadId").and_then(Value::as_str).map(str::to_owned);
                        if 线程.as_ref().and_then(|线程| 活动.get(线程)).is_some_and(|项| 项.运行锁已失权) { continue; }
                        if let Some(项) = 线程.as_ref().and_then(|线程| 活动.get_mut(线程)) { 更新快照水位(&mut 项.最近快照相关通知序号, 消息, 序号); }
                        let 事件轮次 = 消息.pointer("/params/turn/id").and_then(Value::as_str);
                        let 先前已开始 = 线程.as_ref().and_then(|线程| 路由.获取(线程)).zip(事件轮次).is_some_and(|(投影, 轮次)| 投影.轮次已开始(轮次));
                        let 先前 = 线程.as_ref().and_then(|线程| 路由.获取(线程)).map(|投影| (投影.当前目标().cloned(), 投影.目标已清除()));
                        if let Err(错误) = 路由.处理通知(消息) {
                            if let Some(线程) = &线程 { 不确定线程.insert(线程.clone()); }
                            if let Some(线程) = &线程 && !失败(&mut 活动, &mut 路由, &事件, 线程, 目标失败代码::聚合错误, 错误.to_string()) { break; }
                        } else if let Some(线程) = &线程 {
                            if let (Some(项), Some(投影)) = (活动.get(线程), 路由.获取(线程)) {
                                let 当前轮次 = 投影.当前轮次();
                                if 消息["method"] == "turn/started" && !先前已开始 && 当前轮次 == 事件轮次
                                    && let Some(轮次) = 当前轮次
                                    && 事件.try_send(目标控制事件::轮次开始 { 操作: 项.操作.clone(), 线程: 线程.clone(), 轮次: 轮次.into() }).is_err() { break; }
                                let 当前 = (投影.当前目标().cloned(), 投影.目标已清除());
                                if 先前.as_ref().is_some_and(|先前| *先前 != 当前) && 事件.try_send(目标控制事件::目标变化 { 操作: 项.操作.clone(), 线程: 线程.clone(), 目标: 当前.0, 已清除: 当前.1, 来源: 目标更新来源::通知, 轮次: 消息.pointer("/params/turnId").or_else(|| 消息.pointer("/params/turn/id")).and_then(Value::as_str).map(str::to_owned) }).is_err() { break; }
                            }
                            if !输出(&mut 活动, &mut 不确定线程, &mut 路由, &事件, 线程) { break; }
                        }
                    }
                }
                None => {
                    for 线程 in 活动.keys().cloned().collect::<Vec<_>>() {
                        if !失败(&mut 活动, &mut 路由, &事件, &线程, 目标失败代码::结果未知, "连接已断开，执行结果未知".into()) { break; }
                    }
                    break;
                }
            },
            _ = 时钟.tick() => {
                let 取消暂停: Vec<_> = 暂停等待项.iter().filter(|(_, 等待)| 等待.回复.is_closed() || !(等待.检查)()).map(|(序号, _)| *序号).collect();
                for 序号 in 取消暂停 {
                    if let Some(等待) = 暂停等待项.remove(&序号) {
                        不确定线程.insert(等待.线程.clone());
                        let _ = 等待.回复.send(Err(恢复请求错误::租约失权));
                        if !失败(&mut 活动, &mut 路由, &事件, &等待.线程, 目标失败代码::结果未知, "用户暂停结果未知".into()) { break '控制循环; }
                    }
                }
                let 取消: Vec<_> = 活动.iter().filter(|(_, 项)| 项.恢复回复.as_ref().is_some_and(|回复| 回复.is_closed())).map(|(线程, _)| 线程.clone()).collect();
                for 线程 in 取消 { 不确定线程.insert(线程.clone()); 活动.remove(&线程); 路由.结束跟踪(&线程); }
                let 过期: Vec<_> = 活动.iter().filter(|(_, 项)| 项.截止.is_some_and(|截止| Instant::now() >= 截止)).map(|(线程, _)| 线程.clone()).collect();
                for 线程 in 过期 {
                    不确定线程.insert(线程.clone());
                    if 本地.is_some() && 活动.get(&线程).is_some_and(|项| !项.已响应 || 项.恢复请求中 || 项.本地已报告) { continue; }
                    if !失败(&mut 活动, &mut 路由, &事件, &线程, 目标失败代码::超时, "Goal 等待超时，执行结果未知".into()) { break '控制循环; }
                }
            }
        }
    }
    for 线程 in 活动.keys().cloned().collect::<Vec<_>>() {
        if !失败(
            &mut 活动,
            &mut 路由,
            &事件,
            &线程,
            目标失败代码::结果未知,
            "控制器关闭，执行结果未知".into(),
        ) {
            break;
        }
    }
    let 清理 = 连接.关闭().await;
    // 关闭前有界排空已接受事件；消费者停读时明确返回积压错误。
    let 排空 = tokio::time::timeout(Duration::from_secs(2), async {
        while 事件.待发送() {
            let 许可 = 事件.发送.reserve().await.map_err(|_| ())?;
            if let Some(项) = 事件.取出() {
                许可.send(项);
            }
        }
        Ok::<(), ()>(())
    })
    .await;
    if let Some(回复) = 关闭回复 {
        let _ = 回复.send(if matches!(排空, Ok(Ok(()))) {
            清理
        } else {
            Err(连接错误::事件积压)
        });
    }
}

fn 允许补充回读(次数: &mut u8) -> bool {
    if *次数 >= 1 {
        return false;
    }
    *次数 += 1;
    true
}

fn 派发恢复请求(
    连接: Codex连接,
    发送: mpsc::Sender<恢复响应>,
    线程: String,
    代次: u64,
    请求: (String, Value),
    超时: Duration,
    保护: 请求保护,
) {
    let 截止 = Instant::now() + 超时;
    tokio::spawn(async move {
        let (检查, mut 取消) = 保护;
        use super::goal_send_guard::{
            保有租约直到发送终结, 本地写入终结, 终结未知
        };
        let (方法, 参数) = 请求;
        let 检查 = 检查.unwrap_or_else(|| Arc::new(|| true));
        if 取消.has_changed().is_err() || *取消.borrow() || !(检查)() {
            let _ = 发送
                .send(恢复响应 {
                    线程,
                    代次,
                    方法,
                    结果: Err(恢复请求错误::租约失权),
                    结果未知: false,
                    事件水位: 0,
                    截止,
                })
                .await;
            return;
        }
        let (mut 响应, 屏障) = 连接.发起内部请求(&方法, 参数);
        let 终结 = 保有租约直到发送终结(检查.clone(), 检查, async move {
            屏障
                .等待()
                .await
                .map(|值| match 值 {
                    super::connection::写入终结::未发送 => 本地写入终结::未发送,
                    super::connection::写入终结::已写完整帧 => {
                        本地写入终结::完整帧
                    }
                    super::connection::写入终结::已派发写入结束且写端关闭 => {
                        本地写入终结::写侧已关闭
                    }
                })
                .map_err(|_| 终结未知)
        });
        let 值 = tokio::select! {
            biased;
            _ = 取消.changed() => None,
            值 = tokio::time::timeout_at(截止, 响应.等待()) => 值.ok().and_then(Result::ok),
        };
        if 值.is_none() {
            响应.取消();
        }
        let 完整 = if 值.is_some() {
            tokio::select! {
                biased;
                _ = 取消.changed() => false,
                证明 = tokio::time::timeout_at(截止, 终结) => matches!(证明, Ok(Ok(Ok(本地写入终结::完整帧)))),
            }
        } else {
            false
        };
        let (结果, 结果未知, 事件水位) = match (值, 完整) {
            (Some(响应), true) => match 响应.结果 {
                Ok(值) => (Ok(值), false, 响应.事件水位),
                Err(连接错误::远端(错误)) => (
                    Err(if 错误["code"] == -32601 {
                        恢复请求错误::不支持
                    } else {
                        恢复请求错误::拒绝
                    }),
                    false,
                    响应.事件水位,
                ),
                Err(_) => (Err(恢复请求错误::结果未知), true, 响应.事件水位),
            },
            _ => {
                响应.取消();
                (Err(恢复请求错误::结果未知), true, u64::MAX)
            }
        };
        let _ = 发送
            .send(恢复响应 {
                线程,
                代次,
                方法,
                结果,
                结果未知,
                事件水位,
                截止,
            })
            .await;
    });
}

fn 派发请求(
    连接: Codex连接,
    发送: mpsc::Sender<请求结果>,
    线程: String,
    代次: u64,
    超时: Duration,
    方法: &'static str,
    参数: Value,
) {
    let 截止 = Instant::now() + 超时;
    tokio::spawn(async move {
        let (结果, 结果未知, 事件水位) =
            match tokio::time::timeout_at(截止, 连接.请求带事件水位(方法, 参数)).await
            {
                Ok(Ok(响应)) => match 响应.结果 {
                    Ok(值) => (Ok(值), false, 响应.事件水位),
                    Err(连接错误::远端(_)) => (
                        Err((目标失败代码::失败, "上游拒绝请求".into())),
                        false,
                        响应.事件水位,
                    ),
                    Err(_) => (
                        Err((目标失败代码::结果未知, "上游请求结果未知".into())),
                        true,
                        响应.事件水位,
                    ),
                },
                Ok(Err(_)) => (
                    Err((目标失败代码::结果未知, "上游请求结果未知".into())),
                    true,
                    u64::MAX,
                ),
                Err(_) => (
                    Err((目标失败代码::结果未知, "上游请求超时，执行结果未知".into())),
                    true,
                    u64::MAX,
                ),
            };
        let _ = 发送
            .send(请求结果 {
                线程,
                代次,
                结果,
                方法,
                结果未知,
                事件水位,
                截止,
            })
            .await;
    });
}

fn 影响快照(消息: &Value) -> bool {
    matches!(
        消息["method"].as_str(),
        Some("thread/goal/updated" | "thread/goal/cleared" | "turn/started" | "turn/completed")
    )
}

fn 更新快照水位(水位: &mut u64, 消息: &Value, 序号: u64) {
    if 影响快照(消息) {
        *水位 = 序号;
    }
}

fn 应用有序快照(
    投影: &mut 目标投影,
    最近通知: u64,
    水位: u64,
    目标: Value,
) -> Result<bool, 目标投影错误> {
    if 最近通知 > 水位 {
        return Ok(false);
    }
    let 标记 = 投影.捕获回读标记();
    投影.应用回读(标记, 目标)
}

fn 失败(
    活动: &mut HashMap<String, 运行中>,
    路由: &mut 目标事件路由,
    事件: &目标事件队列,
    线程: &str,
    代码: 目标失败代码,
    原因: String,
) -> bool {
    路由.结束跟踪(线程);
    活动.remove(线程).is_none_or(|项| {
        if 项.本地已报告 {
            return true;
        }
        事件
            .try_send(目标控制事件::失败 {
                操作: 项.操作,
                线程: 线程.into(),
                代码,
                原因,
            })
            .is_ok()
    })
}

fn 输出(
    活动: &mut HashMap<String, 运行中>,
    不确定线程: &mut HashSet<String>,
    路由: &mut 目标事件路由,
    事件: &目标事件队列,
    线程: &str,
) -> bool {
    let Some(项) = 活动.get(线程) else {
        return true;
    };
    let Some(投影) = 路由.获取(线程) else {
        return true;
    };
    if 不确定线程.contains(线程) {
        return true;
    }
    for 参数 in 投影.取出待发送可重试错误() {
        if 事件
            .try_send(目标控制事件::可重试错误 {
                操作: 项.操作.clone(),
                线程: 线程.into(),
                参数,
            })
            .is_err()
        {
            return false;
        }
    }
    if let Some(参数) = 投影.不可重试错误().cloned() {
        let 操作 = 项.操作.clone();
        活动.remove(线程);
        不确定线程.insert(线程.into());
        路由.结束跟踪(线程);
        return 事件
            .try_send(目标控制事件::上游错误 {
                操作,
                线程: 线程.into(),
                参数,
            })
            .is_ok();
    }
    for 消息 in 投影.取出待发送消息() {
        if 事件
            .try_send(目标控制事件::消息 {
                操作: 项.操作.clone(),
                线程: 线程.into(),
                标识: 消息.标识,
                内容: 消息.内容,
                阶段: 消息.阶段,
            })
            .is_err()
        {
            return false;
        }
    }
    if !项.已响应 {
        return true;
    }
    let 终态 = if 投影.目标已清除() {
        Some((
            "cleared".to_owned(),
            投影.当前轮次().map(str::to_owned),
            None,
        ))
    } else {
        投影.已确认终态().map(|(状态, 轮次, 轮次状态)| {
            (
                状态.to_owned(),
                轮次.map(str::to_owned),
                轮次状态.map(str::to_owned),
            )
        })
    };
    if let Some((状态, 轮次, 轮次状态)) = 终态 {
        let 结果 = 目标控制事件::结果 {
            操作: 项.操作.clone(),
            线程: 线程.into(),
            状态,
            轮次,
            轮次状态,
            目标: 投影.当前目标().cloned(),
            文本: 投影.输出文本(),
        };
        活动.remove(线程);
        路由.结束跟踪(线程);
        return 事件.try_send(结果).is_ok();
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::app_server::tests::test_app_server;

    #[tokio::test]
    async fn 已入队的恢复请求在出队前失权时不发往上游() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let 进程 = test_app_server(
            r#"$null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"fixture/unexpected"}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"method":"fixture/unexpected"}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 初始 = 参数("a", "op", Duration::ZERO);
        初始.动作 = 目标操作::恢复跟踪;
        控制.开始(初始).await.unwrap();
        let 有效 = Arc::new(AtomicBool::new(true));
        let 检查 = 有效.clone();
        let (回复, 接收) = oneshot::channel();
        assert!(
            控制
                .命令
                .try_send(命令::恢复请求 {
                    线程: "a".into(),
                    绑定: None,
                    方法: "thread/goal/get".into(),
                    参数: json!({"threadId":"a"}),
                    超时: Duration::from_secs(5),
                    请求令牌: None,
                    屏障标记: None,
                    租约检查: Some(Arc::new(move || 检查.load(Ordering::SeqCst))),
                    回复,
                })
                .is_ok()
        );
        有效.store(false, Ordering::SeqCst);
        assert!(matches!(接收.await.unwrap(), Err(恢复请求错误::租约失权)));
        assert!(控制.开始恢复激活周期("a".into()).await.is_err());
        for (线程, 就绪) in [("b", false), ("c", true)] {
            let mut 启动 = 参数(线程, &format!("op-{线程}"), Duration::ZERO);
            启动.动作 = 目标操作::恢复跟踪;
            控制.开始(启动).await.unwrap();
            let 有效 = Arc::new(AtomicBool::new(true));
            let 检查 = 有效.clone();
            let (回复, 接收) = oneshot::channel();
            let 检查: Arc<dyn Fn() -> bool + Send + Sync> =
                Arc::new(move || 检查.load(Ordering::SeqCst));
            let 命令 = if 就绪 {
                命令::恢复就绪(线程.into(), Some(检查), 回复)
            } else {
                命令::新激活周期(线程.into(), Some(检查), 回复)
            };
            assert!(控制.命令.try_send(命令).is_ok());
            有效.store(false, Ordering::SeqCst);
            assert!(接收.await.unwrap().is_err());
            assert!(
                控制
                    .开始(参数(线程, "again", Duration::ZERO))
                    .await
                    .is_err()
            );
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(200), 事件.recv())
                .await
                .is_err()
        );
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 自然退出先交付真实事件且清理报告可重复读取() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"method":"fixture/before-exit"}'); exit 7"#,
            r#"printf '%s\n' '{"method":"fixture/before-exit"}'; exit 7"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut 收到通知 = false;
            let mut 收到退出 = false;
            while let Some(事件) = 事件.recv().await {
                match 事件 {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } if 值["method"] == "fixture/before-exit" => {
                        assert!(!收到退出);
                        收到通知 = true;
                    }
                    目标控制事件::上游 {
                        事件: AppServerEvent::Exited(状态),
                        ..
                    } => {
                        assert!(收到通知 && !收到退出);
                        assert_eq!(状态.code(), Some(7));
                        收到退出 = true;
                    }
                    _ => {}
                }
            }
            assert!(收到通知 && 收到退出);
        })
        .await
        .unwrap();
        let 报告 = tokio::time::timeout(Duration::from_secs(10), 控制.清理报告())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            报告.root_status.as_ref().and_then(|状态| 状态.code()),
            Some(7)
        );
        assert!(matches!(
            报告.tree,
            crate::process::TreeCleanup::Unknown { .. }
        ));
        assert_eq!(控制.清理报告().await.unwrap(), 报告);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 显式关闭保留未知并可查询同一清理报告() {
        let 进程 = test_app_server(
            r#"while($null -ne [Console]::In.ReadLine()) {}"#,
            r#"while IFS= read -r line; do :; done"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
        let 报告 = 控制.清理报告().await.unwrap();
        assert!(matches!(
            报告.tree,
            crate::process::TreeCleanup::Unknown { .. }
        ));
        assert_eq!(控制.清理报告().await.unwrap(), 报告);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
        assert!(事件.recv().await.is_none());
    }

    #[tokio::test]
    async fn 双租约监控可中断控制器恢复请求() {
        use crate::codex::goal_resume::{双租约保护, 恢复错误};
        for 失权运行锁 in [true, false] {
            let 进程 = test_app_server(
                r#"$null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"fixture/received"}'); Start-Sleep -Seconds 60"#,
                r#"IFS= read -r request; printf '%s\n' '{"method":"fixture/received"}'; exec sleep 60"#,
            ).await;
            let (连接, 上游) = Codex连接::启动(进程);
            let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
            let mut 参数a = 参数("a", "op", Duration::ZERO);
            参数a.动作 = 目标操作::恢复跟踪;
            控制.开始(参数a).await.unwrap();
            let (运行, 运行通知) = tokio::sync::watch::channel(false);
            let (恢复, 恢复通知) = tokio::sync::watch::channel(false);
            let 请求控制 = 控制.clone();
            let 封存控制 = 控制.clone();
            let 任务 = tokio::spawn(async move {
                let mut 保护 = 双租约保护::新建(&|| true, &|| true, 运行通知, 恢复通知);
                保护
                    .执行(
                        async move {
                            请求控制
                                .恢复请求(
                                    "a".into(),
                                    "thread/goal/get".into(),
                                    json!({"threadId":"a"}),
                                    Duration::from_secs(10),
                                )
                                .await
                                .map_err(|_| 恢复错误::基础设施)
                        },
                        || async move {
                            let _ = 封存控制.恢复租约失权("a".into()).await;
                        },
                    )
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if matches!(事件.recv().await, Some(目标控制事件::上游 { 事件: AppServerEvent::Notification(消息), .. }) if 消息["method"] == "fixture/received") { break; }
                }
            }).await.unwrap();
            if 失权运行锁 {
                运行.send_replace(true);
            } else {
                恢复.send_replace(true);
            }
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(1), 任务)
                    .await
                    .unwrap()
                    .unwrap(),
                Err(恢复错误::租约失权)
            ));
            assert!(
                控制
                    .开始(参数("a", "again", Duration::from_secs(5)))
                    .await
                    .is_err()
            );
            assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
        }
    }

    #[tokio::test]
    async fn 发起恢复请求前失权不向上游写入() {
        let 进程 = test_app_server(
            r#"$null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"fixture/unexpected"}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"method":"fixture/unexpected"}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 参数 = 参数("a", "op", Duration::ZERO);
        参数.动作 = 目标操作::恢复跟踪;
        控制.开始(参数).await.unwrap();
        assert!(控制.恢复租约失权("a".into()).await.unwrap());
        assert!(matches!(
            控制
                .恢复请求(
                    "a".into(),
                    "thread/goal/set".into(),
                    json!({"threadId":"a","status":"paused"}),
                    Duration::from_secs(5)
                )
                .await,
            Err(恢复请求错误::结果未知)
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(250), 事件.recv())
                .await
                .is_err()
        );
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 恢复租约失权立即中止等待且迟到响应不影响其他线程() {
        恢复中断并隔离迟到响应(false).await;
    }

    #[tokio::test]
    async fn 恢复调用方取消后隔离线程与迟到响应() {
        恢复中断并隔离迟到响应(true).await;
    }

    async fn 恢复中断并隔离迟到响应(调用方取消: bool) {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/received","params":{"threadId":"a"}}'); $release=[Console]::In.ReadLine()|ConvertFrom-Json; if($release.method -ne 'fixture/release'){exit 2}; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='b';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"method":"fixture/received","params":{"threadId":"a"}}'; IFS= read -r release; case "$release" in *'"method":"fixture/release"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active"}}}'; IFS= read -r b; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"b","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        let mut 参数a = 参数("a", "op-a", Duration::ZERO);
        参数a.动作 = 目标操作::恢复跟踪;
        控制.开始(参数a).await.unwrap();
        let 副本 = 控制.clone();
        let 请求 = tokio::spawn(async move {
            副本
                .恢复请求(
                    "a".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(10),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(事件.recv().await, Some(目标控制事件::上游 { 事件: AppServerEvent::Notification(消息), .. }) if 消息["method"] == "fixture/received") { break; }
            }
        }).await.unwrap();
        if 调用方取消 {
            请求.abort();
            assert!(请求.await.unwrap_err().is_cancelled());
            // 让控制器的周期性取消检查观察到关闭的回复通道。
            tokio::time::sleep(Duration::from_millis(150)).await;
        } else {
            assert!(控制.恢复租约失权("a".into()).await.unwrap());
            assert!(matches!(
                tokio::time::timeout(Duration::from_secs(1), 请求)
                    .await
                    .unwrap()
                    .unwrap(),
                Err(恢复请求错误::租约失权)
            ));
        }
        assert!(
            控制
                .开始(参数("a", "again", Duration::from_secs(2)))
                .await
                .is_err()
        );
        assert!(控制.恢复就绪("a".into()).await.is_err());
        连接
            .发送原始(json!({"method":"fixture/release"}))
            .await
            .unwrap();
        let mut 参数b = 参数("b", "op-b", Duration::from_secs(5));
        参数b.动作 = 目标操作::获取;
        控制.开始(参数b).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::目标变化 { 线程, .. } if 线程 == "a" => {
                        panic!("失权后不能应用迟到快照")
                    }
                    目标控制事件::结果 { 线程, 状态, .. } if 线程 == "b" => {
                        assert_eq!(状态, "blocked");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 恢复跟踪不写入且请求等待审批与通知水位() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; if($a.method -ne 'thread/goal/get'){exit 2}; [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approve","params":{"threadId":"a"}}'); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.id -ne 'approval' -or $r.result.ok -ne $true){exit 3}; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='paused';updatedAt=42}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -ne 'thread/goal/set' -or $b.params.status -ne 'active'){exit 4}; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='a';status='active';updatedAt=43}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *'thread/goal/get'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}' '{"id":"approval","method":"approve","params":{"threadId":"a"}}'; IFS= read -r r; case "$r" in *approval*true*) ;; *) exit 3 ;; esac; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"paused","updatedAt":42}}}'; IFS= read -r b; case "$b" in *'thread/goal/set'*'"status":"active"'*) ;; *) exit 4 ;; esac; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"a","status":"active","updatedAt":43}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 参数 = 参数("a", "resume", Duration::from_secs(5));
        参数.动作 = 目标操作::恢复跟踪;
        控制.开始(参数).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(150), 事件.recv())
                .await
                .is_err()
        );
        assert!(控制.恢复就绪("a".into()).await.is_err());
        let 副本 = 控制.clone();
        let 请求 = tokio::spawn(async move {
            副本
                .恢复请求(
                    "a".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(5),
                )
                .await
        });
        let mut 审批 = false;
        let mut 开始 = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::轮次开始 { 轮次, .. } => {
                        assert_eq!(轮次, "old");
                        开始 = true;
                    }
                    目标控制事件::服务端请求 { 请求, .. } => {
                        assert!(开始);
                        控制
                            .回复服务端(请求["id"].clone(), json!({"ok":true}))
                            .await
                            .unwrap();
                        审批 = true;
                    }
                    目标控制事件::目标变化 {
                        目标: Some(目标),
                        来源: 目标更新来源::快照,
                        ..
                    } => {
                        assert!(审批);
                        assert_eq!(目标["status"], "paused");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(请求.await.unwrap().unwrap()["goal"]["updatedAt"], 42);
        assert!(控制.恢复就绪("a".into()).await.is_err());
        控制.开始恢复激活周期("a".into()).await.unwrap();
        let 响应 = 控制
            .恢复请求(
                "a".into(),
                "thread/goal/set".into(),
                json!({"threadId":"a","status":"active"}),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(响应["goal"]["status"], "active");
        assert!(matches!(
            控制
                .恢复请求(
                    "a".into(),
                    "thread/goal/set".into(),
                    json!({"threadId":"a","status":"active"}),
                    Duration::from_secs(5)
                )
                .await,
            Err(恢复请求错误::不可用)
        ));
        控制.恢复就绪("a".into()).await.unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 恢复失权执行时绑定操作及代次并隔离其他线程() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"b"}}'); $reply=[Console]::In.ReadLine()|ConvertFrom-Json; if ($reply.id -ne 'approval') { exit 7 }; Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"b"}}'; IFS= read -r reply; case "$reply" in *approval*) ;; *) exit 7;; esac; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, _本地, _恢复, _失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        let mut a = 参数("a", "new", Duration::ZERO);
        a.动作 = 目标操作::恢复跟踪;
        let 代次 = 控制.开始带代次(a).await.unwrap();
        let mut b = 参数("b", "other", Duration::ZERO);
        b.动作 = 目标操作::恢复跟踪;
        let 另一代次 = 控制.开始带代次(b).await.unwrap();
        assert!(
            !控制
                .恢复租约失权绑定("old".into(), "a".into(), 代次)
                .await
                .unwrap()
        );
        assert!(
            !控制
                .恢复租约失权绑定("new".into(), "a".into(), 另一代次)
                .await
                .unwrap()
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let 目标控制事件::服务端请求 { 请求, .. } = 事件.recv().await.unwrap()
                {
                    控制
                        .回复服务端(请求["id"].clone(), json!({"decision":"accept"}))
                        .await
                        .unwrap();
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(
            控制
                .恢复租约失权绑定("new".into(), "a".into(), 代次)
                .await
                .unwrap()
        );
        assert!(
            !控制
                .恢复租约失权绑定("new".into(), "a".into(), 代次)
                .await
                .unwrap()
        );
        assert!(控制.结束跟踪("b".into()).await.unwrap());
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 运行锁失权保留关联并按代次隔离迟到事件() {
        let 进程 = test_app_server(
            r#"Start-Sleep -Milliseconds 300; [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"a","goal":{"threadId":"a","status":"complete"}}}'); [Console]::Out.WriteLine('{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"a"}}'); $reply=[Console]::In.ReadLine()|ConvertFrom-Json; if ($reply.id -ne 'approval') { exit 7 }; Start-Sleep -Seconds 60"#,
            r#"sleep 0.3; printf '%s\n' '{"method":"thread/goal/updated","params":{"threadId":"a","goal":{"threadId":"a","status":"complete"}}}' '{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"a"}}'; IFS= read -r reply; case "$reply" in *approval*) ;; *) exit 7;; esac; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, _本地, _恢复, mut 失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        let mut 启动参数 = 参数("a", "op-a", Duration::ZERO);
        启动参数.动作 = 目标操作::恢复跟踪;
        let 代次 = 控制.开始带代次(启动参数).await.unwrap();
        let mut 另一参数 = 参数("b", "op-b", Duration::ZERO);
        另一参数.动作 = 目标操作::恢复跟踪;
        let 另一代次 = 控制.开始带代次(另一参数).await.unwrap();
        assert!(!控制.运行租约失权("a".into(), 另一代次).await.unwrap());
        assert!(控制.运行租约失权("a".into(), 代次).await.unwrap());
        assert!(!控制.运行租约失权("a".into(), 代次).await.unwrap());
        assert_eq!(
            失权.recv().await.unwrap(),
            运行租约失权通知 {
                操作: "op-a".into(),
                线程: "a".into(),
                代次
            }
        );
        assert!(控制.开始(参数("a", "retry", Duration::ZERO)).await.is_err());
        let mut 审批 = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !审批 {
                match 事件.recv().await.unwrap() {
                    目标控制事件::上游 {
                        操作,
                        线程,
                        事件: AppServerEvent::Notification(_),
                        ..
                    } => {
                        assert_eq!(操作.as_deref(), Some("op-a"));
                        assert_eq!(线程.as_deref(), Some("a"));
                    }
                    目标控制事件::服务端请求 {
                        操作, 线程, 请求,
                    ..
                    } => {
                        assert_eq!(操作.as_deref(), Some("op-a"));
                        assert_eq!(线程.as_deref(), Some("a"));
                        控制
                            .回复服务端(请求["id"].clone(), json!({"decision":"accept"}))
                            .await
                            .unwrap();
                        审批 = true;
                    }
                    目标控制事件::结果 { .. }
                    | 目标控制事件::失败 { .. }
                    | 目标控制事件::目标变化 { .. } => panic!("失权不可伪造终态或快照"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(100), 失权.recv())
                .await
                .is_err()
        );
        assert!(控制.结束跟踪("b".into()).await.unwrap());
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 运行锁失权通知接收端关闭时封存并失败关闭() {
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _本地, _恢复, 失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        let mut 启动参数 = 参数("a", "op", Duration::ZERO);
        启动参数.动作 = 目标操作::恢复跟踪;
        let 代次 = 控制.开始带代次(启动参数).await.unwrap();
        drop(失权);
        assert!(控制.运行租约失权("a".into(), 代次).await.is_err());
        assert!(控制.开始(参数("a", "retry", Duration::ZERO)).await.is_err());
    }

    #[tokio::test]
    async fn 运行锁失权隔离在途请求的迟到快照() {
        let 进程 = test_app_server(
            r#"$r=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/received","params":{"threadId":"a"}}'); Start-Sleep -Milliseconds 500; [Console]::Out.WriteLine((@{id=$r.id;result=@{goal=@{threadId='a';status='complete'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r r; printf '%s\n' '{"method":"fixture/received","params":{"threadId":"a"}}'; sleep 0.5; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"complete"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, _本地, _恢复, mut 失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        let mut 启动参数 = 参数("a", "op", Duration::ZERO);
        启动参数.动作 = 目标操作::恢复跟踪;
        let 代次 = 控制.开始带代次(启动参数).await.unwrap();
        let 副本 = 控制.clone();
        let 请求 = tokio::spawn(async move {
            副本
                .恢复请求(
                    "a".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(5),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let 目标控制事件::上游 {
                    事件: AppServerEvent::Notification(v),
                    ..
                } = 事件.recv().await.unwrap()
                    && v["method"] == "fixture/received"
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(控制.运行租约失权("a".into(), 代次).await.unwrap());
        assert_eq!(失权.recv().await.unwrap().代次, 代次);
        assert!(matches!(请求.await.unwrap(), Err(恢复请求错误::租约失权)));
        assert!(
            tokio::time::timeout(Duration::from_millis(900), 事件.recv())
                .await
                .is_err()
        );
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 运行锁失权通知满载时失败关闭() {
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _本地, _恢复, 失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        for 编号 in 0..65 {
            let 线程 = format!("thread-{编号}");
            let mut 启动参数 = 参数(&线程, "op", Duration::ZERO);
            启动参数.动作 = 目标操作::恢复跟踪;
            let 代次 = 控制.开始带代次(启动参数).await.unwrap();
            let 结果 = 控制.运行租约失权(线程.clone(), 代次).await;
            if 编号 < 64 {
                assert!(结果.unwrap());
                assert!(控制.结束跟踪(线程).await.unwrap());
            } else {
                assert!(结果.is_err());
            }
        }
        assert_eq!(失权.len(), 64);
        assert!(控制.开始(参数("next", "op", Duration::ZERO)).await.is_err());
    }

    #[tokio::test]
    async fn 本地结果未知独立交付并禁止迟到完成() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; Start-Sleep -Milliseconds 600; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='complete'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; sleep 0.6; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"complete"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, mut 本地) = 目标控制器::启动带本地通知(连接, 上游, 0);
        let mut 参数 = 参数("a", "op", Duration::ZERO);
        参数.请求超时 = Duration::from_millis(150);
        let 代次 = 控制.开始带代次(参数).await.unwrap();
        let 通知 = tokio::time::timeout(Duration::from_secs(2), 本地.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (通知.操作.as_str(), 通知.线程.as_str(), 通知.代次),
            ("op", "a", 代次)
        );
        assert!(
            控制
                .开始(super::tests::参数("a", "retry", Duration::ZERO))
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(800), 事件.recv())
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), 本地.recv())
                .await
                .is_err()
        );
        assert!(控制.结束跟踪("a".into()).await.unwrap());
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 恢复请求无水位超时发本地未知并隔离迟到快照() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; Start-Sleep -Milliseconds 600; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; sleep 0.6; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, mut 目标本地, mut 本地) =
            目标控制器::启动带恢复本地通知(连接, 上游, 0);
        let mut 启动参数 = 参数("a", "recover", Duration::ZERO);
        启动参数.动作 = 目标操作::恢复跟踪;
        let 代次 = 控制.开始带代次(启动参数).await.unwrap();
        let 控制副本 = 控制.clone();
        let 请求 = tokio::spawn(async move {
            控制副本
                .恢复请求带令牌(
                    "a".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"a"}),
                    Duration::from_millis(150),
                    42,
                )
                .await
        });
        let 通知 = tokio::time::timeout(Duration::from_secs(3), 本地.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (
                通知.操作.as_str(),
                通知.线程.as_str(),
                通知.代次,
                通知.请求令牌
            ),
            ("recover", "a", 代次, 42)
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), 目标本地.recv())
                .await
                .is_err()
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(100), 本地.recv())
                .await
                .is_err()
        );
        assert!(控制.恢复就绪("a".into()).await.is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(800), 事件.recv())
                .await
                .is_err()
        );
        assert!(!请求.is_finished());
        assert!(控制.结束跟踪("a".into()).await.unwrap());
        assert!(matches!(请求.await.unwrap(), Err(恢复请求错误::租约失权)));
        let mut 下个参数 = 参数("b", "next", Duration::ZERO);
        下个参数.动作 = 目标操作::恢复跟踪;
        控制.开始带代次(下个参数).await.unwrap();
        assert!(matches!(
            控制
                .恢复请求带令牌(
                    "b".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"b"}),
                    Duration::from_secs(1),
                    42
                )
                .await,
            Err(恢复请求错误::不可用)
        ));
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 有序非阻塞发起恢复请求并隔离令牌() {
        let 进程 = test_app_server(
            r#"while($null -ne [Console]::In.ReadLine()) {}"#,
            r#"while IFS= read -r line; do :; done"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _目标本地, mut 恢复本地) =
            目标控制器::启动带恢复本地通知(连接, 上游, 0);
        let mut 代次 = Vec::new();
        for 线程 in ["a", "b"] {
            let mut 启动 = 参数(线程, 线程, Duration::ZERO);
            启动.动作 = 目标操作::恢复跟踪;
            代次.push(控制.开始带代次(启动).await.unwrap());
        }
        let 一 = 控制
            .发起恢复请求带令牌(
                "a".into(),
                "thread/goal/get".into(),
                json!({"threadId":"a"}),
                Duration::from_millis(150),
                1,
                Some(Arc::new(|| true)),
            )
            .unwrap();
        let 二 = 控制
            .发起恢复请求带令牌(
                "b".into(),
                "thread/goal/get".into(),
                json!({"threadId":"b"}),
                Duration::from_millis(150),
                2,
                Some(Arc::new(|| true)),
            )
            .unwrap();
        let mut 收到 = Vec::new();
        for _ in 0..2 {
            let 值 = tokio::time::timeout(Duration::from_secs(3), 恢复本地.recv())
                .await
                .unwrap()
                .unwrap();
            收到.push((值.线程, 值.代次, 值.请求令牌));
        }
        收到.sort();
        assert_eq!(
            收到,
            vec![("a".into(), 代次[0], 1), ("b".into(), 代次[1], 2)]
        );
        assert!(控制.结束跟踪("a".into()).await.unwrap());
        assert!(控制.恢复租约失权("b".into()).await.unwrap());
        assert!(matches!(一.await.unwrap(), Err(恢复请求错误::租约失权)));
        assert!(matches!(二.await.unwrap(), Err(恢复请求错误::租约失权)));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), 恢复本地.recv())
                .await
                .is_err()
        );
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 恢复本地通知接收端关闭时失败关闭() {
        let 进程 = test_app_server(
            r#"while($null -ne [Console]::In.ReadLine()) {}"#,
            r#"while IFS= read -r line; do :; done"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, _目标本地, 恢复本地) =
            目标控制器::启动带恢复本地通知(连接, 上游, 0);
        drop(恢复本地);
        let mut 启动 = 参数("a", "recover", Duration::ZERO);
        启动.动作 = 目标操作::恢复跟踪;
        控制.开始带代次(启动).await.unwrap();
        let _请求 = 控制
            .发起恢复请求带令牌(
                "a".into(),
                "thread/goal/get".into(),
                json!({"threadId":"a"}),
                Duration::from_millis(100),
                1,
                Some(Arc::new(|| true)),
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while 事件.recv().await.is_some() {}
        })
        .await
        .unwrap();
        assert!(控制.开始(参数("b", "other", Duration::ZERO)).await.is_err());
    }

    #[tokio::test]
    async fn 恢复本地通知满载时失败关闭() {
        let 进程 = test_app_server(
            r#"while($null -ne [Console]::In.ReadLine()) {}"#,
            r#"while IFS= read -r line; do :; done"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, _目标本地, 恢复本地) =
            目标控制器::启动带恢复本地通知(连接, 上游, 0);
        let mut 等待 = Vec::new();
        for 索引 in 0..64_u64 {
            let 线程 = format!("thread-{索引}");
            let mut 启动 = 参数(&线程, &线程, Duration::ZERO);
            启动.动作 = 目标操作::恢复跟踪;
            控制.开始带代次(启动).await.unwrap();
            等待.push(
                控制
                    .发起恢复请求带令牌(
                        线程.clone(),
                        "thread/goal/get".into(),
                        json!({"threadId":线程}),
                        Duration::from_millis(200),
                        索引,
                        Some(Arc::new(|| true)),
                    )
                    .unwrap(),
            );
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while 恢复本地.len() != 64 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(控制.结束跟踪("thread-0".into()).await.unwrap());
        assert!(等待.remove(0).await.unwrap().is_err());
        let mut 启动 = 参数("extra", "extra", Duration::ZERO);
        启动.动作 = 目标操作::恢复跟踪;
        控制.开始带代次(启动).await.unwrap();
        let _额外 = 控制
            .发起恢复请求带令牌(
                "extra".into(),
                "thread/goal/get".into(),
                json!({"threadId":"extra"}),
                Duration::from_millis(200),
                64,
                Some(Arc::new(|| true)),
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while 事件.recv().await.is_some() {}
        })
        .await
        .unwrap();
        assert!(
            控制
                .开始(参数("other", "other", Duration::ZERO))
                .await
                .is_err()
        );
        assert_eq!(恢复本地.len(), 64);
    }

    #[tokio::test]
    async fn 暂停未知水位停止后回收有界槽() {
        let 进程 = test_app_server(
            r#"while($null -ne [Console]::In.ReadLine()) {}"#,
            r#"while IFS= read -r line; do :; done"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _本地) = 目标控制器::启动带本地通知(连接, 上游, 0);
        let mut 请求 = Vec::new();
        for 索引 in 0..64 {
            let 控制 = 控制.clone();
            请求.push(tokio::spawn(async move {
                let 线程 = format!("pause-{索引}");
                控制
                    .用户暂停请求(
                        线程.clone(),
                        "thread/goal/get".into(),
                        json!({"threadId":线程}),
                        Duration::from_millis(200),
                        Arc::new(|| true),
                    )
                    .await
            }));
        }
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(matches!(
            控制
                .用户暂停请求(
                    "extra".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"extra"}),
                    Duration::from_millis(200),
                    Arc::new(|| true)
                )
                .await,
            Err(恢复请求错误::不可用)
        ));
        assert!(控制.结束跟踪("pause-0".into()).await.unwrap());
        assert!(matches!(
            请求.remove(0).await.unwrap(),
            Err(恢复请求错误::租约失权)
        ));
        let 控制副本 = 控制.clone();
        let mut 下一请求 = tokio::spawn(async move {
            控制副本
                .用户暂停请求(
                    "extra".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"extra"}),
                    Duration::from_millis(200),
                    Arc::new(|| true),
                )
                .await
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(500), &mut 下一请求)
                .await
                .is_err()
        );
        assert!(控制.结束跟踪("extra".into()).await.unwrap());
        assert!(matches!(
            下一请求.await.unwrap(),
            Err(恢复请求错误::租约失权)
        ));
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 本地通知接收端关闭时控制器失败关闭() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine(); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; exec sleep 60"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, 本地) = 目标控制器::启动带本地通知(连接, 上游, 0);
        drop(本地);
        let mut 启动参数 = 参数("a", "op", Duration::ZERO);
        启动参数.请求超时 = Duration::from_millis(100);
        控制.开始带代次(启动参数).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), async {
            while 事件.recv().await.is_some() {}
        })
        .await
        .unwrap();
        assert!(控制.开始(参数("b", "other", Duration::ZERO)).await.is_err());
    }

    #[tokio::test]
    async fn 未知水位有界占槽且停止后回收() {
        let 进程 = test_app_server(
            r#"while($null -ne [Console]::In.ReadLine()) {}"#,
            r#"while IFS= read -r line; do :; done"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, mut 本地) = 目标控制器::启动带本地通知(连接, 上游, 0);
        for 索引 in 0..64 {
            let mut 启动参数 = 参数(
                &format!("thread-{索引}"),
                &format!("op-{索引}"),
                Duration::ZERO,
            );
            启动参数.请求超时 = Duration::from_millis(200);
            控制.开始(启动参数).await.unwrap();
        }
        tokio::time::timeout(Duration::from_secs(10), async {
            for _ in 0..64 {
                本地.recv().await.expect("本地通知流提前关闭");
            }
        })
        .await
        .unwrap();
        assert!(
            控制
                .开始(参数("extra", "extra", Duration::ZERO))
                .await
                .is_err()
        );
        assert!(控制.结束跟踪("thread-0".into()).await.unwrap());
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if 控制
                    .开始(参数("extra", "extra", Duration::ZERO))
                    .await
                    .is_ok()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 水位未知时停止后隔离迟到响应() {
        测试水位未知后中止(false).await;
    }

    #[tokio::test]
    async fn 水位未知时失权后隔离迟到响应() {
        测试水位未知后中止(true).await;
    }

    async fn 测试水位未知后中止(失权: bool) {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/received"}'); Start-Sleep -Milliseconds 500; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='complete'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='b';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"method":"fixture/received"}'; sleep 0.5; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"complete"}}}'; IFS= read -r b; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"b","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, _本地) = 目标控制器::启动带本地通知(连接, 上游, 0);
        let mut 首次 = 参数("a", "old", Duration::from_millis(150));
        首次.请求超时 = Duration::from_millis(150);
        控制.开始(首次).await.unwrap();
        assert!(
            matches!(事件.recv().await, Some(目标控制事件::上游 { 事件: AppServerEvent::Notification(v), .. }) if v["method"] == "fixture/received")
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(350), 事件.recv())
                .await
                .is_err()
        );
        assert!(控制.开始(参数("a", "retry", Duration::ZERO)).await.is_err());
        if 失权 {
            assert!(控制.恢复租约失权("a".into()).await.unwrap());
        } else {
            assert!(控制.结束跟踪("a".into()).await.unwrap());
        }
        控制.开始(参数("b", "other", Duration::ZERO)).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::结果 { 操作, 状态, .. } if 操作 == "other" => {
                        assert_eq!(状态, "blocked");
                        break;
                    }
                    目标控制事件::结果 { 操作, .. } if 操作 == "old" => {
                        panic!("迟到快照不得完成旧目标")
                    }
                    目标控制事件::失败 { 操作, .. } if 操作 == "old" => {
                        panic!("水位未知不得提前输出失败")
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 请求超时等待水位后输出失败() {
        测试超时等待水位(false, false).await;
    }

    #[tokio::test]
    async fn 完成超时等待水位后输出失败() {
        测试超时等待水位(true, true).await;
    }

    #[tokio::test]
    async fn 本地未知后响应水位晚于通知及审批() {
        测试超时等待水位(false, true).await;
    }

    async fn 测试超时等待水位(完成超时: bool, 本地模式: bool) {
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 纳秒 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let 名称 = format!("twinny-controller-slot-{}-{纳秒}", std::process::id());
        let 目录 = 临时目录(std::env::temp_dir().join(名称));
        std::fs::create_dir(&目录.0).unwrap();
        let 放行 = 目录.0.join("release");
        let 已发 = 目录.0.join("sent");
        let 脚本 = r#"$init=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$init.id;result=@{ready=$true}}|ConvertTo-Json -Compress)); $first=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/ready"}'); $probe=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/probe-ready"}'); $stream=[Console]::OpenStandardInput(); $b=New-Object byte[] 4096; $n=0; while($n -lt 4096){$v=$stream.Read($b,$n,4096-$n); if($v -eq 0){exit 2}; $n += $v}; [Console]::Out.WriteLine('{"id":4,"result":{"external":true}}'); [Console]::Out.WriteLine('{"method":"fixture/notice","params":{"threadId":"a"}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approve","params":{"threadId":"a"}}'); [Console]::Out.WriteLine((@{id=$first.id;result=@{goal=@{threadId='a';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine((@{id=$probe.id;result=@{observed=$true}}|ConvertTo-Json -Compress)); [IO.File]::WriteAllText('SENT','sent'); while(!(Test-Path -LiteralPath 'RELEASE')){Start-Sleep -Milliseconds 10}; $reader=[IO.StreamReader]::new($stream); $null=$reader.ReadLine(); Start-Sleep -Seconds 60"#.replace("SENT", &已发.to_string_lossy().replace("'", "''")).replace("RELEASE", &放行.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#"IFS= read -r init; printf '%s\n' '{"id":1,"result":{"ready":true}}'; IFS= read -r first; printf '%s\n' '{"method":"fixture/ready"}'; IFS= read -r probe; printf '%s\n' '{"method":"fixture/probe-ready"}'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"id":4,"result":{"external":true}}' '{"method":"fixture/notice","params":{"threadId":"a"}}' '{"id":"approval","method":"approve","params":{"threadId":"a"}}' '{"id":2,"result":{"goal":{"threadId":"a","status":"active"}}}' '{"id":3,"result":{"observed":true}}'; printf sent > 'SENT'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r rest; exec sleep 60"#.replace("SENT", &已发.to_string_lossy().replace("'", "'\\''")).replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, mut 接收) = Codex连接::启动带空位(进程);
        连接
            .发送原始(json!({"id":"init","method":"initialize","params":{}}))
            .await
            .unwrap();
        let (水位, 握手) = 接收.recv有序项().await.unwrap();
        assert_eq!(水位, 1);
        assert!(matches!(握手, 连接流项::事件(AppServerEvent::Response(v)) if v["id"] == "init"));
        let (控制, mut 事件, mut 本地) = if 本地模式 {
            let (控制, 事件, 本地) =
                目标控制器::启动带本地通知(连接.clone(), 接收, 水位);
            (控制, 事件, Some(本地))
        } else {
            let (控制, 事件) = 目标控制器::启动于水位(连接.clone(), 接收, 水位);
            (控制, 事件, None)
        };
        let mut 启动参数 = 参数(
            "a",
            "op",
            if 完成超时 {
                Duration::from_secs(3)
            } else {
                Duration::ZERO
            },
        );
        启动参数.请求超时 = if 完成超时 {
            Duration::from_secs(8)
        } else {
            Duration::from_secs(3)
        };
        let 代次 = 控制.开始带代次(启动参数).await.unwrap();
        assert!(
            matches!(事件.recv().await, Some(目标控制事件::上游 { 序号: 2, 事件: AppServerEvent::Notification(v), .. }) if v["method"] == "fixture/ready")
        );
        let 探针连接 = 连接.clone();
        let 探针 =
            tokio::spawn(async move { 探针连接.请求带事件水位("probe", json!({})).await });
        assert!(
            matches!(事件.recv().await, Some(目标控制事件::上游 { 序号: 3, 事件: AppServerEvent::Notification(v), .. }) if v["method"] == "fixture/probe-ready")
        );
        let 外连接 = 连接.clone();
        let 外部 = tokio::spawn(async move {
            外连接.发送原始(json!({"id":"client","method":"external","params":{"payload":"x".repeat(2*1024*1024)}})).await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !已发.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        let 探针响应 = tokio::time::timeout(Duration::from_secs(5), 探针)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(探针响应.事件水位, 6);
        assert_eq!(探针响应.结果.unwrap()["observed"], true);
        assert!(!外部.is_finished());
        assert!(
            tokio::time::timeout(Duration::from_millis(3200), 事件.recv())
                .await
                .is_err()
        );
        assert!(!外部.is_finished());
        if let Some(本地) = &mut 本地 {
            let 通知 = tokio::time::timeout(Duration::from_secs(2), 本地.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                (通知.操作.as_str(), 通知.线程.as_str(), 通知.代次),
                ("op", "a", 代次)
            );
        }
        assert!(控制.开始(参数("a", "retry", Duration::ZERO)).await.is_err());
        外部.abort();
        let _ = 外部.await;
        std::fs::write(&放行, "release").unwrap();
        let (mut 通知, mut 审批) = (false, false);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::上游 {
                        序号,
                        事件: AppServerEvent::Notification(v),
                        ..
                    } if v["method"] == "fixture/notice" => {
                        assert_eq!(序号, 5);
                        通知 = true;
                    }
                    目标控制事件::服务端请求 { 序号, 请求, .. } => {
                        assert_eq!(序号, 6);
                        assert!(通知);
                        assert_eq!(请求["id"], "approval");
                        审批 = true;
                    }
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    } => panic!("超时后的快照不得应用"),
                    目标控制事件::响应水位已应用 {
                        操作,
                        线程,
                        代次: 结算代次,
                    } => {
                        assert!(本地模式 && 通知 && 审批);
                        assert_eq!((操作.as_str(), 线程.as_str(), 结算代次), ("op", "a", 代次));
                        break;
                    }
                    目标控制事件::失败 { 代码, .. } => {
                        assert!(!本地模式 && 通知 && 审批);
                        assert_eq!(
                            代码,
                            if 完成超时 {
                                目标失败代码::超时
                            } else {
                                目标失败代码::结果未知
                            }
                        );
                        break;
                    }
                    目标控制事件::上游 {
                        事件: AppServerEvent::Response(_),
                        ..
                    } => panic!("取消的外部响应不得交付"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 恢复前先跟踪并处理立即开始轮次和审批水位() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; if($a.method -ne 'thread/resume'){exit 2}; [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"live"}}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approve","params":{"threadId":"a"}}'); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.id -ne 'approval' -or $r.result.ok -ne $true){exit 3}; [Console]::Out.WriteLine((@{id=$a.id;result=@{thread=@{id='a'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *thread/resume*) ;; *) exit 2;; esac; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"live"}}}' '{"id":"approval","method":"approve","params":{"threadId":"a"}}'; IFS= read -r r; case "$r" in *approval*true*) ;; *) exit 3;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"a"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        assert!(matches!(
            控制
                .恢复请求(
                    "a".into(),
                    "thread/resume".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(5)
                )
                .await,
            Err(恢复请求错误::不可用)
        ));
        let mut 启动参数 = 参数("a", "op", Duration::ZERO);
        启动参数.动作 = 目标操作::恢复跟踪;
        控制.开始(启动参数).await.unwrap();
        let 副本 = 控制.clone();
        let 请求 = tokio::spawn(async move {
            副本
                .恢复请求(
                    "a".into(),
                    "thread/resume".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(5),
                )
                .await
        });
        let mut 原始 = false;
        let mut 开始 = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } if 值["method"] == "turn/started" => {
                        assert!(!开始);
                        原始 = true;
                    }
                    目标控制事件::轮次开始 {
                        操作, 线程, 轮次
                    } => {
                        assert!(原始 && !开始);
                        assert_eq!(
                            (操作.as_str(), 线程.as_str(), 轮次.as_str()),
                            ("op", "a", "live")
                        );
                        开始 = true;
                    }
                    目标控制事件::服务端请求 { 请求: 审批, .. } => {
                        assert!(开始);
                        assert!(!请求.is_finished());
                        控制
                            .回复服务端(审批["id"].clone(), json!({"ok":true}))
                            .await
                            .unwrap();
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(请求.await.unwrap().unwrap()["thread"]["id"], "a");
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 零完成时限不限制已响应请求的目标等待() {
        let 进程 = test_app_server(
            r#"[Console]::Out.WriteLine('{"method":"fixture/ready"}'); $a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Milliseconds 2500; [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"a","goal":{"threadId":"a","status":"blocked"}}}'); Start-Sleep -Seconds 60"#,
            r#"printf '%s\n' '{"method":"fixture/ready"}'; IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active"}}}'; sleep 2.5; printf '%s\n' '{"method":"thread/goal/updated","params":{"threadId":"a","goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } if 值["method"] == "fixture/ready" => break,
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        let mut 参数 = 参数("a", "op", Duration::ZERO);
        参数.请求超时 = Duration::from_secs(2);
        控制.开始(参数).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::结果 { 状态, .. } => {
                        assert_eq!(状态, "blocked");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 原始事件先于过滤后的轮次和清除结果() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Milliseconds 100; foreach($s in @('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}','{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}','{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"old","status":"completed"}}}','{"method":"turn/started","params":{"threadId":"a","turn":{"id":"new"}}}','{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}','{"method":"thread/goal/cleared","params":{"threadId":"a"}}')) {[Console]::Out.WriteLine($s)}; Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active"}}}'; sleep 0.1; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"old","status":"completed"}}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"new"}}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}' '{"method":"thread/goal/cleared","params":{"threadId":"a"}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(参数("a", "op", Duration::from_secs(5)))
            .await
            .unwrap();
        let mut 原始 = Vec::new();
        let mut 回调 = Vec::new();
        let mut 清除已见 = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(消息),
                        ..
                    } => {
                        if 消息["method"] == "turn/started" {
                            原始.push(消息["params"]["turn"]["id"].as_str().unwrap().to_owned());
                        }
                        if 消息["method"] == "thread/goal/cleared" {
                            清除已见 = true;
                        }
                    }
                    目标控制事件::轮次开始 { 操作, 轮次, .. } => {
                        assert_eq!(操作, "op");
                        assert_eq!(原始.last(), Some(&轮次));
                        回调.push(轮次);
                    }
                    目标控制事件::目标变化 {
                        已清除: true, ..
                    } => assert!(清除已见),
                    目标控制事件::结果 { 状态, 轮次, .. } => {
                        assert!(清除已见);
                        assert_eq!(状态, "cleared");
                        assert_eq!(轮次.as_deref(), Some("new"));
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(原始, ["old", "old", "new", "old"]);
        assert_eq!(回调, ["old", "new"]);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 原始握手移交后外部响应和审批与目标请求同序() {
        let 进程 = test_app_server(
            r#"$i=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"hello"}'); [Console]::Out.WriteLine('{"id":"early","method":"approve"}'); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.id -ne 'early' -or $r.result.ok -ne $true){exit 2}; [Console]::Out.WriteLine((@{id=$i.id;result=@{ready=$true}}|ConvertTo-Json -Compress)); $n=[Console]::In.ReadLine()|ConvertFrom-Json; if($n.method -ne 'initialized'){exit 3}; $o=[Console]::In.ReadLine()|ConvertFrom-Json; $g=[Console]::In.ReadLine()|ConvertFrom-Json; if($o.method -ne 'external' -or $g.method -ne 'thread/goal/get'){exit 4}; [Console]::Out.WriteLine('{"method":"before","params":{"threadId":"a"}}'); [Console]::Out.WriteLine((@{id=$o.id;result=@{external=$true}}|ConvertTo-Json -Compress)); [Console]::Out.WriteLine('{"id":"approval","method":"approve","params":{"threadId":"a"}}'); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.id -ne 'approval' -or $r.result.ok -ne $true){exit 5}; [Console]::Out.WriteLine((@{id=$g.id;result=@{goal=@{threadId='a';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r i; printf '%s\n' '{"method":"hello"}' '{"id":"early","method":"approve"}'; IFS= read -r r; case "$r" in *early*true*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":1,"result":{"ready":true}}'; IFS= read -r n; case "$n" in *initialized*) ;; *) exit 3 ;; esac; IFS= read -r o; IFS= read -r g; case "$o:$g" in *external*thread/goal/get*) ;; *) exit 4 ;; esac; printf '%s\n' '{"method":"before","params":{"threadId":"a"}}' '{"id":2,"result":{"external":true}}' '{"id":"approval","method":"approve","params":{"threadId":"a"}}'; IFS= read -r r; case "$r" in *approval*true*) ;; *) exit 5 ;; esac; printf '%s\n' '{"id":3,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 接收) = Codex连接::启动(进程);
        连接
            .发送原始(json!({"id":"init-id","method":"initialize","params":{}}))
            .await
            .unwrap();
        let (序号, 项) = 接收.recv带序号().await.unwrap();
        assert_eq!(序号, 1);
        assert!(matches!(项, AppServerEvent::Notification(v) if v["method"] == "hello"));
        let (序号, 项) = 接收.recv带序号().await.unwrap();
        assert_eq!(序号, 2);
        assert!(matches!(项, AppServerEvent::ServerRequest(v) if v["id"] == "early"));
        连接
            .发送原始(json!({"id":"early","result":{"ok":true}}))
            .await
            .unwrap();
        let (序号, 项) = 接收.recv带序号().await.unwrap();
        assert_eq!(序号, 3);
        assert!(
            matches!(项, AppServerEvent::Response(v) if v == json!({"id":"init-id","result":{"ready":true}}))
        );
        连接
            .发送原始(json!({"method":"initialized"}))
            .await
            .unwrap();
        连接
            .发送原始(json!({"id":1,"method":"external","params":{}}))
            .await
            .unwrap();
        let (控制, mut 事件) = 目标控制器::启动于水位(连接.clone(), 接收, 序号);
        let mut 启动参数 = 参数("a", "op", Duration::from_secs(10));
        启动参数.动作 = 目标操作::获取;
        控制.开始(启动参数).await.unwrap();
        let mut 最近序号 = 3;
        let mut 审批次数 = 0;
        let mut 外部响应 = false;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::上游 { 序号, 事件, .. } => {
                        assert_eq!(序号, 最近序号 + 1);
                        最近序号 = 序号;
                        if let AppServerEvent::Response(值) = 事件 {
                            assert_eq!(值, json!({"id":1,"result":{"external":true}}));
                            assert!(!外部响应);
                            外部响应 = true;
                        }
                    }
                    目标控制事件::服务端请求 {
                        序号,
                        操作,
                        线程,
                        请求,
                    } => {
                        assert_eq!(序号, 最近序号 + 1);
                        最近序号 = 序号;
                        assert_eq!(操作.as_deref(), Some("op"));
                        assert_eq!(线程.as_deref(), Some("a"));
                        assert_eq!(请求["id"], "approval");
                        审批次数 += 1;
                        连接
                            .发送原始(json!({"id":"approval","result":{"ok":true}}))
                            .await
                            .unwrap();
                    }
                    目标控制事件::结果 { 操作, 状态, .. } => {
                        assert_eq!(操作, "op");
                        assert_eq!(状态, "blocked");
                        assert!(外部响应);
                        assert_eq!(审批次数, 1);
                        assert_eq!(最近序号, 6);
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 握手事件消费后从原水位移交并继续处理积压() {
        let 进程 = test_app_server(
            r#"$p=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"handshake-notice","params":{}}'); [Console]::Out.WriteLine('{"id":"handshake-approval","method":"approval","params":{}}'); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.id -ne 'handshake-approval' -or $r.result.ok -ne $true){exit 2}; [Console]::Out.WriteLine('{"method":"handoff-backlog","params":{}}'); [Console]::Out.WriteLine((@{id=$p.id;result=@{}}|ConvertTo-Json -Compress)); $a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r p; printf '%s\n' '{"method":"handshake-notice","params":{}}' '{"id":"handshake-approval","method":"approval","params":{}}'; IFS= read -r r; case "$r" in *'"handshake-approval"'*'"ok":true'*|*'"ok":true'*'"handshake-approval"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"handoff-backlog","params":{}}' '{"id":1,"result":{}}'; IFS= read -r a; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 上游) = Codex连接::启动(进程);
        let 请求连接 = 连接.clone();
        let 握手 = tokio::spawn(async move {
            请求连接.请求带事件水位("handshake", json!({})).await
        });
        let (序号, 通知) = 上游.recv带序号().await.unwrap();
        assert_eq!(序号, 1);
        assert!(
            matches!(通知, AppServerEvent::Notification(值) if 值["method"] == "handshake-notice")
        );
        let (序号, 审批) = 上游.recv带序号().await.unwrap();
        assert_eq!(序号, 2);
        assert!(
            matches!(审批, AppServerEvent::ServerRequest(值) if 值["id"] == "handshake-approval")
        );
        连接
            .回复服务端(json!("handshake-approval"), json!({"ok":true}))
            .await
            .unwrap();
        let 响应 = 握手.await.unwrap().unwrap();
        assert_eq!(响应.事件水位, 3);
        let (控制, mut 事件) = 目标控制器::启动于水位(连接, 上游, 2);
        控制
            .开始(参数("a", "op", Duration::from_secs(5)))
            .await
            .unwrap();
        let mut 已见积压 = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::上游 {
                        序号: 3,
                        事件: AppServerEvent::Notification(值),
                        ..
                    } if 值["method"] == "handoff-backlog" => 已见积压 = true,
                    目标控制事件::结果 { 状态, .. } => {
                        assert!(已见积压);
                        assert_eq!(状态, "blocked");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[test]
    fn 水位之后的通知不会被较旧快照覆盖() {
        let mut 投影 = 目标投影::新建("a".into());
        投影.处理通知(&json!({"method":"thread/goal/updated","params":{"threadId":"a","goal":{"threadId":"a","status":"active"}}})).unwrap();
        assert!(
            !应用有序快照(&mut 投影, 3, 2, json!({"threadId":"a","status":"blocked"})).unwrap()
        );
        assert_eq!(投影.目标状态(), Some("active"));
        assert!(应用有序快照(&mut 投影, 3, 3, json!({"threadId":"a","status":"blocked"})).unwrap());
        assert_eq!(投影.目标状态(), Some("blocked"));
    }

    #[test]
    fn 水位之后的用量和消息不阻止首次目标快照() {
        for 方法 in [
            "thread/tokenUsage/updated",
            "item/completed",
            "item/agentMessage/delta",
        ] {
            let mut 投影 = 目标投影::新建("a".into());
            let 消息 = json!({"method":方法,"params":{"threadId":"a"}});
            let mut 最近相关通知 = 0;
            投影.处理通知(&消息).unwrap();
            更新快照水位(&mut 最近相关通知, &消息, 2);
            assert!(
                应用有序快照(
                    &mut 投影,
                    最近相关通知,
                    1,
                    json!({"threadId":"a","status":"blocked"})
                )
                .unwrap()
            );
            assert_eq!(投影.目标状态(), Some("blocked"));
        }
        for 方法 in [
            "thread/goal/updated",
            "thread/goal/cleared",
            "turn/started",
            "turn/completed",
        ] {
            assert!(影响快照(&json!({"method":方法})));
        }
    }

    #[tokio::test]
    async fn 轮次更新丢弃旧快照后只允许一次官方只读回读() {
        let mut 投影 = 目标投影::新建("a".into());
        let 轮次 = json!({"method":"turn/started","params":{"threadId":"a","turn":{"id":"t","status":"inProgress"}}});
        let mut 水位 = 0;
        投影.处理通知(&轮次).unwrap();
        更新快照水位(&mut 水位, &轮次, 2);
        assert!(
            !应用有序快照(
                &mut 投影,
                水位,
                1,
                json!({"threadId":"a","status":"blocked"})
            )
            .unwrap()
        );
        assert!(投影.当前目标().is_none());
        let mut 次数 = 0;
        assert!(允许补充回读(&mut 次数));
        assert!(!允许补充回读(&mut 次数));
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; if($a.method -ne 'thread/goal/get' -or $a.params.threadId -ne 'a'){exit 2}; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *'thread/goal/get'*'"threadId":"a"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let (发送, mut 接收) = mpsc::channel(1);
        派发请求(
            连接.clone(),
            发送,
            "a".into(),
            1,
            Duration::from_secs(5),
            "thread/goal/get",
            json!({"threadId":"a"}),
        );
        let 响应 = tokio::time::timeout(Duration::from_secs(5), 接收.recv())
            .await
            .unwrap()
            .unwrap();
        let 目标 = 响应.结果.unwrap()["goal"].clone();
        assert_eq!(目标["status"], "blocked");
        assert!(应用有序快照(&mut 投影, 水位, 水位, 目标).unwrap());
        assert_eq!(投影.目标状态(), Some("blocked"));
        assert!(matches!(连接.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 启动前积压和审批先于响应水位被处理() {
        let 进程 = test_app_server(
            r#"$p=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"backlog","params":{}}'); [Console]::Out.WriteLine((@{id=$p.id;result=@{}}|ConvertTo-Json -Compress)); $a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"a","turnId":"turn-a","goal":{"threadId":"a","status":"active"}}}'); [Console]::Out.WriteLine('{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"a"}}'); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.id -ne 'approval' -or $r.result.decision -ne 'accept'){exit 2}; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r p; printf '%s\n' '{"method":"backlog","params":{}}' '{"id":1,"result":{}}'; IFS= read -r a; printf '%s\n' '{"method":"thread/goal/updated","params":{"threadId":"a","turnId":"turn-a","goal":{"threadId":"a","status":"active"}}}' '{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"a"}}'; IFS= read -r r; case "$r" in *'"approval"'*'"accept"'*|*'"accept"'*'"approval"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        连接.请求("prepare", json!({})).await.unwrap();
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(参数("a", "op", Duration::from_secs(10)))
            .await
            .unwrap();
        let mut 已见积压 = false;
        let mut 已见审批 = false;
        let mut 通知来源 = false;
        let mut 快照来源 = false;
        let mut 最近序号 = 0;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::上游 {
                        序号,
                        事件: AppServerEvent::Notification(消息),
                        ..
                    } => {
                        assert_eq!(序号, 最近序号 + 1);
                        最近序号 = 序号;
                        if 消息["method"] == "backlog" {
                            已见积压 = true;
                        }
                    }
                    目标控制事件::目标变化 { 来源, 轮次, .. } => match 来源 {
                        目标更新来源::通知 => {
                            assert_eq!(轮次.as_deref(), Some("turn-a"));
                            通知来源 = true;
                        }
                        目标更新来源::快照 => {
                            assert_eq!(轮次, None);
                            快照来源 = true;
                        }
                    },
                    目标控制事件::服务端请求 { 序号, 请求, .. } => {
                        assert_eq!(序号, 最近序号 + 1);
                        最近序号 = 序号;
                        assert!(已见积压);
                        控制
                            .回复服务端(请求["id"].clone(), json!({"decision":"accept"}))
                            .await
                            .unwrap();
                        已见审批 = true;
                    }
                    目标控制事件::结果 { 状态, .. } => {
                        assert!(已见审批 && 通知来源 && 快照来源);
                        assert_eq!(状态, "blocked");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 获取缺失目标返回稳定代码() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=$null}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -ne 'thread/goal/set'){exit 2}; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='a';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":null}}'; IFS= read -r b; case "$b" in *thread/goal/set*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 获取参数 = 参数("a", "op", Duration::from_secs(5));
        获取参数.动作 = 目标操作::获取;
        控制.开始(获取参数).await.unwrap();
        let 代码 = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(目标控制事件::失败 { 代码, .. }) = 事件.recv().await {
                    break 代码;
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(代码.as_str(), "CODEX_THREAD_GOAL_MISSING");
        控制
            .开始(参数("a", "set-after-null", Duration::from_secs(5)))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::结果 { 操作, 状态, .. } => {
                        assert_eq!(操作, "set-after-null");
                        assert_eq!(状态, "blocked");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 恢复查询明确缺失后允许同线程显式设置() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=$null}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -ne 'thread/goal/set'){exit 2}; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='a';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":null}}'; IFS= read -r b; case "$b" in *thread/goal/set*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 恢复 = 参数("a", "resume", Duration::from_secs(5));
        恢复.动作 = 目标操作::恢复跟踪;
        控制.开始(恢复).await.unwrap();
        assert!(matches!(
            控制
                .恢复请求(
                    "a".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(5)
                )
                .await,
            Err(恢复请求错误::目标缺失)
        ));
        控制
            .开始(参数("a", "set-after-resume-null", Duration::from_secs(5)))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::结果 { 操作, 状态, .. } => {
                        assert_eq!(操作, "set-after-resume-null");
                        assert_eq!(状态, "blocked");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 远端错误也等待此前通知被处理() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"before-error","params":{"threadId":"a"}}'); [Console]::Out.WriteLine((@{id=$a.id;error=@{code=-32000;message='test-secret-token'}}|ConvertTo-Json -Compress)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"method":"before-error","params":{"threadId":"a"}}' '{"id":1,"error":{"code":-32000,"message":"test-secret-token"}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(参数("a", "op", Duration::from_secs(10)))
            .await
            .unwrap();
        let mut 已见通知 = false;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(消息),
                        ..
                    } if 消息["method"] == "before-error" => 已见通知 = true,
                    目标控制事件::失败 {
                        操作, 代码, 原因,
                    ..
                    } => {
                        assert_eq!(代码, 目标失败代码::失败);
                        assert!(已见通知);
                        assert_eq!(操作, "op");
                        assert_eq!(原因, "上游拒绝请求");
                        assert!(!原因.contains("test-secret-token"));
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    #[ignore = "需要指定官方 Codex 与隔离测试目录"]
    async fn 官方进程两个新线程的事件进入同一控制器() {
        use crate::codex::app_server::AppServerProcess;
        let 程序 = std::env::var_os("TWINNY_TEST_CODEX").unwrap();
        let 目录 = std::env::var_os("TWINNY_TEST_HOME").unwrap();
        let mut 进程 = AppServerProcess::spawn(
            &程序,
            std::env::temp_dir(),
            Some(std::path::Path::new(&目录)),
        )
        .await
        .unwrap();
        进程.initialize(99, json!({"clientInfo":{"name":"twinny-controller-test","version":"0.1.0"},"capabilities":{"experimentalApi":true}})).await.unwrap();
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        let 一 = 连接.请求("thread/start", json!({"cwd":std::env::temp_dir()}));
        let 二 = 连接.请求("thread/start", json!({"cwd":std::env::temp_dir()}));
        let (一, 二) = tokio::join!(一, 二);
        let 一 = 一.unwrap()["thread"]["id"].as_str().unwrap().to_owned();
        let 二 = 二.unwrap()["thread"]["id"].as_str().unwrap().to_owned();
        assert_ne!(一, 二);
        let mut 已见 = std::collections::HashSet::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while 已见.len() < 2 {
                if let Some(目标控制事件::上游 {
                    事件: AppServerEvent::Notification(消息),
                    ..
                }) = 事件.recv().await
                    && 消息["method"] == "thread/started"
                    && let Some(线程) = 消息.pointer("/params/thread/id").and_then(Value::as_str)
                    && (线程 == 一 || 线程 == 二)
                {
                    已见.insert(线程.to_owned());
                }
            }
        })
        .await
        .unwrap();
        for (线程, 操作) in [(一, "one"), (二, "two")] {
            let mut 参数 = 参数(&线程, 操作, Duration::from_secs(10));
            参数.动作 = 目标操作::获取;
            控制.开始(参数).await.unwrap();
        }
        let mut 失败 = std::collections::HashSet::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while 失败.len() < 2 {
                if let Some(目标控制事件::失败 { 操作, 原因, .. }) = 事件.recv().await
                {
                    assert!(原因.contains("Goal"));
                    失败.insert(操作);
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    fn 参数(线程: &str, 操作: &str, 超时: Duration) -> 目标启动参数 {
        目标启动参数 {
            操作: 操作.into(),
            线程: 线程.into(),
            动作: 目标操作::设置 {
                objective: "test".into(),
            },
            请求超时: Duration::from_secs(5),
            完成超时: 超时,
        }
    }

    #[tokio::test]
    async fn 连接响应可以先于已在上游发送的通知被消费() {
        let 进程 = test_app_server(
            r#"$请求=[Console]::In.ReadLine()|ConvertFrom-Json; for($i=0;$i -lt 32;$i++){ [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"a","goal":{"threadId":"a","status":"active"}}}') }; [Console]::Out.WriteLine((@{id=$请求.id;result=@{goal=@{threadId='a';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; i=0; while [ "$i" -lt 32 ]; do printf '%s\n' '{"method":"thread/goal/updated","params":{"threadId":"a","goal":{"threadId":"a","status":"active"}}}'; i=$((i+1)); done; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, mut 事件) = Codex连接::启动(进程);
        let 响应 = tokio::time::timeout(
            Duration::from_secs(10),
            连接.请求("thread/goal/get", json!({"threadId":"a"})),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(响应["goal"]["status"], "blocked");
        for _ in 0..32 {
            assert!(
                matches!(事件.recv().await, Some(AppServerEvent::Notification(消息)) if 消息["params"]["goal"]["status"] == "active")
            );
        }
        assert!(matches!(连接.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 事件预算覆盖通道并在批次超限时撤销整批() {
        for (字节额度, 数量额度) in [(700, 8), (4096, 2)] {
            let (发送, mut 接收) = mpsc::channel(1);
            let 字节 = Arc::new(Semaphore::new(字节额度));
            let 数量 = Arc::new(Semaphore::new(数量额度));
            let 队列 = 目标事件队列 {
                发送,
                待发送: Mutex::new(VecDeque::new()),
                字节: 字节.clone(),
                数量: 数量.clone(),
                批次起点: Mutex::new(None),
            };
            let 轮次 = || 目标控制事件::轮次开始 {
                操作: "op".into(),
                线程: "a".into(),
                轮次: "t".into(),
            };
            队列.try_send(轮次()).unwrap();
            let 首项 = 队列.取出().unwrap();
            队列.发送.try_send(首项).ok().unwrap();
            let 原字节 = 字节.available_permits();
            队列.开始批次();
            队列.try_send(轮次()).unwrap();
            assert!(
                队列
                    .try_send(目标控制事件::消息 {
                        操作: "op".into(),
                        线程: "a".into(),
                        标识: "id".into(),
                        内容: "x".repeat(1000),
                        阶段: None,
                    })
                    .is_err()
            );
            assert!(!队列.待发送(), "不可交付部分批次");
            assert_eq!(字节.available_permits(), 原字节);
            assert_eq!(数量.available_permits(), 数量额度 - 1);
            drop(接收.recv().await.unwrap());
            assert_eq!(字节.available_permits(), 字节额度);
            assert_eq!(数量.available_permits(), 数量额度);
        }
    }

    #[tokio::test]
    async fn 接收器空判断包含尚未送入通道的事件() {
        let (发送, 接收) = mpsc::channel(1);
        let 数量 = Arc::new(Semaphore::new(目标事件数量上限));
        let 队列 = 目标事件队列 {
            发送,
            待发送: Mutex::new(VecDeque::new()),
            字节: Arc::new(Semaphore::new(目标事件字节上限)),
            数量: 数量.clone(),
            批次起点: Mutex::new(None),
        };
        let mut 接收 = 目标事件接收器 { 接收, 数量 };
        for 轮次 in ["1", "2"] {
            队列
                .try_send(目标控制事件::轮次开始 {
                    操作: "op".into(),
                    线程: "a".into(),
                    轮次: 轮次.into(),
                })
                .unwrap();
        }
        队列.发送.try_send(队列.取出().unwrap()).ok().unwrap();
        assert!(接收.recv().await.is_some());
        assert!(!接收.is_empty());
        队列.发送.try_send(队列.取出().unwrap()).ok().unwrap();
        assert!(接收.recv().await.is_some());
        assert!(接收.is_empty());
    }

    #[tokio::test]
    async fn 上游事件超出字节预算时关闭控制器() {
        let 进程 = test_app_server(
            r#"$p='x'*4096; [Console]::Out.WriteLine(('{"method":"fixture/large","params":{"payload":"'+$p+'"}}')); Start-Sleep -Seconds 60"#,
            r#"p=$(printf '%04096d' 0); printf '{"method":"fixture/large","params":{"payload":"%s"}}\n' "$p"; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (_命令发送, 命令接收) = mpsc::channel(4);
        let (发送, mut 接收) = mpsc::channel(1);
        let 队列 = 目标事件队列 {
            发送,
            待发送: Mutex::new(VecDeque::new()),
            字节: Arc::new(Semaphore::new(1024)),
            数量: Arc::new(Semaphore::new(目标事件数量上限)),
            批次起点: Mutex::new(None),
        };
        let 任务 = tokio::spawn(运行(连接, 上游, 命令接收, 队列, None, (None, None), 0));
        assert!(
            tokio::time::timeout(Duration::from_secs(10), 接收.recv())
                .await
                .unwrap()
                .is_none()
        );
        tokio::time::timeout(Duration::from_secs(10), 任务)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn 持续停读有界关闭且仍可处理取消() {
        let 进程 = test_app_server(r#"Start-Sleep -Seconds 60"#, r#"exec sleep 60"#).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (命令发送, 命令接收) = mpsc::channel(4);
        let (发送, mut 接收) = mpsc::channel(1);
        let 队列 = 目标事件队列 {
            发送,
            待发送: Mutex::new(VecDeque::new()),
            字节: Arc::new(Semaphore::new(目标事件字节上限)),
            数量: Arc::new(Semaphore::new(目标事件数量上限)),
            批次起点: Mutex::new(None),
        };
        let 事件 = || 目标控制事件::轮次开始 {
            操作: "op".into(),
            线程: "a".into(),
            轮次: "t".into(),
        };
        队列.try_send(事件()).unwrap();
        队列.发送.try_send(队列.取出().unwrap()).ok().unwrap();
        队列.try_send(事件()).unwrap();
        let 任务 = tokio::spawn(运行(连接, 上游, 命令接收, 队列, None, (None, None), 0));
        let (回复, 等待) = oneshot::channel();
        命令发送.send(命令::停止("b".into(), 回复)).await.unwrap();
        assert!(
            !tokio::time::timeout(Duration::from_secs(2), 等待)
                .await
                .unwrap()
                .unwrap()
        );
        tokio::time::timeout(Duration::from_secs(12), 任务)
            .await
            .unwrap()
            .unwrap();
        assert!(接收.recv().await.is_some());
        assert!(接收.recv().await.is_none());
    }

    #[tokio::test]
    async fn 短满时原始与派生事件有序且另一线程可取消() {
        let 进程 = test_app_server(
            r#"$null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"id":"approval","method":"approve","params":{"threadId":"a"}}'); for($i=0;$i -lt 127;$i++){[Console]::Out.WriteLine('{"method":"fixture/fill"}')}; $null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"turn-a","status":"inProgress"}}}'); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.id -ne 'approval' -or $r.result.ok -ne $true){exit 2}; [Console]::Out.WriteLine('{"method":"fixture/approved"}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r start; printf '%s\n' '{"id":"approval","method":"approve","params":{"threadId":"a"}}'; i=0; while [ "$i" -lt 127 ]; do printf '%s\n' '{"method":"fixture/fill"}'; i=$((i+1)); done; IFS= read -r release; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"turn-a","status":"inProgress"}}}'; IFS= read -r reply; case "$reply" in *approval*true*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"fixture/approved"}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        for 线程 in ["a", "b"] {
            let mut 参数 = 参数(线程, 线程, Duration::ZERO);
            参数.动作 = 目标操作::恢复跟踪;
            控制.开始(参数).await.unwrap();
        }
        连接
            .发送原始(json!({"method":"fixture/fill"}))
            .await
            .unwrap();
        let 审批 = tokio::time::timeout(Duration::from_secs(5), 事件.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(审批, 目标控制事件::服务端请求 { 请求, .. } if 请求["id"] == "approval"));
        tokio::time::timeout(Duration::from_secs(10), async {
            while 事件.接收.len() != 127 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("没有达到受控队列容量");
        连接
            .发送原始(json!({"method":"fixture/release"}))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while 事件.接收.len() != 128 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("未收到原始轮次通知");
        tokio::time::sleep(Duration::from_millis(50)).await;
        tokio::time::timeout(
            Duration::from_secs(2),
            控制.回复服务端(json!("approval"), json!({"ok":true})),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            tokio::time::timeout(Duration::from_secs(2), 控制.结束跟踪("b".into()))
                .await
                .unwrap()
                .expect("控制器短满时退出")
        );
        let mut 原始 = false;
        let mut 派生 = false;
        let mut 已审批 = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !派生 || !已审批 {
                match 事件.recv().await.expect("事件流短满时中断") {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } if 值["method"] == "turn/started" => 原始 = true,
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } if 值["method"] == "fixture/approved" => {
                        assert!(派生);
                        已审批 = true;
                    }
                    目标控制事件::轮次开始 { 线程, 轮次, .. } => {
                        assert!(原始);
                        assert_eq!((线程.as_str(), 轮次.as_str()), ("a", "turn-a"));
                        派生 = true;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 单连接隔离两个线程并透传审批及真实协议形状的交错事件() {
        双线程交错(false).await;
        双线程交错(true).await;
    }

    async fn 双线程交错(先启动b: bool) {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; $b=[Console]::In.ReadLine()|ConvertFrom-Json; foreach($x in @($b,$a)) { $t=$x.params.threadId; [Console]::Out.WriteLine((@{id=$x.id;result=@{goal=@{threadId=$t;status='active'}}}|ConvertTo-Json -Compress -Depth 10)) }; $ready=[Console]::In.ReadLine()|ConvertFrom-Json; if($ready.method -ne 'fixture/ready'){exit 6}; foreach($x in @($a,$b)) { $t=$x.params.threadId; [Console]::Out.WriteLine((@{method='turn/started';params=@{threadId=$t;turn=@{id=('turn-'+$t);status='inProgress'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine((@{method='item/completed';params=@{threadId=$t;turnId=('turn-'+$t);item=@{type='agentMessage';id=('item-'+$t);text=('answer-'+$t);phase='final_answer'}}}|ConvertTo-Json -Compress -Depth 10)) }; $t=$a.params.threadId; [Console]::Out.WriteLine((@{id='approve-1';method='item/commandExecution/requestApproval';params=@{threadId=$t}}|ConvertTo-Json -Compress -Depth 10)); $reply=[Console]::In.ReadLine()|ConvertFrom-Json; if($reply.id -ne 'approve-1' -or $reply.result.decision -ne 'accept') {exit 2}; foreach($x in @($b,$a)) { $t=$x.params.threadId; [Console]::Out.WriteLine((@{method='thread/goal/updated';params=@{threadId=$t;turnId=('turn-'+$t);goal=@{threadId=$t;status='complete'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine((@{method='turn/completed';params=@{threadId=$t;turn=@{id=('turn-'+$t);status='completed';items=@()}}}|ConvertTo-Json -Compress -Depth 10)) }; Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; IFS= read -r b; aid=$(printf '%s' "$a" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p'); bid=$(printf '%s' "$b" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p'); case "$a:$b" in *'"threadId":"a"'*':'*'"threadId":"b"'*) at=a; bt=b ;; *'"threadId":"b"'*':'*'"threadId":"a"'*) at=b; bt=a ;; *) exit 3 ;; esac; test -n "$aid" && test -n "$bid" && test "$aid" != "$bid" || exit 4; printf '{"id":%s,"result":{"goal":{"threadId":"%s","status":"active"}}}\n' "$bid" "$bt" "$aid" "$at"; IFS= read -r ready; case "$ready" in *'"method":"fixture/ready"'*) ;; *) exit 6 ;; esac; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"turn-a","status":"inProgress"}}}' '{"method":"item/completed","params":{"threadId":"a","turnId":"turn-a","item":{"type":"agentMessage","id":"item-a","text":"answer-a","phase":"final_answer"}}}' '{"method":"turn/started","params":{"threadId":"b","turn":{"id":"turn-b","status":"inProgress"}}}' '{"method":"item/completed","params":{"threadId":"b","turnId":"turn-b","item":{"type":"agentMessage","id":"item-b","text":"answer-b","phase":"final_answer"}}}' '{"id":"approve-1","method":"item/commandExecution/requestApproval","params":{"threadId":"a"}}'; IFS= read -r reply; case "$reply" in *'"id":"approve-1"'*'"decision":"accept"'*|*'"decision":"accept"'*'"id":"approve-1"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"thread/goal/updated","params":{"threadId":"b","turnId":"turn-b","goal":{"threadId":"b","status":"complete"}}}' '{"method":"turn/completed","params":{"threadId":"b","turn":{"id":"turn-b","status":"completed","items":[]}}}' '{"method":"thread/goal/updated","params":{"threadId":"a","turnId":"turn-a","goal":{"threadId":"a","status":"complete"}}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"turn-a","status":"completed","items":[]}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        for 线程 in if 先启动b { ["b", "a"] } else { ["a", "b"] } {
            控制
                .开始(参数(线程, &format!("op-{线程}"), Duration::from_secs(10)))
                .await
                .unwrap();
        }
        assert!(
            控制
                .开始(参数("a", "duplicate", Duration::from_secs(10)))
                .await
                .is_err()
        );
        let mut 消息 = HashMap::new();
        let mut 结果 = HashMap::new();
        let mut 已审批 = false;
        let mut 已确认快照 = HashSet::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            while 结果.len() < 2 {
                match 事件.recv().await.expect("事件流提前结束") {
                    目标控制事件::目标变化 {
                        线程,
                        目标: Some(目标),
                        来源: 目标更新来源::快照,
                        ..
                    } => {
                        assert_eq!(目标["threadId"], 线程);
                        assert_eq!(目标["status"], "active");
                        assert!(已确认快照.insert(线程));
                        if 已确认快照.len() == 2 {
                            连接
                                .发送原始(json!({"method":"fixture/ready","params":{}}))
                                .await
                                .unwrap();
                        }
                    }
                    目标控制事件::消息 {
                        操作, 线程, 内容,
                    ..
                    } => {
                        消息.insert(线程, (操作, 内容));
                    }
                    目标控制事件::服务端请求 {
                        操作, 线程, 请求,
                    ..
                    } => {
                        let 线程 = 线程.unwrap();
                        assert_eq!(
                            操作.as_deref(),
                            Some(if 线程 == "a" { "op-a" } else { "op-b" })
                        );
                        控制
                            .回复服务端(请求["id"].clone(), json!({"decision":"accept"}))
                            .await
                            .unwrap();
                        已审批 = true;
                    }
                    目标控制事件::结果 {
                        操作,
                        线程,
                        状态,
                        轮次,
                        轮次状态,
                        文本,
                        ..
                    } => {
                        结果.insert(线程, (操作, 状态, 轮次, 轮次状态, 文本));
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(已审批);
        for 线程 in ["a", "b"] {
            assert_eq!(消息[线程], (format!("op-{线程}"), format!("answer-{线程}")));
            assert_eq!(
                结果[线程],
                (
                    format!("op-{线程}"),
                    "complete".into(),
                    Some(format!("turn-{线程}")),
                    Some("completed".into()),
                    format!("answer-{线程}")
                )
            );
        }
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 终态先于开始时控制器按原始通知和轮次顺序输出() {
        let 进程 = test_app_server(
            r#"$request=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$request.id;result=@{goal=@{threadId='a';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $ready=[Console]::In.ReadLine()|ConvertFrom-Json; if($ready.method -ne 'fixture/ready'){exit 2}; [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"new","status":"completed"}}}'); [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"a","turnId":"new","goal":{"threadId":"a","status":"complete"}}}'); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"new"}}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active"}}}'; IFS= read -r ready; case "$ready" in *fixture/ready*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"new","status":"completed"}}}' '{"method":"thread/goal/updated","params":{"threadId":"a","turnId":"new","goal":{"threadId":"a","status":"complete"}}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"new"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        控制
            .开始(参数("a", "op", Duration::from_secs(10)))
            .await
            .unwrap();
        let (mut 原始开始, mut 开始, mut 更新) = (false, false, false);
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    } => {
                        连接
                            .发送原始(json!({"method":"fixture/ready"}))
                            .await
                            .unwrap();
                    }
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } if 值["method"] == "turn/started" => 原始开始 = true,
                    目标控制事件::轮次开始 { 轮次, .. } => {
                        assert!(原始开始);
                        assert_eq!(轮次, "new");
                        开始 = true;
                    }
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::通知,
                        轮次,
                        ..
                    } => {
                        assert!(开始);
                        assert_eq!(轮次.as_deref(), Some("new"));
                        更新 = true;
                    }
                    目标控制事件::结果 {
                        状态,
                        轮次,
                        轮次状态,
                        ..
                    } => {
                        assert!(原始开始 && 开始 && 更新);
                        assert_eq!(状态, "complete");
                        assert_eq!(轮次.as_deref(), Some("new"));
                        assert_eq!(轮次状态.as_deref(), Some("completed"));
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 暂停轮次先完成后开始仍先发布有效轮次回调() {
        let 进程 = test_app_server(
            r#"$request=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$request.id;result=@{goal=@{threadId='a';status='paused'}}}|ConvertTo-Json -Compress -Depth 10)); $ready=[Console]::In.ReadLine()|ConvertFrom-Json; if($ready.method -ne 'fixture/ready'){exit 2}; [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"turn","status":"interrupted"}}}'); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"turn"}}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"paused"}}}'; IFS= read -r ready; case "$ready" in *fixture/ready*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"turn","status":"interrupted"}}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"turn"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        控制
            .开始(参数("a", "op", Duration::from_secs(10)))
            .await
            .unwrap();
        let mut 开始 = false;
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    } => 连接
                        .发送原始(json!({"method":"fixture/ready"}))
                        .await
                        .unwrap(),
                    目标控制事件::轮次开始 { 轮次, .. } => {
                        assert_eq!(轮次, "turn");
                        开始 = true;
                    }
                    目标控制事件::结果 {
                        状态,
                        轮次,
                        轮次状态,
                        ..
                    } => {
                        assert!(开始);
                        assert_eq!(状态, "paused");
                        assert_eq!(轮次.as_deref(), Some("turn"));
                        assert_eq!(轮次状态.as_deref(), Some("interrupted"));
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 双线程第二个快照之前的轮次和消息不丢失() {
        let 进程 = test_app_server(
            r#"$first=[Console]::In.ReadLine()|ConvertFrom-Json; $second=[Console]::In.ReadLine()|ConvertFrom-Json; if($first.params.threadId -ne 'a' -or $second.params.threadId -ne 'b'){exit 2}; [Console]::Out.WriteLine((@{id=$first.id;result=@{goal=@{threadId='a';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"b","turn":{"id":"turn-b"}}}'); [Console]::Out.WriteLine('{"method":"item/completed","params":{"threadId":"b","turnId":"turn-b","item":{"id":"item-b","type":"agentMessage","text":"answer-b","phase":"final_answer"}}}'); [Console]::Out.WriteLine((@{id=$second.id;result=@{goal=@{threadId='b';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $readback=[Console]::In.ReadLine()|ConvertFrom-Json; if($readback.method -ne 'thread/goal/get' -or $readback.params.threadId -ne 'b'){exit 3}; [Console]::Out.WriteLine((@{id=$readback.id;result=@{goal=@{threadId='b';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r first; IFS= read -r second; case "$first:$second" in *'"threadId":"a"'*':'*'"threadId":"b"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active"}}}' '{"method":"turn/started","params":{"threadId":"b","turn":{"id":"turn-b"}}}' '{"method":"item/completed","params":{"threadId":"b","turnId":"turn-b","item":{"id":"item-b","type":"agentMessage","text":"answer-b","phase":"final_answer"}}}' '{"id":2,"result":{"goal":{"threadId":"b","status":"active"}}}'; IFS= read -r readback; case "$readback" in *thread/goal/get*'"threadId":"b"'*) ;; *) exit 3 ;; esac; printf '%s\n' '{"id":3,"result":{"goal":{"threadId":"b","status":"active"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        for 线程 in ["a", "b"] {
            控制
                .开始(参数(线程, &format!("op-{线程}"), Duration::from_secs(10)))
                .await
                .unwrap();
        }
        let (mut 开始, mut 消息, mut 快照a, mut 快照b) = (false, false, false, false);
        tokio::time::timeout(Duration::from_secs(10), async {
            while !(开始 && 消息 && 快照a && 快照b) {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::轮次开始 {
                        操作, 线程, 轮次
                    } => {
                        assert_eq!(
                            (操作.as_str(), 线程.as_str(), 轮次.as_str()),
                            ("op-b", "b", "turn-b")
                        );
                        assert!(!快照b);
                        开始 = true;
                    }
                    目标控制事件::消息 {
                        操作, 线程, 内容,
                    ..
                    } => {
                        assert_eq!(
                            (操作.as_str(), 线程.as_str(), 内容.as_str()),
                            ("op-b", "b", "answer-b")
                        );
                        assert!(!快照b);
                        消息 = true;
                    }
                    目标控制事件::目标变化 {
                        操作,
                        线程,
                        来源: 目标更新来源::快照,
                        ..
                    } => {
                        assert_eq!(操作, format!("op-{线程}"));
                        match 线程.as_str() {
                            "a" => 快照a = true,
                            "b" => 快照b = true,
                            _ => panic!("未知线程"),
                        }
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 超时只结束本地跟踪并允许其他线程继续() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId=$a.params.threadId;status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId=$b.params.threadId;status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active"}}}'; IFS= read -r b; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"b","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(参数("a", "op-a", Duration::from_millis(150)))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(目标控制事件::失败 {
                    操作, 代码, 原因,
                ..
                }) = 事件.recv().await
                {
                    assert_eq!(代码, 目标失败代码::超时);
                    assert_eq!(操作, "op-a");
                    assert!(原因.contains("超时"));
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(!控制.结束跟踪("a".into()).await.unwrap());
        控制
            .开始(参数("b", "op-b", Duration::from_secs(5)))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(目标控制事件::结果 { 操作, 状态, .. }) = 事件.recv().await
                {
                    assert_eq!(操作, "op-b");
                    assert_eq!(状态, "blocked");
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 请求超时后拒绝重试该线程但其他线程仍可运行() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; Start-Sleep -Milliseconds 600; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='complete'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='b';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; sleep 0.6; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"complete"}}}'; IFS= read -r b; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"b","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 首次 = 参数("a", "old", Duration::from_secs(5));
        首次.请求超时 = Duration::from_millis(200);
        控制.开始(首次).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(目标控制事件::失败 { 操作, 原因, .. }) = 事件.recv().await
                {
                    assert_eq!(操作, "old");
                    assert!(原因.contains("超时"));
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(
            控制
                .开始(参数("a", "retry", Duration::from_secs(5)))
                .await
                .is_err()
        );
        控制
            .开始(参数("b", "new", Duration::from_secs(5)))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("连接中断") {
                    目标控制事件::结果 { 操作, 状态, .. } => {
                        assert_eq!(操作, "new");
                        assert_eq!(状态, "blocked");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 上游断线时通知每个活动操作结果未知() {
        let 进程 = test_app_server(
            r#"$null=[Console]::In.ReadLine(); Start-Sleep -Milliseconds 300; exit 0"#,
            r#"IFS= read -r a; sleep 0.3; exit 0"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(参数("a", "op-a", Duration::from_secs(5)))
            .await
            .unwrap();
        控制
            .开始(参数("b", "op-b", Duration::from_secs(5)))
            .await
            .unwrap();
        let mut 失败操作 = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(事件) = 事件.recv().await {
                if let 目标控制事件::失败 { 操作, 代码, .. } = 事件 {
                    assert_eq!(代码, 目标失败代码::结果未知);
                    失败操作.push(操作);
                }
            }
        })
        .await
        .unwrap();
        失败操作.sort();
        assert_eq!(失败操作, ["op-a", "op-b"]);
    }

    #[tokio::test]
    async fn 不可重试的匹配轮次错误返回原始参数且不伪造完成() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; $b=[Console]::In.ReadLine()|ConvertFrom-Json; foreach($x in @($a,$b)) { [Console]::Out.WriteLine((@{id=$x.id;result=@{goal=@{threadId=$x.params.threadId;status='active'}}}|ConvertTo-Json -Compress -Depth 10)) }; [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"turn-a","status":"inProgress"}}}'); [Console]::Out.WriteLine('{"method":"error","params":{"threadId":"a","turnId":"other","willRetry":false,"error":{"message":"stale"}}}'); [Console]::Out.WriteLine('{"method":"error","params":{"threadId":"a","turnId":"turn-a","willRetry":true,"error":{"message":"retry"}}}'); [Console]::Out.WriteLine('{"method":"error","params":{"threadId":"a","turnId":"turn-a","willRetry":false,"error":{"message":"fatal","code":"example"}}}'); [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"b","goal":{"threadId":"b","status":"blocked"}}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; IFS= read -r b; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active"}}}' '{"id":2,"result":{"goal":{"threadId":"b","status":"active"}}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"turn-a","status":"inProgress"}}}' '{"method":"error","params":{"threadId":"a","turnId":"other","willRetry":false,"error":{"message":"stale"}}}' '{"method":"error","params":{"threadId":"a","turnId":"turn-a","willRetry":true,"error":{"message":"retry"}}}' '{"method":"error","params":{"threadId":"a","turnId":"turn-a","willRetry":false,"error":{"message":"fatal","code":"example"}}}' '{"method":"thread/goal/updated","params":{"threadId":"b","goal":{"threadId":"b","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(参数("a", "op-a", Duration::from_secs(5)))
            .await
            .unwrap();
        控制
            .开始(参数("b", "op-b", Duration::from_secs(5)))
            .await
            .unwrap();
        let mut 错误 = false;
        let mut 原始错误 = false;
        let mut 原始重试 = false;
        let mut 已重试 = false;
        let mut 原始阻塞 = false;
        let mut 完成 = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            while !错误 || !完成 {
                match 事件.recv().await.expect("连接中断") {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(消息),
                        ..
                    } => {
                        if 消息["method"] == "error"
                            && 消息["params"]["error"]["message"] == "retry"
                        {
                            原始重试 = true;
                        }
                        if 消息["method"] == "error"
                            && 消息["params"]["error"]["message"] == "fatal"
                        {
                            原始错误 = true;
                        }
                        if 消息["method"] == "thread/goal/updated"
                            && 消息["params"]["threadId"] == "b"
                        {
                            原始阻塞 = true;
                        }
                    }
                    目标控制事件::可重试错误 {
                        操作, 线程, 参数
                    } => {
                        assert!(原始重试);
                        assert!(!已重试);
                        assert_eq!((操作.as_str(), 线程.as_str()), ("op-a", "a"));
                        assert_eq!(参数["turnId"], "turn-a");
                        assert_eq!(参数["error"]["message"], "retry");
                        已重试 = true;
                    }
                    目标控制事件::上游错误 {
                        操作, 线程, 参数
                    } => {
                        assert!(原始错误 && 已重试);
                        assert_eq!((操作.as_str(), 线程.as_str()), ("op-a", "a"));
                        assert_eq!(参数["turnId"], "turn-a");
                        assert_eq!(参数["error"]["message"], "fatal");
                        assert_eq!(参数["error"]["code"], "example");
                        错误 = true;
                    }
                    目标控制事件::结果 { 操作, 状态, .. } => {
                        assert!(原始阻塞);
                        assert_eq!(操作, "op-b");
                        assert_eq!(状态, "blocked");
                        完成 = true;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(
            控制
                .开始(参数("a", "retry", Duration::from_secs(5)))
                .await
                .is_err()
        );
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }
}
