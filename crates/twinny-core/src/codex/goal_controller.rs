use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use serde_json::{Value, json};
use tokio::{
    sync::{mpsc, oneshot},
    time::Instant,
};

use super::{
    app_server::AppServerEvent,
    connection::{
        Codex事件接收器, Codex连接, 内部请求响应, 写入终结, 有序响应内容, 连接流项, 连接错误,
    },
    goal_projection::{目标事件路由, 目标投影, 目标投影错误},
    goal_resume::{校验可选目标, 核验替换目标},
    goal_resume_store::保存替换前目标,
    goal_short_turn::轮次证据,
};

/// WIP：尚未接入生产，恢复流程也尚未迁移。
/// 必须从连接启动起独占并按序消费事件，不得先使用无序号接收接口。
/// 调用方必须持续消费事件；消费停止或积压时关闭唯一连接。
pub enum 目标控制事件 {
    协调响应 {
        帧: Value,
    },
    轮次响应 {
        编号: String,
        结果: Result<Value, 恢复请求错误>,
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
    短轮次诊断 {
        操作: String,
        线程: String,
        最近轮次: Vec<轮次证据>,
    },
    恢复配置 {
        操作: String,
        线程: String,
        配置: Value,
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
        结果未知: bool,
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

enum 事件队列项 {
    事件 {
        事件: 目标控制事件,
        字节: usize,
    },
    屏障 {
        确认: oneshot::Sender<()>,
    },
}

const 事件积压字节上限: usize = 8 * 1024 * 1024;

struct 事件发送器 {
    发送: mpsc::Sender<事件队列项>,
    积压字节: Arc<AtomicUsize>,
}

impl 事件发送器 {
    fn 新建(发送: mpsc::Sender<事件队列项>) -> Self {
        Self {
            发送,
            积压字节: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn try_send(&self, 事件: 目标控制事件) -> Result<(), ()> {
        let 字节 = 事件.估计字节();
        if 字节 > 事件积压字节上限
            || self
                .积压字节
                .try_update(Ordering::AcqRel, Ordering::Acquire, |已用| {
                    已用
                        .checked_add(字节)
                        .filter(|总计| *总计 <= 事件积压字节上限)
                })
                .is_err()
        {
            return Err(());
        }
        if self.发送.try_send(事件队列项::事件 { 事件, 字节 }).is_err() {
            self.积压字节.fetch_sub(字节, Ordering::AcqRel);
            return Err(());
        }
        Ok(())
    }

    fn 屏障(&self, 确认: oneshot::Sender<()>) -> Result<(), ()> {
        self.发送
            .try_send(事件队列项::屏障 { 确认 })
            .map_err(|_| ())
    }

    async fn closed(&self) {
        self.发送.closed().await;
    }
}

/// 消费者必须处理完上一次返回的事件后才能再次调用 `recv`。
/// 屏障确认表示先前事件已由该消费者处理，不代表远端执行结束。
pub struct 目标事件接收器 {
    接收: mpsc::Receiver<事件队列项>,
    积压字节: Arc<AtomicUsize>,
}

impl 目标事件接收器 {
    fn 新建(接收: mpsc::Receiver<事件队列项>, 发送: &事件发送器) -> Self {
        Self {
            接收,
            积压字节: 发送.积压字节.clone(),
        }
    }

    pub async fn recv(&mut self) -> Option<目标控制事件> {
        loop {
            match self.接收.recv().await? {
                事件队列项::事件 { 事件, 字节 } => {
                    self.积压字节.fetch_sub(字节, Ordering::AcqRel);
                    return Some(事件);
                }
                事件队列项::屏障 { 确认 } => {
                    let _ = 确认.send(());
                }
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.接收.is_empty()
    }
}

impl 目标控制事件 {
    fn 估计字节(&self) -> usize {
        const 固定开销: usize = 64;
        match self {
            目标控制事件::协调响应 { 帧 } => 固定开销.saturating_add(值字节(帧)),
            目标控制事件::轮次响应 { 编号, 结果 } => 固定开销
                .saturating_add(编号.len())
                .saturating_add(match 结果 {
                    Ok(值) => 值字节(值),
                    Err(错误) => 错误.to_string().len(),
                }),
            目标控制事件::上游 { 事件, .. } => 固定开销.saturating_add(match 事件 {
                AppServerEvent::Notification(值)
                | AppServerEvent::ServerRequest(值)
                | AppServerEvent::Response(值)
                | AppServerEvent::Message(值) => 值字节(值),
                AppServerEvent::Stderr(文本) => 文本.len(),
                AppServerEvent::StdoutClosed
                | AppServerEvent::StderrClosed
                | AppServerEvent::Exited(_) => 0,
            }),
            目标控制事件::服务端请求 { 请求, .. } => {
                固定开销.saturating_add(值字节(请求))
            }
            目标控制事件::轮次开始 {
                操作, 线程, 轮次
            } => 固定开销
                .saturating_add(操作.len())
                .saturating_add(线程.len())
                .saturating_add(轮次.len()),
            目标控制事件::短轮次诊断 {
                操作,
                线程,
                最近轮次,
                ..
            } => 固定开销
                .saturating_add(操作.len())
                .saturating_add(线程.len())
                .saturating_add(最近轮次.iter().map(|项| 项.状态.len() + 32).sum()),
            目标控制事件::恢复配置 {
                操作, 线程, 配置
            } => 固定开销
                .saturating_add(操作.len())
                .saturating_add(线程.len())
                .saturating_add(值字节(配置)),
            目标控制事件::目标变化 {
                操作,
                线程,
                目标,
                轮次,
                ..
            } => 固定开销
                .saturating_add(操作.len())
                .saturating_add(线程.len())
                .saturating_add(目标.as_ref().map_or(0, 值字节))
                .saturating_add(轮次.as_ref().map_or(0, String::len)),
            目标控制事件::消息 {
                操作,
                线程,
                标识,
                内容,
                阶段,
            } => 固定开销
                .saturating_add(操作.len())
                .saturating_add(线程.len())
                .saturating_add(标识.len())
                .saturating_add(内容.len())
                .saturating_add(阶段.as_ref().map_or(0, String::len)),
            目标控制事件::结果 {
                操作,
                线程,
                状态,
                轮次,
                轮次状态,
                目标,
                文本,
            } => 固定开销
                .saturating_add(操作.len())
                .saturating_add(线程.len())
                .saturating_add(状态.len())
                .saturating_add(轮次.as_ref().map_or(0, String::len))
                .saturating_add(轮次状态.as_ref().map_or(0, String::len))
                .saturating_add(目标.as_ref().map_or(0, 值字节))
                .saturating_add(文本.len()),
            目标控制事件::失败 {
                操作, 线程, 原因,
            ..
            } => 固定开销
                .saturating_add(操作.len())
                .saturating_add(线程.len())
                .saturating_add(原因.len()),
            目标控制事件::可重试错误 {
                操作, 线程, 参数
            }
            | 目标控制事件::上游错误 {
                操作, 线程, 参数
            } => 固定开销
                .saturating_add(操作.len())
                .saturating_add(线程.len())
                .saturating_add(值字节(参数)),
        }
    }
}

fn 值字节(值: &Value) -> usize {
    serde_json::to_vec(值).map_or(事件积压字节上限.saturating_add(1), |值| 值.len())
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
    /// 建立投影但暂不派发 Goal 请求。
    准备,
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

/// 线程准备参数由调用方提供，所有请求由控制器按同一代次执行。
pub struct 目标准备参数 {
    pub 启动: 目标启动参数,
    pub 恢复参数: Value,
    pub 设置参数: Value,
    pub 模型: String,
    pub 供应商: String,
    pub 强度: Option<String>,
    pub 复用已加载: bool,
}

struct 准备守卫 {
    控制: 目标控制器,
    运行时: tokio::runtime::Handle,
    操作: String,
    线程: String,
    代次: u64,
    已派发: bool,
}

impl Drop for 准备守卫 {
    fn drop(&mut self) {
        if !self.已派发 {
            let 控制 = self.控制.clone();
            let 操作 = self.操作.clone();
            let 线程 = self.线程.clone();
            let 代次 = self.代次;
            self.运行时.spawn(async move {
                let _ = 控制.恢复租约失权绑定(操作, 线程, 代次).await;
            });
        }
    }
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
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

pub struct 目标身份 {
    pub 操作: String,
    pub 线程: String,
    pub 代次: u64,
}

enum 命令 {
    独立读取 {
        线程: String,
        守卫: super::goal_unknown_store::RunningGuard,
        方法: String,
        参数: Value,
        超时: Duration,
        需要交付屏障: bool,
        窗口: 独立窗口,
        窗口基线: Option<u64>,
        回复: oneshot::Sender<
            Result<(Value, super::goal_unknown_store::RunningGuard, u64), 恢复请求错误>,
        >,
    },
    关闭独立窗口(String, oneshot::Sender<()>),
    订阅暂停就绪(
        目标身份,
        oneshot::Sender<Result<tokio::sync::watch::Receiver<bool>, 恢复请求错误>>,
    ),
    #[cfg(test)]
    测试设定截止(String, oneshot::Sender<()>),
    协调响应(Value, oneshot::Sender<Result<(), String>>),
    启动(目标启动参数, oneshot::Sender<Result<u64, String>>),
    轮次请求 {
        操作: String,
        线程: String,
        代次: u64,
        轮次: String,
        方法: String,
        参数: Value,
        超时: Duration,
        屏障: oneshot::Sender<()>,
        回复: oneshot::Sender<Result<Value, 恢复请求错误>>,
        事件编号: Option<String>,
    },
    派发目标(
        String,
        String,
        u64,
        目标操作,
        Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
        oneshot::Sender<Result<(), String>>,
    ),
    预留状态写入(
        String,
        String,
        u64,
        oneshot::Sender<Result<状态写入许可, String>>,
    ),
    恢复本地绑定 {
        操作: String,
        线程: String,
        代次: u64,
        就绪: bool,
        检查: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        屏障: oneshot::Sender<()>,
        回复: oneshot::Sender<Result<(), String>>,
    },
    恢复请求 {
        线程: String,
        绑定: Option<(String, u64)>,
        准备: bool,
        运行暂停: bool,
        运行更新: bool,
        运行清除: bool,
        租约检查: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
        屏障: Option<oneshot::Sender<()>>,
        方法: String,
        参数: Value,
        超时: Duration,
        回复: oneshot::Sender<Result<Value, 恢复请求错误>>,
    },
    新激活周期(String, oneshot::Sender<Result<(), String>>),
    恢复就绪(String, oneshot::Sender<Result<(), String>>),
    租约失权(String, oneshot::Sender<bool>),
    租约失权绑定(String, String, u64, oneshot::Sender<bool>),
    停止(String, oneshot::Sender<bool>),
    关闭(oneshot::Sender<Result<(), 连接错误>>),
}

/// 许可直到实际状态写入结束才释放，防止同一线程的新代次越过旧写入。
pub(crate) struct 状态写入许可 {
    线程: String,
    写入中: std::sync::Arc<std::sync::Mutex<HashSet<String>>>,
}

impl Drop for 状态写入许可 {
    fn drop(&mut self) {
        if let Ok(mut 写入中) = self.写入中.lock() {
            写入中.remove(&self.线程);
        }
    }
}

struct 运行中 {
    暂停就绪: tokio::sync::watch::Sender<bool>,
    租约检查: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
    操作: String,
    代次: u64,
    截止: Option<Instant>,
    已响应: bool,
    最近快照相关通知序号: u64,
    最近目标通知序号: u64,
    请求超时: Duration,
    补充回读次数: u8,
    恢复准备中: bool,
    待派发: bool,
    完成超时: Duration,
    恢复请求中: bool,
    清除请求中: bool,
    恢复回复: Option<oneshot::Sender<Result<Value, 恢复请求错误>>>,
    恢复屏障: Option<oneshot::Sender<()>>,
    恢复取消: Option<tokio::sync::watch::Sender<bool>>,
    请求取消: Option<tokio::sync::watch::Sender<bool>>,
    激活周期已开始: bool,
    激活写入已发: bool,
}

struct 恢复响应 {
    线程: String,
    代次: u64,
    方法: String,
    自动激活: bool,
    结果: Result<Value, 恢复请求错误>,
    结果未知: bool,
    事件水位: u64,
}

struct 请求结果 {
    线程: String,
    代次: u64,
    结果: Result<Value, (目标失败代码, String)>,
    方法: &'static str,
    结果未知: bool,
    事件水位: u64,
}

struct 轮次待回复 {
    线程: String,
    操作: String,
    代次: u64,
    截止: Instant,
    请求: 内部请求响应,
    写入: Option<Result<写入终结, 连接错误>>,
    屏障: oneshot::Sender<()>,
    回复: oneshot::Sender<Result<Value, 恢复请求错误>>,
    事件编号: Option<String>,
}

struct 待应用轮次响应 {
    序号: u64,
    标识: u64,
    响应: 有序响应内容,
    确认: oneshot::Sender<bool>,
}

struct 独立读取响应 {
    线程: String,
    水位: u64,
    截止: Instant,
    需要交付屏障: bool,
    窗口: 独立窗口,
    窗口基线: Option<u64>,
    结果: Result<Value, 恢复请求错误>,
    守卫: super::goal_unknown_store::RunningGuard,
    回复: oneshot::Sender<
        Result<(Value, super::goal_unknown_store::RunningGuard, u64), 恢复请求错误>,
    >,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum 独立窗口 {
    不保留,
    开始,
    继续,
}

struct 独立读取任务 {
    线程: String,
    守卫: super::goal_unknown_store::RunningGuard,
    方法: String,
    参数: Value,
    超时: Duration,
    需要交付屏障: bool,
    窗口: 独立窗口,
    窗口基线: Option<u64>,
    回复: oneshot::Sender<
        Result<(Value, super::goal_unknown_store::RunningGuard, u64), 恢复请求错误>,
    >,
}

struct 独立读取选项 {
    方法: String,
    参数: Value,
    超时: Duration,
    需要交付屏障: bool,
    窗口: 独立窗口,
    窗口基线: Option<u64>,
}

#[derive(Clone)]
pub struct 目标控制器 {
    命令: mpsc::Sender<命令>,
    连接: Codex连接,
}

impl 目标控制器 {
    /// 唯一事件消费者必须持续处理事件和审批；失败或取消保留未知结果标记。
    pub async fn 独立读取目标(
        &self,
        目录: &std::path::Path,
        线程: String,
        守卫: super::goal_unknown_store::RunningGuard,
        超时: Duration,
    ) -> Result<Value, 恢复请求错误> {
        if 守卫.lease_for(目录, &线程).is_none() || 守卫.check().is_err() {
            return Err(恢复请求错误::租约失权);
        }
        let (值, 守卫, _) = self
            .独立读取值(
                线程.clone(),
                守卫,
                独立读取选项 {
                    方法: "thread/goal/get".into(),
                    参数: json!({"threadId":线程}),
                    超时,
                    需要交付屏障: true,
                    窗口: 独立窗口::不保留,
                    窗口基线: None,
                },
            )
            .await?;
        if 值.get("goal") != Some(&Value::Null)
            && !值.get("goal").is_some_and(|目标| {
                目标["threadId"] == 线程
                    && 目标["status"].as_str().is_some_and(|状态| !状态.is_empty())
            })
        {
            return Err(恢复请求错误::结果未知);
        }
        守卫.resolve().map_err(|_| 恢复请求错误::租约失权)?;
        Ok(值)
    }

    /// 仅在持有既有运行租约时核对官方会话和 Goal；两项均确认后才解除未知标记。
    pub async fn 核对恢复状态(
        &self,
        目录: &std::path::Path,
        线程: String,
        守卫: super::goal_unknown_store::RunningGuard,
        超时: Duration,
    ) -> Result<(Value, super::goal_unknown_store::RunningGuard), 恢复请求错误> {
        if 守卫.lease_for(目录, &线程).is_none() || 守卫.check().is_err() {
            return Err(恢复请求错误::租约失权);
        }
        let 截止 = Instant::now()
            .checked_add(超时)
            .ok_or(恢复请求错误::不可用)?;
        let (线程快照, 守卫, 窗口基线) = self
            .独立读取值(
                线程.clone(),
                守卫,
                独立读取选项 {
                    方法: "thread/read".into(),
                    参数: json!({"threadId":线程.clone(),"includeTurns":true}),
                    超时,
                    需要交付屏障: false,
                    窗口: 独立窗口::开始,
                    窗口基线: None,
                },
            )
            .await?;
        if 线程快照.pointer("/thread/id").and_then(Value::as_str) != Some(&线程)
            || !matches!(
                线程快照
                    .pointer("/thread/status/type")
                    .and_then(Value::as_str),
                Some("idle" | "notLoaded")
            )
            || 线程快照
                .pointer("/thread/turns")
                .and_then(Value::as_array)
                .is_none_or(|轮次| {
                    轮次.iter().any(|轮次| {
                        !matches!(
                            轮次["status"].as_str(),
                            Some("completed" | "failed" | "interrupted")
                        )
                    })
                })
        {
            let _ = self.关闭独立窗口(线程.clone()).await;
            return Err(恢复请求错误::快照无效);
        }
        let 剩余 = match 截止
            .checked_duration_since(Instant::now())
            .filter(|剩余| !剩余.is_zero())
        {
            Some(剩余) => 剩余,
            None => {
                let _ = self.关闭独立窗口(线程.clone()).await;
                return Err(恢复请求错误::结果未知);
            }
        };
        let (目标快照, 守卫, _) = self
            .独立读取值(
                线程.clone(),
                守卫,
                独立读取选项 {
                    方法: "thread/goal/get".into(),
                    参数: json!({"threadId":线程.clone()}),
                    超时: 剩余,
                    需要交付屏障: false,
                    窗口: 独立窗口::继续,
                    窗口基线: Some(窗口基线),
                },
            )
            .await?;
        if 目标快照.pointer("/goal/threadId").and_then(Value::as_str) != Some(&线程)
            || 目标快照
                .pointer("/goal/status")
                .and_then(Value::as_str)
                .is_none_or(|状态| {
                    !matches!(
                        状态,
                        "active"
                            | "paused"
                            | "blocked"
                            | "usageLimited"
                            | "budgetLimited"
                            | "complete"
                    )
                })
        {
            return Err(恢复请求错误::快照无效);
        }
        let mut 核对 = 线程快照;
        核对["goal"] = 目标快照["goal"].clone();
        Ok((核对, 守卫))
    }

    async fn 独立读取值(
        &self,
        线程: String,
        守卫: super::goal_unknown_store::RunningGuard,
        选项: 独立读取选项,
    ) -> Result<(Value, super::goal_unknown_store::RunningGuard, u64), 恢复请求错误> {
        if 守卫.check().is_err() {
            return Err(恢复请求错误::租约失权);
        }
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::独立读取 {
                线程,
                守卫,
                方法: 选项.方法,
                参数: 选项.参数,
                超时: 选项.超时,
                需要交付屏障: 选项.需要交付屏障,
                窗口: 选项.窗口,
                窗口基线: 选项.窗口基线,
                回复: 发送,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    async fn 关闭独立窗口(&self, 线程: String) -> Result<(), 恢复请求错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::关闭独立窗口(线程, 发送))
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)
    }
    pub async fn 输出协调响应(&self, 帧: Value) -> Result<(), String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::协调响应(帧, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())?
    }
    fn 启动准备守卫(
        &self,
        参数: 目标启动参数,
    ) -> (
        oneshot::Receiver<Result<准备守卫, String>>,
        tokio::task::JoinHandle<()>,
    ) {
        let (发送, 接收) = oneshot::channel();
        let 控制 = self.clone();
        let 运行时 = tokio::runtime::Handle::current();
        let 任务 = 运行时.clone().spawn(async move {
            let 操作 = 参数.操作.clone();
            let 线程 = 参数.线程.clone();
            let 结果 = 控制.开始带代次(参数).await.map(|代次| 准备守卫 {
                控制,
                运行时,
                操作,
                线程,
                代次,
                已派发: false,
            });
            let _ = 发送.send(结果);
        });
        (接收, 任务)
    }

    /// 调用方必须持续消费事件及处理审批。取消准备会封存该代次的线程。
    pub async fn 准备并派发(&self, 参数: 目标准备参数) -> Result<u64, String> {
        self.准备并派发内(参数, None, None, None).await
    }

    /// 登记确认前不发起上游准备请求；调用方丢弃确认将封存已建立的跟踪。
    pub async fn 准备并派发已登记(
        &self,
        参数: 目标准备参数,
        登记: oneshot::Sender<(u64, oneshot::Sender<()>)>,
    ) -> Result<u64, String> {
        self.准备并派发内(参数, Some(登记), None, None).await
    }

    pub async fn 持租约准备并派发已登记(
        &self,
        参数: 目标准备参数,
        登记: oneshot::Sender<(u64, oneshot::Sender<()>)>,
        检查: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        归档根: PathBuf,
    ) -> Result<u64, String> {
        self.准备并派发内(参数, Some(登记), Some(检查), Some(归档根))
            .await
    }

    async fn 准备并派发内(
        &self,
        参数: 目标准备参数,
        登记: Option<oneshot::Sender<(u64, oneshot::Sender<()>)>>,
        租约检查: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
        归档根: Option<PathBuf>,
    ) -> Result<u64, String> {
        let 目标准备参数 {
            启动,
            恢复参数,
            设置参数,
            模型,
            供应商,
            强度,
            复用已加载,
        } = 参数;
        if 模型.is_empty()
            || 供应商.is_empty()
            || 恢复参数.get("threadId").and_then(Value::as_str) != Some(&启动.线程)
            || 恢复参数.get("model").and_then(Value::as_str) != Some(&模型)
            || 恢复参数.get("modelProvider").and_then(Value::as_str) != Some(&供应商)
            || 设置参数.get("threadId").and_then(Value::as_str) != Some(&启动.线程)
            || 设置参数
                .pointer("/collaborationMode/mode")
                .and_then(Value::as_str)
                != Some("default")
            || 设置参数
                .pointer("/collaborationMode/settings/model")
                .and_then(Value::as_str)
                != Some(&模型)
            || 设置参数
                .pointer("/collaborationMode/settings/reasoning_effort")
                .and_then(Value::as_str)
                != 强度.as_deref()
            || match &启动.动作 {
                目标操作::获取 => false,
                目标操作::设置 { objective } => {
                    objective.trim().is_empty() || objective.chars().count() > 4000
                }
                _ => true,
            }
        {
            return Err("无效的 Goal 准备参数".into());
        }
        let 操作 = 启动.操作.clone();
        let 线程 = 启动.线程.clone();
        let 超时 = 启动.请求超时;
        let 动作 = 启动.动作;
        let (确认, _任务) = self.启动准备守卫(目标启动参数 {
            操作: 操作.clone(),
            线程: 线程.clone(),
            动作: 目标操作::准备,
            请求超时: 超时,
            完成超时: 启动.完成超时,
        });
        let mut 守卫 = 确认.await.map_err(|_| "准备启动任务已关闭".to_owned())??;
        let 代次 = 守卫.代次;
        if let Some(登记) = 登记 {
            let (确认, 等待) = oneshot::channel();
            登记
                .send((代次, 确认))
                .map_err(|_| "Goal 登记接收方已关闭".to_owned())?;
            等待.await.map_err(|_| "Goal 登记未确认".to_owned())?;
        }
        if let (目标操作::设置 { .. }, Some(根), Some(检查)) = (&动作, 归档根, 租约检查.clone())
        {
            self.准备替换已存目标(&操作, &线程, 代次, 根, 超时, 检查)
                .await?;
        }
        let (方法, 请求参数) = if 复用已加载 {
            ("thread/read", json!({"threadId":线程,"includeTurns":false}))
        } else {
            ("thread/resume", 恢复参数.clone())
        };
        let (屏障, 确认) = oneshot::channel();
        let 响应 = self
            .准备请求持租约(
                目标身份 {
                    操作: 操作.clone(),
                    线程: 线程.clone(),
                    代次,
                },
                方法.into(),
                请求参数,
                超时,
                屏障,
                租约检查.clone(),
            )
            .await
            .map_err(|错误| 错误.to_string())?;
        确认.await.map_err(|_| "事件屏障已关闭".to_owned())?;
        let provider = if 复用已加载 {
            响应.pointer("/thread/modelProvider")
        } else {
            响应.get("modelProvider")
        };
        if 响应.pointer("/thread/id").and_then(Value::as_str) != Some(&线程)
            || provider.and_then(Value::as_str) != Some(&供应商)
            || (复用已加载
                && (响应.pointer("/thread/status/type").and_then(Value::as_str) != Some("idle")
                    || 响应.pointer("/thread/model").and_then(Value::as_str) != Some(&模型)
                    || 响应
                        .pointer("/thread/reasoningEffort")
                        .and_then(Value::as_str)
                        != 强度.as_deref()
                    || 恢复参数
                        .get("cwd")
                        .and_then(Value::as_str)
                        .filter(|cwd| !cwd.is_empty())
                        .is_none()
                    || 响应.pointer("/thread/cwd") != 恢复参数.get("cwd")))
        {
            return Err("恢复的线程或供应商不匹配".into());
        }
        if matches!(&动作, 目标操作::设置 { .. })
            && 租约检查.is_some()
            && 响应.pointer("/thread/status/type").and_then(Value::as_str) != Some("idle")
        {
            return Err("无法确认原线程空闲，未派发新目标".into());
        }
        let (屏障, 确认) = oneshot::channel();
        let 更新模型 = self
            .准备请求持租约(
                目标身份 {
                    操作: 操作.clone(),
                    线程: 线程.clone(),
                    代次,
                },
                "thread/settings/update".into(),
                json!({"threadId":线程,"model":模型,"effort":强度}),
                超时,
                屏障,
                租约检查.clone(),
            )
            .await;
        确认.await.map_err(|_| "事件屏障已关闭".to_owned())?;
        更新模型.map_err(|错误| 错误.to_string())?;
        let (屏障, 确认) = oneshot::channel();
        let 更新 = self
            .准备请求持租约(
                目标身份 {
                    操作: 操作.clone(),
                    线程: 线程.clone(),
                    代次,
                },
                "thread/settings/update".into(),
                设置参数,
                超时,
                屏障,
                租约检查.clone(),
            )
            .await;
        确认.await.map_err(|_| "事件屏障已关闭".to_owned())?;
        更新.map_err(|错误| 错误.to_string())?;
        if 租约检查.as_ref().is_some_and(|检查| !检查()) {
            return Err("运行租约已失权".into());
        }
        self.派发目标持租约(操作, 线程, 代次, 动作, 租约检查)
            .await?;
        守卫.已派发 = true;
        Ok(代次)
    }

    /// 历史线程加载后，官方引擎可能继续活动目标。先暂停并归档旧目标，再加载线程。
    async fn 准备替换已存目标(
        &self,
        操作: &str,
        线程: &str,
        代次: u64,
        根: PathBuf,
        超时: Duration,
        检查: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), String> {
        let 请求 = |方法: &str, 参数| {
            let 方法 = 方法.to_owned();
            let 检查 = 检查.clone();
            async move {
                let (屏障, 确认) = oneshot::channel();
                let 结果 = self
                    .准备请求持租约(
                        目标身份 {
                            操作: 操作.into(),
                            线程: 线程.into(),
                            代次,
                        },
                        方法,
                        参数,
                        超时,
                        屏障,
                        Some(检查),
                    )
                    .await;
                确认
                    .await
                    .map_err(|_| "目标预检事件屏障已关闭".to_owned())?;
                结果.map_err(|错误| 错误.to_string())
            }
        };
        let 快照 = 请求("thread/goal/get", json!({"threadId":线程})).await?;
        let Some(已有) = 校验可选目标(&快照, 线程).map_err(|错误| 错误.to_string())?
        else {
            return Ok(());
        };
        核验替换目标(已有).map_err(|错误| 错误.to_string())?;
        let 待保存 = if 已有["status"] == "active" {
            let 暂停响应 = 请求(
                "thread/goal/set",
                json!({"threadId":线程,"status":"paused","origin":"user"}),
            )
            .await?;
            let 已暂停 = 校验可选目标(&暂停响应, 线程)
                .map_err(|错误| 错误.to_string())?
                .ok_or("暂停后未找到原目标")?;
            核验替换目标(已暂停).map_err(|错误| 错误.to_string())?;
            if 已暂停["status"] != "paused"
                || 已暂停["objective"] != 已有["objective"]
                || 已暂停["createdAt"] != 已有["createdAt"]
                || ["tokensUsed", "timeUsedSeconds"]
                    .iter()
                    .any(|字段| 已暂停[*字段].as_u64() < 已有[*字段].as_u64())
            {
                return Err("无法确认原目标已安全暂停".into());
            }
            已暂停.clone()
        } else if matches!(
            已有["status"].as_str(),
            Some("paused" | "blocked" | "complete" | "usageLimited" | "budgetLimited")
        ) {
            已有.clone()
        } else {
            return Err("无法确认原目标状态，未派发新目标".into());
        };
        tokio::task::spawn_blocking(move || 保存替换前目标(&根, &待保存, || 检查()))
            .await
            .map_err(|_| "旧目标归档任务未完成".to_owned())?
            .map_err(|_| "无法归档原目标，未派发新目标".to_owned())
    }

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
        let (命令发送, 命令接收) = mpsc::channel(64);
        let (事件发送, 事件接收) = mpsc::channel(128);
        let 事件发送 = 事件发送器::新建(事件发送);
        let 事件接收 = 目标事件接收器::新建(事件接收, &事件发送);
        let 写入中 = std::sync::Arc::new(std::sync::Mutex::new(HashSet::new()));
        tokio::spawn(运行(
            连接.clone(),
            上游,
            命令接收,
            事件发送,
            已应用水位,
            写入中,
        ));
        (
            Self {
                命令: 命令发送,
                连接,
            },
            事件接收,
        )
    }

    /// 确认跟踪已建立；上游请求和最终结果通过事件异步返回。
    pub async fn 开始(&self, 参数: 目标启动参数) -> Result<(), String> {
        self.开始带代次(参数).await.map(|_| ())
    }

    pub async fn 开始带代次(&self, 参数: 目标启动参数) -> Result<u64, String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::启动(参数, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())?
    }

    /// Bind a turn operation to the tracked Goal and its actual current turn.
    /// The caller must drain events and wait for the returned event barrier.
    pub async fn 轮次请求绑定(
        &self,
        目标身份 {
            操作, 线程, 代次
        }: 目标身份,
        轮次: String,
        方法: String,
        参数: Value,
        超时: Duration,
        屏障: oneshot::Sender<()>,
    ) -> Result<Value, 恢复请求错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::轮次请求 {
                操作,
                线程,
                代次,
                轮次,
                方法,
                参数,
                超时,
                屏障,
                回复: 发送,
                事件编号: None,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    /// The response is delivered at its ordered position in the event stream.
    pub async fn 轮次请求有序(
        &self,
        编号: String,
        目标身份 {
            操作, 线程, 代次
        }: 目标身份,
        轮次: String,
        方法: String,
        参数: Value,
        超时: Duration,
    ) -> Result<(), 恢复请求错误> {
        let (屏障, _) = oneshot::channel();
        let (回复, 接收) = oneshot::channel();
        self.命令
            .send(命令::轮次请求 {
                操作,
                线程,
                代次,
                轮次,
                方法,
                参数,
                超时,
                屏障,
                回复,
                事件编号: Some(编号),
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map(|_| ()).map_err(|_| 恢复请求错误::已关闭)
    }

    pub async fn 派发目标(
        &self,
        操作: String,
        线程: String,
        代次: u64,
        动作: 目标操作,
    ) -> Result<(), String> {
        self.派发目标持租约(操作, 线程, 代次, 动作, None).await
    }

    async fn 派发目标持租约(
        &self,
        操作: String,
        线程: String,
        代次: u64,
        动作: 目标操作,
        租约检查: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<(), String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::派发目标(操作, 线程, 代次, 动作, 租约检查, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())?
    }

    pub(crate) async fn 预留状态写入(
        &self,
        操作: String,
        线程: String,
        代次: u64,
    ) -> Result<状态写入许可, String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::预留状态写入(操作, 线程, 代次, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())?
    }

    pub(crate) async fn 恢复本地绑定(
        &self,
        操作: String,
        线程: String,
        代次: u64,
        就绪: bool,
        检查: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        屏障: oneshot::Sender<()>,
    ) -> Result<(), String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::恢复本地绑定 {
                操作,
                线程,
                代次,
                就绪,
                检查,
                屏障,
                回复: 发送,
            })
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
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::恢复请求 {
                线程,
                绑定: None,
                准备: false,
                运行暂停: false,
                运行更新: false,
                运行清除: false,
                租约检查: None,
                屏障: None,
                方法,
                参数,
                超时,
                回复: 发送,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    pub async fn 恢复请求绑定(
        &self,
        目标身份 {
            操作, 线程, 代次
        }: 目标身份,
        方法: String,
        参数: Value,
        超时: Duration,
        租约检查: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        屏障: oneshot::Sender<()>,
    ) -> Result<Value, 恢复请求错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::恢复请求 {
                线程,
                绑定: Some((操作, 代次)),
                准备: false,
                运行暂停: false,
                运行更新: false,
                运行清除: false,
                租约检查: Some(租约检查),
                屏障: Some(屏障),
                方法,
                参数,
                超时,
                回复: 发送,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    /// 运行中的暂停请求绑定操作代次与租约，并按事件水位交付。
    pub async fn 运行暂停请求绑定(
        &self,
        目标身份 {
            操作, 线程, 代次
        }: 目标身份,
        方法: String,
        参数: Value,
        超时: Duration,
        租约检查: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        屏障: oneshot::Sender<()>,
    ) -> Result<Value, 恢复请求错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::恢复请求 {
                线程,
                绑定: Some((操作, 代次)),
                准备: false,
                运行暂停: true,
                运行更新: false,
                运行清除: false,
                租约检查: Some(租约检查),
                屏障: Some(屏障),
                方法,
                参数,
                超时,
                回复: 发送,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    /// 更新正在跟踪的 Goal，绑定操作代次、租约和事件消费屏障。
    pub async fn 运行目标更新绑定(
        &self,
        目标身份 {
            操作, 线程, 代次
        }: 目标身份,
        objective: String,
        超时: Duration,
        租约检查: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        屏障: oneshot::Sender<()>,
    ) -> Result<Value, 恢复请求错误> {
        let (发送, 接收) = oneshot::channel();
        let 参数 = json!({"threadId":线程,"objective":objective,"origin":"user"});
        self.命令
            .send(命令::恢复请求 {
                线程,
                绑定: Some((操作, 代次)),
                准备: false,
                运行暂停: false,
                运行更新: true,
                运行清除: false,
                租约检查: Some(租约检查),
                屏障: Some(屏障),
                方法: "thread/goal/set".into(),
                参数,
                超时,
                回复: 发送,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    /// 清除正在跟踪的 Goal，绑定操作代次、租约和事件消费屏障。
    pub async fn 运行清除请求绑定(
        &self,
        目标身份 {
            操作, 线程, 代次
        }: 目标身份,
        超时: Duration,
        租约检查: std::sync::Arc<dyn Fn() -> bool + Send + Sync>,
        屏障: oneshot::Sender<()>,
    ) -> Result<Value, 恢复请求错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::恢复请求 {
                线程: 线程.clone(),
                绑定: Some((操作, 代次)),
                准备: false,
                运行暂停: false,
                运行更新: false,
                运行清除: true,
                租约检查: Some(租约检查),
                屏障: Some(屏障),
                方法: "thread/goal/clear".into(),
                参数: json!({"threadId":线程,"origin":"user"}),
                超时,
                回复: 发送,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    /// 等待指定代次的初始 Goal 响应被应用；跟踪结束会关闭通知。
    pub async fn 等待运行暂停就绪(
        &self, 身份: 目标身份
    ) -> Result<(), 恢复请求错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::订阅暂停就绪(身份, 发送))
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        let mut 就绪 = 接收.await.map_err(|_| 恢复请求错误::已关闭)??;
        loop {
            if *就绪.borrow_and_update() {
                return Ok(());
            }
            就绪.changed().await.map_err(|_| 恢复请求错误::不可用)?;
        }
    }

    /// 在目标投影建立后执行线程准备，结果按上游事件水位交付。
    pub async fn 准备请求(
        &self,
        身份: 目标身份,
        方法: String,
        参数: Value,
        超时: Duration,
        屏障: oneshot::Sender<()>,
    ) -> Result<Value, 恢复请求错误> {
        self.准备请求持租约(身份, 方法, 参数, 超时, 屏障, None)
            .await
    }

    async fn 准备请求持租约(
        &self,
        目标身份 {
            操作, 线程, 代次
        }: 目标身份,
        方法: String,
        参数: Value,
        超时: Duration,
        屏障: oneshot::Sender<()>,
        租约检查: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<Value, 恢复请求错误> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::恢复请求 {
                线程,
                绑定: Some((操作, 代次)),
                准备: true,
                运行暂停: false,
                运行更新: false,
                运行清除: false,
                租约检查,
                屏障: Some(屏障),
                方法,
                参数,
                超时,
                回复: 发送,
            })
            .await
            .map_err(|_| 恢复请求错误::已关闭)?;
        接收.await.map_err(|_| 恢复请求错误::已关闭)?
    }

    /// 在发送激活写入之前调用；失败后不得继续使用原投影，须核对上游状态。
    pub async fn 开始恢复激活周期(&self, 线程: String) -> Result<(), String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::新激活周期(线程, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())?
    }

    /// 全部恢复 RPC 和持久状态操作成功后，开启终态输出及可选完成超时。
    pub async fn 恢复就绪(&self, 线程: String) -> Result<(), String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::恢复就绪(线程, 发送))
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

    /// 只封存仍匹配操作和代次的跟踪；远端执行状态仍需核对。
    pub async fn 恢复租约失权绑定(
        &self,
        操作: String,
        线程: String,
        代次: u64,
    ) -> Result<bool, String> {
        let (发送, 接收) = oneshot::channel();
        self.命令
            .send(命令::租约失权绑定(操作, 线程, 代次, 发送))
            .await
            .map_err(|_| "控制器已关闭".to_owned())?;
        接收.await.map_err(|_| "控制器已关闭".to_owned())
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
    事件: 事件发送器,
    mut 已应用水位: u64,
    写入中: std::sync::Arc<std::sync::Mutex<HashSet<String>>>,
) {
    let mut 路由 = 目标事件路由::default();
    let mut 活动 = HashMap::<String, 运行中>::new();
    let mut 不确定线程 = HashSet::<String>::new();
    let (请求发送, mut 请求接收) = mpsc::channel::<请求结果>(64);
    let (恢复发送, mut 恢复接收) = mpsc::channel::<恢复响应>(64);
    let mut 待恢复响应 = Vec::<恢复响应>::new();
    let (独立发送, mut 独立接收) = mpsc::channel::<独立读取响应>(64);
    let (独立终结发送, mut 独立终结接收) = mpsc::channel::<(String, bool)>(64);
    let (控制存活, _) = tokio::sync::watch::channel(true);
    let mut 独立线程 = HashMap::<String, u64>::new();
    let mut 待独立响应 = Vec::<独立读取响应>::new();
    let mut 代次 = 0_u64;
    let mut 未完成请求 = 0_usize;
    let mut 待应用响应 = Vec::<请求结果>::new();
    let mut 轮次请求 = HashMap::<u64, 轮次待回复>::new();
    let mut 在途轮次写入 = HashMap::<u64, (String, String, u64)>::new();
    let mut 写入终结未知 = HashSet::<String>::new();
    let mut 停止等待 = HashMap::<u64, (String, Vec<(oneshot::Sender<bool>, bool)>)>::new();
    let mut 待应用轮次: Option<待应用轮次响应> = None;
    let (写入发送, mut 写入接收) = mpsc::channel::<(u64, Result<写入终结, 连接错误>)>(64);
    let mut 时钟 = tokio::time::interval(Duration::from_millis(50));
    let mut 关闭回复 = None;
    '控制循环: loop {
        while let Some(位置) = 待独立响应.iter().position(|响应| 响应.水位 <= 已应用水位)
        {
            let 响应 = 待独立响应.swap_remove(位置);
            if 独立线程
                .get(&响应.线程)
                .is_some_and(|序号| *序号 > 响应.窗口基线.unwrap_or(响应.水位))
            {
                独立线程.remove(&响应.线程);
                不确定线程.insert(响应.线程);
                let _ = 响应.回复.send(Err(恢复请求错误::快照无效));
                continue;
            }
            if 响应.回复.is_closed() || 响应.守卫.check().is_err() {
                独立线程.remove(&响应.线程);
                不确定线程.insert(响应.线程);
                continue;
            }
            match 响应.结果 {
                Ok(值) if !响应.需要交付屏障 => {
                    if 响应.窗口 == 独立窗口::开始 {
                        if let Some(水位) = 独立线程.get_mut(&响应.线程) {
                            *水位 = 响应.水位;
                        }
                    } else {
                        独立线程.remove(&响应.线程);
                    }
                    let _ = 响应.回复.send(Ok((值, 响应.守卫, 响应.水位)));
                }
                Ok(值) => {
                    let (屏障, 等待) = oneshot::channel();
                    if 事件.屏障(屏障).is_err() {
                        break '控制循环;
                    }
                    let 终结 = 独立终结发送.clone();
                    let mut 存活 = 控制存活.subscribe();
                    tokio::spawn(async move {
                        let mut 回复 = 响应.回复;
                        let mut 失权 = 响应.守卫.subscribe_loss();
                        let mut 成功 = false;
                        tokio::select! {
                            biased;
                            _ = 回复.closed() => {},
                            _ = 失权.changed() => { let _ = 回复.send(Err(恢复请求错误::租约失权)); },
                            _ = 存活.changed() => { let _ = 回复.send(Err(恢复请求错误::已关闭)); },
                            结果 = tokio::time::timeout_at(响应.截止, 等待) => {
                                if matches!(结果, Ok(Ok(()))) && 响应.守卫.check().is_ok() && *存活.borrow() {
                                    成功 = 回复
                                        .send(Ok((值, 响应.守卫, 响应.水位)))
                                        .is_ok();
                                } else { let _ = 回复.send(Err(恢复请求错误::结果未知)); }
                            }
                        }
                        let _ = 终结.send((响应.线程, 成功)).await;
                    });
                }
                Err(错误) => {
                    独立线程.remove(&响应.线程);
                    不确定线程.insert(响应.线程);
                    let _ = 响应.回复.send(Err(错误));
                }
            }
        }
        if 待应用轮次.as_ref().is_some_and(|项| {
            轮次请求
                .get(&项.标识)
                .is_none_or(|请求| 请求.写入.is_some())
        }) {
            let mut 响应 = 待应用轮次.take().unwrap();
            if 已应用水位.checked_add(1) != Some(响应.序号) {
                break;
            }
            已应用水位 = 响应.序号;
            if let Some(mut 请求) = 轮次请求.remove(&响应.标识) {
                let 绑定有效 = 活动
                    .get(&请求.线程)
                    .is_some_and(|项| 项.操作 == 请求.操作 && 项.代次 == 请求.代次);
                let 已写入 = matches!(请求.写入, Some(Ok(写入终结::已写完整帧)));
                let 内容 = if 绑定有效 && 已写入 && !请求.回复.is_closed() {
                    响应.响应.尝试应用()
                } else {
                    None
                };
                let 结果 = match 内容 {
                    Some(值) if 值.get("result").is_some() => Ok(值["result"].clone()),
                    Some(值) if 值.get("error").is_some() => Err(恢复请求错误::拒绝),
                    _ => Err(恢复请求错误::结果未知),
                };
                let 未知 = matches!(结果, Err(恢复请求错误::结果未知));
                let _ = 响应.确认.send(!未知);
                if let Some(编号) = 请求.事件编号.take() {
                    if 事件
                        .try_send(目标控制事件::轮次响应 {
                            编号,
                            结果: 结果.clone(),
                        })
                        .is_err()
                    {
                        break;
                    }
                } else if 事件.屏障(请求.屏障).is_err() {
                    break;
                }
                let 已交付 = 请求.回复.send(结果).is_ok();
                if 未知 || !已交付 {
                    请求.请求.取消();
                    不确定线程.insert(请求.线程.clone());
                    if !失败(
                        &mut 活动,
                        &mut 路由,
                        &事件,
                        &请求.线程,
                        目标失败代码::结果未知,
                        "轮次请求结果未知".into(),
                        true,
                    ) {
                        break;
                    }
                } else if !输出(
                    &mut 活动,
                    &mut 不确定线程,
                    &mut 路由,
                    &事件,
                    &请求.线程,
                    false,
                ) {
                    break;
                }
            } else {
                let _ = 响应.确认.send(false);
            }
            continue;
        }
        while let Some(位置) = 待恢复响应.iter().position(|响应| {
            响应.事件水位 <= 已应用水位
                || 活动.get(&响应.线程).is_none_or(|项| 项.代次 != 响应.代次)
        }) {
            let 响应 = 待恢复响应.swap_remove(位置);
            未完成请求 -= 1;
            let Some(项) = 活动
                .get_mut(&响应.线程)
                .filter(|项| 项.代次 == 响应.代次 && 项.恢复请求中)
            else {
                continue;
            };
            项.恢复请求中 = false;
            let 清除完成 = 响应.方法 == "thread/goal/clear";
            if 清除完成 {
                项.清除请求中 = false;
            }
            项.恢复取消.take();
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
                // 预检属于待替换的旧目标，不进入本轮目标投影。
                Ok(值)
                    if 项.待派发
                        && matches!(响应.方法.as_str(), "thread/goal/get" | "thread/goal/set") =>
                {
                    Ok(值)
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
                        // 轮次推进不改变激活响应中的 Goal；较新的目标通知仍优先。
                        let 激活响应 = 项.恢复准备中 && 响应.自动激活 && 目标["status"] == "active";
                        match 应用有序快照(
                            投影,
                            if 激活响应 {
                                项.最近目标通知序号
                            } else {
                                项.最近快照相关通知序号
                            },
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
                            Ok(false) if 激活响应 && 投影.目标已清除() => Ok(值),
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
                    if !项.恢复准备中 && !项.待派发 && 项.最近快照相关通知序号 > 响应.事件水位
                    {
                        不确定线程.insert(响应.线程.clone());
                        Err(恢复请求错误::快照无效)
                    } else {
                        Err(恢复请求错误::目标缺失)
                    }
                }
                Ok(_) if matches!(响应.方法.as_str(), "thread/goal/get" | "thread/goal/set") => {
                    不确定线程.insert(响应.线程.clone());
                    Err(恢复请求错误::快照无效)
                }
                Ok(值) if 清除完成 && 值.get("cleared") == Some(&Value::Bool(true)) => Ok(值),
                Ok(值) if 清除完成 && 值.get("cleared") == Some(&Value::Bool(false)) => {
                    Err(恢复请求错误::拒绝)
                }
                Ok(_) if 清除完成 => {
                    不确定线程.insert(响应.线程.clone());
                    Err(恢复请求错误::结果未知)
                }
                结果 => 结果,
            };
            let 目标明确缺失 = matches!(结果, Err(恢复请求错误::目标缺失));
            if 响应.方法 == "thread/resume"
                && let Ok(值) = &结果
            {
                let mut 诊断 = super::goal_diagnostic::短轮次诊断::default();
                if 诊断.记录恢复响应(&响应.线程, 值)
                    && 事件
                        .try_send(目标控制事件::恢复配置 {
                            操作: 项.操作.clone(),
                            线程: 响应.线程.clone(),
                            配置: 诊断.报告(),
                        })
                        .is_err()
                {
                    break '控制循环;
                }
            }
            let 运行暂停不确定 = !项.恢复准备中
                && !项.待派发
                && (目标明确缺失
                    || matches!(结果, Err(恢复请求错误::快照无效 | 恢复请求错误::结果未知)));
            if 运行暂停不确定 {
                不确定线程.insert(响应.线程.clone());
                if 事件
                    .try_send(目标控制事件::失败 {
                        操作: 项.操作.clone(),
                        线程: 响应.线程.clone(),
                        代码: if 目标明确缺失 {
                            目标失败代码::缺失
                        } else {
                            目标失败代码::结果未知
                        },
                        原因: if 目标明确缺失 {
                            "未找到 Goal"
                        } else {
                            "暂停查询结果无法确认"
                        }
                        .into(),
                        结果未知: true,
                    })
                    .is_err()
                {
                    break '控制循环;
                }
            }
            if 项.待派发
                && 结果.is_err()
                && !(响应.方法 == "thread/settings/update"
                    && matches!(结果, Err(恢复请求错误::不支持)))
            {
                不确定线程.insert(响应.线程.clone());
            }
            if let Some(确认) = 项.恢复屏障.take()
                && 事件.屏障(确认).is_err()
            {
                break '控制循环;
            }
            let 清除成功 = 清除完成 && 结果.is_ok();
            let 回复成功 = 回复.send(结果).is_ok();
            if !回复成功 {
                不确定线程.insert(响应.线程.clone());
            }
            if 目标明确缺失 || 运行暂停不确定 {
                活动.remove(&响应.线程);
                路由.结束跟踪(&响应.线程);
            }
            if 清除成功
                && 回复成功
                && !输出(
                    &mut 活动,
                    &mut 不确定线程,
                    &mut 路由,
                    &事件,
                    &响应.线程,
                    false,
                )
            {
                break '控制循环;
            }
        }
        while let Some(位置) = 待应用响应.iter().position(|响应| {
            响应.事件水位 <= 已应用水位
                || 活动.get(&响应.线程).is_none_or(|项| 项.代次 != 响应.代次)
        }) {
            let 响应 = 待应用响应.swap_remove(位置);
            未完成请求 -= 1;
            if 活动.get(&响应.线程).is_none_or(|项| 项.代次 != 响应.代次) {
                continue;
            }
            活动.get_mut(&响应.线程).unwrap().请求取消.take();
            let mut 结果未知 = 响应.结果未知;
            let 错误 = match 响应.结果 {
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
                                    let (取消, 取消接收) = tokio::sync::watch::channel(false);
                                    项.请求取消 = Some(取消);
                                    派发请求(
                                        连接.clone(),
                                        请求发送.clone(),
                                        (响应.线程.clone(), 响应.代次),
                                        (项.请求超时, "thread/goal/get"),
                                        json!({"threadId":响应.线程}),
                                        取消接收,
                                        项.租约检查.clone(),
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
                    _ if 响应.方法 == "thread/goal/get" && 值.get("goal") == Some(&Value::Null) =>
                    {
                        let 项 = 活动.get_mut(&响应.线程).unwrap();
                        if 项.最近快照相关通知序号 <= 响应.事件水位 {
                            Some((目标失败代码::缺失, "未找到 Goal".into()))
                        } else if !允许补充回读(&mut 项.补充回读次数) {
                            结果未知 = true;
                            Some((
                                目标失败代码::结果未知,
                                "Goal 状态被更新，回读后仍无法确认".into(),
                            ))
                        } else {
                            项.已响应 = false;
                            未完成请求 += 1;
                            let (取消, 接收) = tokio::sync::watch::channel(false);
                            项.请求取消 = Some(取消);
                            派发请求(
                                连接.clone(),
                                请求发送.clone(),
                                (响应.线程.clone(), 响应.代次),
                                (项.请求超时, "thread/goal/get"),
                                json!({"threadId":响应.线程}),
                                接收,
                                项.租约检查.clone(),
                            );
                            None
                        }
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
                if !失败(
                    &mut 活动,
                    &mut 路由,
                    &事件,
                    &响应.线程,
                    代码,
                    错误,
                    结果未知,
                ) {
                    break '控制循环;
                }
            } else if !输出(
                &mut 活动,
                &mut 不确定线程,
                &mut 路由,
                &事件,
                &响应.线程,
                轮次请求.values().any(|请求| 请求.线程 == 响应.线程),
            ) {
                break '控制循环;
            }
            if let Some(项) = 活动
                .get(&响应.线程)
                .filter(|项| 项.代次 == 响应.代次 && 项.已响应 && !项.待派发 && !项.恢复准备中)
            {
                项.暂停就绪.send_replace(true);
            }
        }
        tokio::select! {
            _ = 事件.closed() => break,
            命令值 = 命令.recv() => match 命令值 {
                Some(命令::独立读取 { 线程, 守卫, 方法, 参数, 超时, 需要交付屏障, 窗口, 窗口基线, 回复 }) => {
                    let 窗口有效 = match 窗口 {
                        独立窗口::不保留 | 独立窗口::开始 => !独立线程.contains_key(&线程),
                        独立窗口::继续 => 独立线程.contains_key(&线程),
                    };
                    if 回复.is_closed() || 守卫.check().is_err() || 超时.is_zero()
                        || Instant::now().checked_add(超时).is_none() || 活动.contains_key(&线程)
                        || !窗口有效 || 不确定线程.contains(&线程)
                        || (窗口 != 独立窗口::继续 && 独立线程.len() >= 64) {
                        let _ = 回复.send(Err(恢复请求错误::不可用));
                        continue;
                    }
                    if 窗口 != 独立窗口::继续 {
                        独立线程.insert(线程.clone(), 0);
                    }
                    派发独立读取(
                        连接.clone(),
                        独立发送.clone(),
                        独立读取任务 {
                            线程,
                            守卫,
                            方法,
                            参数,
                            超时,
                            需要交付屏障,
                            窗口,
                            窗口基线,
                            回复,
                        },
                    );
                }
                Some(命令::关闭独立窗口(线程, 回复)) => {
                    独立线程.remove(&线程);
                    let _ = 回复.send(());
                }
                Some(命令::订阅暂停就绪(身份, 回复)) => {
                    let 结果 = 活动.get(&身份.线程)
                        .filter(|项| 项.操作 == 身份.操作 && 项.代次 == 身份.代次 && !项.恢复准备中)
                        .map(|项| 项.暂停就绪.subscribe())
                        .ok_or(恢复请求错误::不可用);
                    let _ = 回复.send(结果);
                }
                #[cfg(test)]
                Some(命令::测试设定截止(线程, 回复)) => {
                    if let Some(项) = 活动.get_mut(&线程) {
                        项.截止 = Some(Instant::now());
                    }
                    let _ = 回复.send(());
                }
                Some(命令::协调响应(帧, 回复)) => {
                    if 事件.try_send(目标控制事件::协调响应 { 帧 }).is_err() {
                        let _ = 回复.send(Err("事件队列已关闭".into()));
                        break '控制循环;
                    }
                    let _ = 回复.send(Ok(()));
                }
                Some(命令::轮次请求 { 操作, 线程, 代次, 轮次, 方法, 参数, 超时, 屏障, 回复, 事件编号 }) => {
                    let 有效参数 = match 方法.as_str() {
                        "turn/steer" => 参数.as_object().is_some_and(|对象| 对象.len() == 3)
                            && 参数["threadId"] == 线程 && 参数["expectedTurnId"] == 轮次 && 参数["input"].is_array(),
                        "turn/interrupt" => 参数.as_object().is_some_and(|对象| 对象.len() == 2)
                            && 参数["threadId"] == 线程 && 参数["turnId"] == 轮次,
                        _ => false,
                    };
                    let 有效跟踪 = 活动.get(&线程).is_some_and(|项| 项.租约检查.as_ref().is_none_or(|检查| 检查()) && 项.操作 == 操作 && 项.代次 == 代次
                        && 项.已响应 && !项.待派发 && !项.恢复准备中)
                        && 路由.获取(&线程).is_some_and(|投影| 投影.不可重试错误().is_none() && 投影.可操控轮次(&轮次));
                    let 截止 = Instant::now().checked_add(超时);
                    if 回复.is_closed() || !有效参数 || !有效跟踪 || 不确定线程.contains(&线程)
                        || 超时.is_zero() || 截止.is_none() || 轮次请求.len() >= 64 || 在途轮次写入.len() >= 64
                        || 轮次请求.values().any(|请求| 请求.线程 == 线程)
                        || 在途轮次写入.values().any(|绑定| 绑定.0 == 线程)
                    {
                        if let Some(编号) = 事件编号 && 事件.try_send(目标控制事件::轮次响应 { 编号, 结果: Err(恢复请求错误::不可用) }).is_err() { break '控制循环; }
                        let _ = 回复.send(Err(恢复请求错误::不可用));
                        continue;
                    }
                    match 连接.发起有序内部请求(&方法, 参数) {
                        Ok((标识, 请求, 写入)) => {
                            在途轮次写入.insert(标识, (线程.clone(), 操作.clone(), 代次));
                            轮次请求.insert(标识, 轮次待回复 { 线程, 操作, 代次, 截止: 截止.unwrap(), 请求, 写入: None, 屏障, 回复, 事件编号 });
                            let 发送 = 写入发送.clone();
                            tokio::spawn(async move { let _ = 发送.send((标识, 写入.等待().await)).await; });
                        }
                        Err(_) => {
                            if let Some(编号) = 事件编号 && 事件.try_send(目标控制事件::轮次响应 { 编号, 结果: Err(恢复请求错误::不可用) }).is_err() { break '控制循环; }
                            let _ = 回复.send(Err(恢复请求错误::不可用));
                        }
                    }
                }
                Some(命令::启动(参数, 回复)) => {
                    if 回复.is_closed() { continue; }
                    if 独立线程.contains_key(&参数.线程) || 写入中.lock().map_or(true, |写入| 写入.contains(&参数.线程)) { let _ = 回复.send(Err("此线程仍有状态写入未结束".into())); continue; }
                    if 不确定线程.len() >= 128 { let _ = 回复.send(Err("待核对线程过多".into())); continue; }
                    if 不确定线程.contains(&参数.线程) || 轮次请求.values().any(|请求| 请求.线程 == 参数.线程) { let _ = 回复.send(Err("此线程的上游执行结果未知，必须先重新核对".into())); continue; }
                    if 参数.操作.is_empty() || 参数.操作.len() > 1024 || 活动.values().any(|项| 项.操作 == 参数.操作) || 参数.请求超时.is_zero() {
                        let _ = 回复.send(Err("操作标识或超时无效，或操作标识已被使用".into()));
                        continue;
                    }
                    if 未完成请求 >= 64 { let _ = 回复.send(Err("等待上游响应的请求过多".into())); continue; }
                    let 恢复准备中 = matches!(参数.动作, 目标操作::恢复跟踪);
                    let 待派发 = matches!(参数.动作, 目标操作::准备);
                    let 截止 = if 参数.完成超时.is_zero() || 恢复准备中 || 待派发 { None } else { let Some(截止) = Instant::now().checked_add(参数.完成超时) else { let _ = 回复.send(Err("完成超时无效".into())); continue; }; Some(截止) };
                    if Instant::now().checked_add(参数.请求超时).is_none() { let _ = 回复.send(Err("请求超时无效".into())); continue; }
                    let Some(下个代次) = 代次.checked_add(1) else { let _ = 回复.send(Err("操作代次耗尽".into())); break; };
                    match 路由.开始跟踪(&参数.线程) {
                        Ok(_) => (),
                        Err(错误) => { let _ = 回复.send(Err(错误.to_string())); continue; }
                    };
                    代次 = 下个代次;
                    let (方法, 请求参数) = match 参数.动作 {
                        目标操作::设置 { objective } => (Some("thread/goal/set"), json!({"threadId":参数.线程,"objective":objective,"status":"active","origin":"user"})),
                        目标操作::获取 => (Some("thread/goal/get"), json!({"threadId":参数.线程})),
                        目标操作::准备 => (None, Value::Null),
                        目标操作::恢复跟踪 => (None, Value::Null),
                    };
                    let (取消, 取消接收) = tokio::sync::watch::channel(false);
                    活动.insert(参数.线程.clone(), 运行中 { 暂停就绪: tokio::sync::watch::channel(false).0, 租约检查: None, 操作: 参数.操作, 代次, 截止, 已响应: false, 最近快照相关通知序号: 0, 最近目标通知序号: 0, 请求超时: 参数.请求超时, 补充回读次数: 0, 恢复准备中, 待派发, 完成超时: 参数.完成超时, 恢复请求中: false, 清除请求中: false, 恢复回复: None, 恢复屏障: None, 恢复取消: None, 请求取消: 方法.map(|_| 取消), 激活周期已开始: false, 激活写入已发: false });
                    if let Some(方法) = 方法 { 未完成请求 += 1; 派发请求(连接.clone(), 请求发送.clone(),(参数.线程.clone(), 下个代次), (参数.请求超时, 方法), 请求参数, 取消接收, None); }
                    if 回复.send(Ok(下个代次)).is_err() {
                        不确定线程.insert(参数.线程.clone());
                        活动.remove(&参数.线程);
                        路由.结束跟踪(&参数.线程);
                    }
                }
                Some(命令::派发目标(操作, 线程, 代次, 动作, 租约检查, 回复)) => {
                    if 回复.is_closed() { continue; }
                    if 租约检查.as_ref().is_some_and(|检查| !检查()) { let _ = 回复.send(Err("运行租约已失权".into())); continue; }
                    let Some(项) = 活动.get_mut(&线程).filter(|项| 项.操作 == 操作 && 项.代次 == 代次 && 项.待派发 && !项.恢复请求中) else { let _ = 回复.send(Err("目标准备已失效或请求尚未完成".into())); continue; };
                    if 不确定线程.contains(&线程) { let _ = 回复.send(Err("线程结果未知".into())); continue; }
                    if 未完成请求 >= 64 { let _ = 回复.send(Err("等待上游响应的请求过多".into())); continue; }
                    let (方法, 参数) = match 动作 {
                        目标操作::设置 { objective } if !objective.is_empty() => ("thread/goal/set", json!({"threadId":线程,"objective":objective,"status":"active","origin":"user"})),
                        目标操作::获取 => ("thread/goal/get", json!({"threadId":线程})),
                        _ => { let _ = 回复.send(Err("目标动作无效".into())); continue; }
                    };
                    let 截止 = if 项.完成超时.is_zero() { None } else { Instant::now().checked_add(项.完成超时) };
                    if !项.完成超时.is_zero() && 截止.is_none() { let _ = 回复.send(Err("完成超时无效".into())); continue; }
                    项.待派发 = false;
                    项.租约检查 = 租约检查.clone();
                    项.截止 = 截止;
                    let (取消, 接收) = tokio::sync::watch::channel(false);
                    项.请求取消 = Some(取消);
                    未完成请求 += 1;
                    派发请求(连接.clone(), 请求发送.clone(),(线程, 代次), (项.请求超时, 方法), 参数, 接收, 租约检查);
                    let _ = 回复.send(Ok(()));
                }
                Some(命令::预留状态写入(操作, 线程, 代次, 回复)) => {
                    if 回复.is_closed() { continue; }
                    if !活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次 && 项.恢复准备中) {
                        let _ = 回复.send(Err("恢复操作已失效".into())); continue;
                    }
                    let Ok(mut 写入) = 写入中.lock() else { let _ = 回复.send(Err("状态写入许可不可用".into())); continue; };
                    if !写入.insert(线程.clone()) { let _ = 回复.send(Err("状态写入进行中".into())); continue; }
                    drop(写入);
                    let _ = 回复.send(Ok(状态写入许可 { 线程, 写入中: 写入中.clone() }));
                }
                Some(命令::恢复本地绑定 { 操作, 线程, 代次, 就绪, 检查, 屏障, 回复 }) => {
                    if 回复.is_closed() { continue; }
                    if !检查() || 不确定线程.contains(&线程) || !活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次 && 项.恢复准备中 && !项.恢复请求中) {
                        let _ = 回复.send(Err("恢复操作不可用".into())); continue;
                    }
                    let 结果 = if 就绪 {
                        let 清除终态 = 活动.get(&线程).is_some_and(|项| 项.激活写入已发)
                            && 路由.获取(&线程).is_some_and(|投影| 投影.目标已清除());
                        if !清除终态 && 路由.获取(&线程).is_none_or(|投影| 投影.当前目标().is_none() || 投影.目标状态() == Some("paused")) { Err("尚未确认可恢复的目标") }
                        else {
                            let 项 = 活动.get_mut(&线程).expect("活动跟踪必须存在");
                            let 截止 = if 项.完成超时.is_zero() { None } else { Instant::now().checked_add(项.完成超时) };
                            if !项.完成超时.is_zero() && 截止.is_none() { Err("完成超时无效") }
                            else { 项.截止 = 截止; 项.已响应 = true; 项.恢复准备中 = false; Ok(()) }
                        }
                    } else if 活动.get(&线程).is_some_and(|项| !项.激活周期已开始) && 路由.获取(&线程).is_some_and(|投影| 投影.目标状态() == Some("paused")) {
                        路由.获取(&线程).expect("活动跟踪必须有投影").开始新激活周期();
                        活动.get_mut(&线程).expect("活动跟踪必须存在").激活周期已开始 = true;
                        Ok(())
                    } else { Err("线程未处于可切换周期的恢复阶段") };
                    if let Err(原因) = 结果 { let _ = 回复.send(Err(原因.into())); continue; }
                    if 就绪 && !输出(&mut 活动, &mut 不确定线程, &mut 路由, &事件, &线程, 轮次请求.values().any(|请求| 请求.线程 == 线程)) { break '控制循环; }
                    if 事件.屏障(屏障).is_err() { break '控制循环; }
                    let _ = 回复.send(Ok(()));
                }
                Some(命令::恢复请求 { 线程, 绑定, 准备, 运行暂停, 运行更新, 运行清除, 租约检查, 屏障, 方法, mut 参数, 超时, 回复 }) => {
                    if 回复.is_closed() { continue; }
                    if 租约检查.as_ref().is_some_and(|检查| !检查()) { let _ = 回复.send(Err(恢复请求错误::租约失权)); continue; }
                    if 不确定线程.contains(&线程) { let _ = 回复.send(Err(恢复请求错误::结果未知)); continue; }
                    let Some(项) = 活动.get_mut(&线程).filter(|项| if 运行暂停 || 运行更新 || 运行清除 { !项.恢复准备中 && !项.待派发 && 项.已响应 } else if 准备 { 项.待派发 } else { 项.恢复准备中 }) else { let _ = 回复.send(Err(恢复请求错误::不可用)); continue; };
                    if 绑定.as_ref().is_some_and(|(操作, 代次)| 项.操作 != *操作 || 项.代次 != *代次) { let _ = 回复.send(Err(恢复请求错误::不可用)); continue; }
                    if 项.恢复请求中 || 未完成请求 >= 64 || 超时.is_zero() || Instant::now().checked_add(超时).is_none()
                        || (运行暂停 && (!matches!(方法.as_str(), "thread/goal/get" | "thread/goal/set") || (方法 == "thread/goal/set" && 参数["status"] != "paused")))
                        || (运行更新 && (方法 != "thread/goal/set" || 参数.as_object().is_none_or(|对象| 对象.len() != 3) || 参数["origin"] != "user" || 参数["objective"].as_str().is_none_or(str::is_empty) || 路由.获取(&线程).is_none_or(|投影| 投影.目标状态() != Some("active"))))
                        || (运行清除 && (方法 != "thread/goal/clear"
                            || 参数.as_object().is_none_or(|对象| 对象.len() != 2 || 对象.keys().any(|键| !matches!(键.as_str(), "threadId" | "origin")) || 参数["origin"] != "user")
                            || 路由.获取(&线程).is_none_or(|投影| 投影.目标已清除())))
                        || (方法 == "thread/goal/clear" && !运行清除)
                        || if 准备 {
                            !matches!(方法.as_str(), "thread/read" | "thread/resume" | "thread/settings/update")
                                && !(租约检查.is_some() && (方法 == "thread/goal/get"
                                    || (方法 == "thread/goal/set" && 参数["status"] == "paused")))
                        } else {
                            !matches!(方法.as_str(), "thread/goal/get" | "thread/goal/set" | "thread/goal/clear" | "thread/resume" | "thread/settings/update")
                        }
                        || 参数.get("threadId").and_then(Value::as_str) != Some(线程.as_str())
                        || (方法 == "thread/goal/set" && 参数["status"] == "active" && (!项.激活周期已开始 || 项.激活写入已发))
                        || (方法 == "thread/goal/set" && !运行更新 && (!matches!(参数.get("status").and_then(Value::as_str), Some("paused" | "active"))
                            || 参数.as_object().is_none_or(|对象| 对象.keys().any(|键| !matches!(键.as_str(), "threadId" | "status" | "origin")))
                            || 参数.get("origin").is_some_and(|来源| 来源.as_str() != Some(if 运行暂停 || 准备 { "user" } else { "automatic" })))) {
                        let _ = 回复.send(Err(恢复请求错误::不可用)); continue;
                    }
                    if 方法 == "thread/goal/set" && !运行更新 {
                        参数["origin"] = json!(if 运行暂停 || 准备 { "user" } else { "automatic" });
                    }
                    if 方法 == "thread/goal/set" && 参数["status"] == "active" { 项.激活写入已发 = true; }
                    项.恢复请求中 = true;
                    项.清除请求中 = 运行清除;
                    项.恢复回复 = Some(回复);
                    项.恢复屏障 = 屏障;
                    let (取消, 取消接收) = tokio::sync::watch::channel(false);
                    项.恢复取消 = Some(取消);
                    未完成请求 += 1;
                    派发恢复请求(连接.clone(), 恢复发送.clone(),(线程, 项.代次), (方法, 参数), 超时, 租约检查, 取消接收);
                }
                Some(命令::新激活周期(线程, 回复)) => {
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
                Some(命令::恢复就绪(线程, 回复)) => {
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
                    if 成功 && !输出(&mut 活动, &mut 不确定线程, &mut 路由, &事件, &线程, 轮次请求.values().any(|请求| 请求.线程 == 线程)) { break; }
                }
                Some(命令::租约失权绑定(操作, 线程, 代次, 回复)) => {
                    if !活动.get(&线程).is_some_and(|项| 项.操作 == 操作 && 项.代次 == 代次) {
                        let _ = 回复.send(false);
                        continue;
                    }
                    for 请求 in 轮次请求.values_mut().filter(|请求| 请求.线程 == 线程 && 请求.操作 == 操作 && 请求.代次 == 代次) { 请求.请求.取消(); }
                    let 待写入 = 在途轮次写入.iter().find(|(_, 绑定)| 绑定.0 == 线程 && 绑定.1 == 操作 && 绑定.2 == 代次).map(|(标识, _)| *标识);
                    if let Some(mut 项) = 活动.remove(&线程) {
                        不确定线程.insert(线程.clone());
                        if let Some(等待) = 项.恢复回复.take() { let _ = 等待.send(Err(恢复请求错误::租约失权)); }
                    }
                    路由.结束跟踪(&线程);
                    if 写入终结未知.contains(&线程) { drop(回复); continue; }
                    match 待写入 {
                        Some(标识) => { 停止等待.entry(标识).or_insert_with(|| (线程.clone(), Vec::new())).1.push((回复, true)); }
                        _ => { let _ = 回复.send(true); }
                    }
                }
                Some(命令::租约失权(线程, 回复)) | Some(命令::停止(线程, 回复)) => {
                    if let Some((_, 等待者)) = 停止等待.values_mut().find(|(待停线程, _)| *待停线程 == 线程) {
                        if 等待者.len() < 64 { 等待者.push((回复, false)); }
                        continue;
                    }
                    for 请求 in 轮次请求.values_mut().filter(|请求| 请求.线程 == 线程) { 请求.请求.取消(); }
                    let 待写入 = 在途轮次写入.iter().find(|(_, 绑定)| 绑定.0 == 线程).map(|(标识, _)| *标识);
                    let 项 = 活动.remove(&线程);
                    let 已存在 = 项.is_some();
                    if let Some(mut 项) = 项 {
                        不确定线程.insert(线程.clone());
                        if let Some(等待) = 项.恢复回复.take() { let _ = 等待.send(Err(恢复请求错误::租约失权)); }
                    }
                    路由.结束跟踪(&线程);
                    if 写入终结未知.contains(&线程) { drop(回复); continue; }
                    match 待写入 {
                        Some(标识) => { 停止等待.entry(标识).or_insert_with(|| (线程.clone(), Vec::new())).1.push((回复, 已存在)); }
                        _ => { let _ = 回复.send(已存在); }
                    }
                }
                Some(命令::关闭(回复)) => { 关闭回复 = Some(回复); break; }
                None => break,
            },
            Some((标识, 结果)) = 写入接收.recv() => {
                if let Some((线程, _, _)) = 在途轮次写入.remove(&标识) && 结果.is_err() {
                    写入终结未知.insert(线程.clone());
                    不确定线程.insert(线程);
                }
                if let Some((_, 等待者)) = 停止等待.remove(&标识)
                    && 结果.is_ok() { for (回复, 已存在) in 等待者 { let _ = 回复.send(已存在); } }
                if let Some(请求) = 轮次请求.get_mut(&标识) { 请求.写入 = Some(结果); }
            },
            Some(响应) = 请求接收.recv() => {
                待应用响应.push(响应);
            },
            Some(响应) = 恢复接收.recv() => { 待恢复响应.push(响应); },
            Some(响应) = 独立接收.recv() => { 待独立响应.push(响应); },
            Some((线程, 成功)) = 独立终结接收.recv() => {
                独立线程.remove(&线程);
                if !成功 { 不确定线程.insert(线程); }
            },
            事件值 = 上游.recv有序项(), if 待应用轮次.is_none() => match 事件值 {
                Some((序号, 流项)) => {
                    if 已应用水位.checked_add(1) != Some(序号) { break; }
                    let 上游事件 = match 流项 {
                        连接流项::有序响应 { 标识, 响应, 确认, 完成: _ } => {
                            待应用轮次 = Some(待应用轮次响应 { 序号, 标识, 响应, 确认 });
                            continue;
                        }
                        连接流项::空位 => { 已应用水位 = 序号; continue; }
                        连接流项::事件(事件) => { 已应用水位 = 序号; 事件 }
                    };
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
                        if 影响快照(消息)
                            && let Some(水位) = 线程.as_ref().and_then(|线程| 独立线程.get_mut(线程)) { *水位 = 序号; }
                        if let Some(项) = 线程.as_ref().and_then(|线程| 活动.get_mut(线程)) {
                            更新快照水位(&mut 项.最近快照相关通知序号, 消息, 序号);
                            if matches!(消息["method"].as_str(), Some("thread/goal/updated" | "thread/goal/cleared")) {
                                项.最近目标通知序号 = 序号;
                            }
                        }
                        let 事件轮次 = 消息.pointer("/params/turn/id").and_then(Value::as_str);
                        let 先前已开始 = 线程.as_ref().and_then(|线程| 路由.获取(线程)).zip(事件轮次).is_some_and(|(投影, 轮次)| 投影.轮次已开始(轮次));
                        let 先前 = 线程.as_ref().and_then(|线程| 路由.获取(线程)).map(|投影| (投影.当前目标().cloned(), 投影.目标已清除()));
                        if let Err(错误) = 路由.处理通知(消息) {
                            if let Some(线程) = &线程 { 不确定线程.insert(线程.clone()); }
                            if let Some(线程) = &线程 && !失败(&mut 活动, &mut 路由, &事件, 线程, 目标失败代码::聚合错误, 错误.to_string(), true) { break; }
                        } else if let Some(线程) = &线程 {
                            if let (Some(项), Some(投影)) = (活动.get(线程), 路由.获取(线程)) {
                                let 当前轮次 = 投影.当前轮次();
                                if 消息["method"] == "turn/started" && !先前已开始 && 当前轮次 == 事件轮次
                                    && let Some(轮次) = 当前轮次
                                    && 事件.try_send(目标控制事件::轮次开始 { 操作: 项.操作.clone(), 线程: 线程.clone(), 轮次: 轮次.into() }).is_err() { break; }
                                let 当前 = (投影.当前目标().cloned(), 投影.目标已清除());
                                if 先前.as_ref().is_some_and(|先前| *先前 != 当前) && 事件.try_send(目标控制事件::目标变化 { 操作: 项.操作.clone(), 线程: 线程.clone(), 目标: 当前.0, 已清除: 当前.1, 来源: 目标更新来源::通知, 轮次: 消息.pointer("/params/turnId").or_else(|| 消息.pointer("/params/turn/id")).and_then(Value::as_str).map(str::to_owned) }).is_err() { break; }
                            }
                            if !输出(&mut 活动, &mut 不确定线程, &mut 路由, &事件, 线程, 轮次请求.values().any(|请求| &请求.线程 == 线程)) { break; }
                        }
                    }
                }
                None => {
                    for 线程 in 活动.keys().cloned().collect::<Vec<_>>() {
                        if !失败(&mut 活动, &mut 路由, &事件, &线程, 目标失败代码::结果未知, "连接已断开，执行结果未知".into(), true) { break; }
                    }
                    break;
                }
            },
            _ = 时钟.tick() => {
                let 失效轮次: Vec<_> = 轮次请求.iter().filter(|(_, 请求)| {
                    请求.截止 <= Instant::now() || 请求.回复.is_closed()
                        || 活动.get(&请求.线程).is_none_or(|项| 项.操作 != 请求.操作 || 项.代次 != 请求.代次)
                        || 活动.get(&请求.线程).is_some_and(|项| 项.截止.is_some_and(|截止| Instant::now() >= 截止))
                        || 请求.写入.as_ref().is_some_and(|结果| !matches!(结果, Ok(写入终结::已写完整帧)))
                }).map(|(标识, _)| *标识).collect();
                for 标识 in 失效轮次 {
                    let mut 请求 = 轮次请求.remove(&标识).unwrap();
                    请求.请求.取消();
                    let 未发送 = matches!(请求.写入, Some(Ok(写入终结::未发送)));
                    let 错误 = if 未发送 { 恢复请求错误::不可用 } else { 恢复请求错误::结果未知 };
                    if let Some(编号) = 请求.事件编号.take() {
                        if 事件.try_send(目标控制事件::轮次响应 { 编号, 结果: Err(错误.clone()) }).is_err() { break '控制循环; }
                    } else if 事件.屏障(请求.屏障).is_err() { break '控制循环; }
                    let _ = 请求.回复.send(Err(错误));
                    let 目标超时 = 活动.get(&请求.线程).is_some_and(|项| 项.截止.is_some_and(|截止| Instant::now() >= 截止));
                    if !未发送 {
                        不确定线程.insert(请求.线程.clone());
                        let (代码, 原因) = if 目标超时 { (目标失败代码::超时, "Goal 等待超时，执行结果未知") } else { (目标失败代码::结果未知, "轮次请求结果未知") };
                        if !失败(&mut 活动, &mut 路由, &事件, &请求.线程, 代码, 原因.into(), true) { break '控制循环; }
                    } else if !目标超时 && !输出(&mut 活动, &mut 不确定线程, &mut 路由, &事件, &请求.线程, false) {
                        break '控制循环;
                    }
                }
                let 取消: Vec<_> = 活动.iter().filter(|(_, 项)| 项.恢复回复.as_ref().is_some_and(|回复| 回复.is_closed())).map(|(线程, _)| 线程.clone()).collect();
                for 线程 in 取消 { 不确定线程.insert(线程.clone()); 活动.remove(&线程); 路由.结束跟踪(&线程); }
                let 过期: Vec<_> = 活动.iter().filter(|(_, 项)| 项.截止.is_some_and(|截止| Instant::now() >= 截止)).map(|(线程, _)| 线程.clone()).collect();
                for 线程 in 过期 { 不确定线程.insert(线程.clone()); if !失败(&mut 活动, &mut 路由, &事件, &线程, 目标失败代码::超时, "Goal 等待超时，执行结果未知".into(), true) { break '控制循环; } }
            }
        }
    }
    控制存活.send_replace(false);
    for (_, mut 请求) in 轮次请求.drain() {
        请求.请求.取消();
        let 错误 = 恢复请求错误::结果未知;
        if let Some(编号) = 请求.事件编号.take() {
            if 事件
                .try_send(目标控制事件::轮次响应 {
                    编号,
                    结果: Err(错误.clone()),
                })
                .is_err()
            {
                continue;
            }
        } else if 事件.屏障(请求.屏障).is_err() {
            continue;
        }
        let _ = 请求.回复.send(Err(错误));
    }
    for 线程 in 活动.keys().cloned().collect::<Vec<_>>() {
        if !失败(
            &mut 活动,
            &mut 路由,
            &事件,
            &线程,
            目标失败代码::结果未知,
            "控制器关闭，执行结果未知".into(),
            true,
        ) {
            break;
        }
    }
    let 清理 = 连接.关闭().await;
    if let Some(回复) = 关闭回复 {
        let _ = 回复.send(清理);
    }
}

fn 允许补充回读(次数: &mut u8) -> bool {
    if *次数 >= 1 {
        return false;
    }
    *次数 += 1;
    true
}

fn 派发独立读取(
    连接: Codex连接, 发送: mpsc::Sender<独立读取响应>, 任务: 独立读取任务
) {
    let 独立读取任务 {
        线程,
        守卫,
        方法,
        参数,
        超时,
        需要交付屏障,
        窗口,
        窗口基线,
        mut 回复,
    } = 任务;
    tokio::spawn(async move {
        let 截止 = Instant::now() + 超时;
        if 回复.is_closed() || 守卫.check().is_err() {
            let _ = 发送
                .send(独立读取响应 {
                    线程,
                    水位: 0,
                    截止,
                    需要交付屏障,
                    窗口,
                    窗口基线,
                    结果: Err(恢复请求错误::租约失权),
                    守卫,
                    回复,
                })
                .await;
            return;
        }
        let (mut 请求, 写入) = 连接.发起内部请求(&方法, 参数);
        let mut 失权 = 守卫.subscribe_loss();
        let 结果 = tokio::select! {
            biased;
            _ = 回复.closed() => None,
            _ = 失权.changed() => None,
            响应 = tokio::time::timeout_at(截止, 请求.等待()) => Some(响应),
        };
        if !matches!(结果, Some(Ok(Ok(_)))) {
            请求.取消();
        }
        let 写入结果 = 写入.等待().await;
        if 写入结果.is_err() {
            let _ = 连接.关闭().await;
        }
        let 已写入 = matches!(写入结果, Ok(写入终结::已写完整帧));
        let (结果, 水位) = match 结果 {
            Some(Ok(Ok(响应))) if 已写入 && 守卫.check().is_ok() => {
                let 结果 = 响应.结果.map_err(|_| 恢复请求错误::结果未知);
                (结果, 响应.事件水位)
            }
            _ => (Err(恢复请求错误::结果未知), 0),
        };
        #[cfg(test)]
        if 结果.is_ok() {
            tests::等待空快照测试闸门(&线程).await;
        }
        let _ = 发送
            .send(独立读取响应 {
                线程,
                水位,
                截止,
                需要交付屏障,
                窗口,
                窗口基线,
                结果,
                守卫,
                回复,
            })
            .await;
    });
}

fn 派发恢复请求(
    连接: Codex连接,
    发送: mpsc::Sender<恢复响应>,
    (线程, 代次): (String, u64),
    请求: (String, Value),
    超时: Duration,
    租约检查: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
    mut 取消: tokio::sync::watch::Receiver<bool>,
) {
    tokio::spawn(async move {
        let (方法, 参数) = 请求;
        let 自动激活 = 方法 == "thread/goal/set"
            && 参数["status"] == "active"
            && 参数["origin"] == "automatic";
        if *取消.borrow() || 租约检查.as_ref().is_some_and(|检查| !检查()) {
            let _ = 发送
                .send(恢复响应 {
                    线程,
                    代次,
                    方法,
                    自动激活,
                    结果: Err(恢复请求错误::租约失权),
                    结果未知: false,
                    事件水位: 0,
                })
                .await;
            return;
        }
        let (mut 请求, 屏障) = 连接.发起内部请求(&方法, 参数);
        let 响应 = tokio::select! {
            biased;
            _ = 取消.changed() => { 请求.取消(); None },
            结果 = tokio::time::timeout(超时, 请求.等待()) => Some(结果),
        };
        if 响应.is_none() || matches!(响应, Some(Err(_))) {
            请求.取消();
        }
        let 写入结果 = 屏障.等待().await;
        if 写入结果.is_err() {
            let _ = 连接.关闭().await;
        }
        drop(租约检查);
        let (结果, 结果未知, 事件水位) = match 响应 {
            Some(Ok(Ok(响应))) if 写入结果.is_ok() => match 响应.结果 {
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
            _ => (Err(恢复请求错误::结果未知), true, 0),
        };
        #[cfg(test)]
        if 结果.as_ref().is_ok_and(|值| 值.get("goal").is_some()) {
            tests::等待空快照测试闸门(&线程).await;
        }
        let _ = 发送
            .send(恢复响应 {
                线程,
                代次,
                方法,
                自动激活,
                结果,
                结果未知,
                事件水位,
            })
            .await;
    });
}

fn 派发请求(
    连接: Codex连接,
    发送: mpsc::Sender<请求结果>,
    (线程, 代次): (String, u64),
    (超时, 方法): (Duration, &'static str),
    参数: Value,
    mut 取消: tokio::sync::watch::Receiver<bool>,
    租约检查: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
) {
    tokio::spawn(async move {
        if *取消.borrow()
            || 取消.has_changed().is_err()
            || 租约检查.as_ref().is_some_and(|检查| !检查())
        {
            let _ = 发送
                .send(请求结果 {
                    线程,
                    代次,
                    结果: Err((目标失败代码::结果未知, "上游请求已取消".into())),
                    方法,
                    结果未知: true,
                    事件水位: 0,
                })
                .await;
            return;
        }
        let 期望目标 = if 租约检查.is_some() && 方法 == "thread/goal/set" {
            参数["objective"].as_str().map(str::to_owned)
        } else {
            None
        };
        let (mut 请求, 屏障) = 连接.发起内部请求(方法, 参数);
        let 响应 = tokio::select! {
            biased;
            _ = 取消.changed() => None,
            响应 = tokio::time::timeout(超时, 请求.等待()) => Some(响应),
        };
        if 响应.is_none() || matches!(响应, Some(Err(_))) {
            请求.取消();
        }
        let 写入结果 = 屏障.等待().await;
        drop(租约检查);
        if 写入结果.is_err() {
            let _ = 连接.关闭().await;
        }
        let (结果, 结果未知, 事件水位) = match 响应 {
            Some(Ok(Ok(响应))) if 写入结果.is_ok() => match 响应.结果 {
                Ok(值)
                    if 期望目标.as_deref().is_some_and(|目标| {
                        值.pointer("/goal/objective").and_then(Value::as_str) != Some(目标)
                    }) =>
                {
                    (
                        Err((目标失败代码::结果未知, "上游回执未核实新目标".into())),
                        true,
                        响应.事件水位,
                    )
                }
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
            Some(Ok(Err(_))) => (
                Err((目标失败代码::结果未知, "上游请求结果未知".into())),
                true,
                0,
            ),
            _ => (
                Err((目标失败代码::结果未知, "上游请求超时，执行结果未知".into())),
                true,
                0,
            ),
        };
        #[cfg(test)]
        if 结果
            .as_ref()
            .is_ok_and(|值| 值.get("goal") == Some(&Value::Null))
        {
            tests::等待空快照测试闸门(&线程).await;
        }
        let _ = 发送
            .send(请求结果 {
                线程,
                代次,
                结果,
                方法,
                结果未知,
                事件水位,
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
    事件: &事件发送器,
    线程: &str,
    代码: 目标失败代码,
    原因: String,
    结果未知: bool,
) -> bool {
    路由.结束跟踪(线程);
    活动.remove(线程).is_none_or(|项| {
        事件
            .try_send(目标控制事件::失败 {
                操作: 项.操作,
                线程: 线程.into(),
                代码,
                原因,
                结果未知,
            })
            .is_ok()
    })
}

fn 输出(
    活动: &mut HashMap<String, 运行中>,
    不确定线程: &mut HashSet<String>,
    路由: &mut 目标事件路由,
    事件: &事件发送器,
    线程: &str,
    等待轮次请求: bool,
) -> bool {
    let Some(项) = 活动.get(线程) else {
        return true;
    };
    let Some(投影) = 路由.获取(线程) else {
        return true;
    };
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
        if 等待轮次请求 {
            return true;
        }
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
    if 投影.目标状态() == Some("active")
        && 投影.取出短轮次诊断()
        && 事件
            .try_send(目标控制事件::短轮次诊断 {
                操作: 项.操作.clone(),
                线程: 线程.into(),
                最近轮次: 投影.最近轮次证据(),
            })
            .is_err()
    {
        return false;
    }
    if !项.已响应 || 等待轮次请求 {
        return true;
    }
    if 项.清除请求中 {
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
    #[tokio::test]
    async fn 独立只读取消后排队写入终结前持有租约() {
        use crate::codex::goal_resume_lock::{目标租约, 锁范围};
        use crate::codex::goal_unknown_store::{RunningGuard, is_blocked};
        let 目录 = std::env::temp_dir().join(format!("twinny-read-queued-{}", std::process::id()));
        std::fs::create_dir_all(&目录).unwrap();
        let 放行 = 目录.join("release");
        let win = r#"$s=[Console]::OpenStandardInput(); $b=New-Object byte[] 4096; $n=0; while($n -lt 4096){$v=$s.Read($b,$n,4096-$n); if($v -eq 0){exit 2}; $n += $v}; [Console]::Out.WriteLine('{"method":"fixture/partial"}'); while(!(Test-Path -LiteralPath 'RELEASE')){Start-Sleep -Milliseconds 10}; $r=[IO.StreamReader]::new($s); $null=$r.ReadLine(); Start-Sleep -Seconds 30"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "''"));
        let unix = r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"method":"fixture/partial"}'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r rest; exec sleep 30"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&win, &unix).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (阻塞请求, _写入) = 连接.发起内部请求(
            "fixture/block",
            json!({"payload":"x".repeat(2 * 1024 * 1024)}),
        );
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        tokio::time::timeout(Duration::from_secs(10), async {
            while let Some(事件) = 事件.recv().await {
                if let 目标控制事件::上游 {
                    事件: AppServerEvent::Notification(值),
                    ..
                } = 事件
                    && 值["method"] == "fixture/partial"
                {
                    return;
                }
            }
            panic!("未收到部分写入通知");
        })
        .await
        .unwrap();
        let 守卫 = RunningGuard::acquire(&目录, "queued-read").unwrap();
        let 副本 = 控制.clone();
        let 路径 = 目录.clone();
        let 请求 = tokio::spawn(async move {
            副本
                .独立读取目标(&路径, "queued-read".into(), 守卫, Duration::from_secs(10))
                .await
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        请求.abort();
        let _ = 请求.await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(is_blocked(&目录, "queued-read").unwrap());
        assert!(目标租约::获取(&目录, 锁范围::运行, "queued-read").is_err());
        std::fs::write(&放行, "release").unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                if let Ok(租约) = 目标租约::获取(&目录, 锁范围::运行, "queued-read")
                {
                    drop(租约);
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        assert!(is_blocked(&目录, "queued-read").unwrap());
        drop(阻塞请求);
        drop(事件);
        let _ = 控制.关闭().await;
        let _ = std::fs::remove_dir_all(目录);
    }

    #[tokio::test]
    async fn 独立只读较新目标通知阻止旧快照解除标记() {
        use crate::codex::goal_unknown_store::{RunningGuard, is_blocked};
        let 目录 = std::env::temp_dir().join(format!("twinny-read-stale-{}", std::process::id()));
        std::fs::create_dir_all(&目录).unwrap();
        let 进程 = test_app_server(
            r#"$q=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$q.id;result=@{goal=$null}}|ConvertTo-Json -Compress)); [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"stale-read","goal":{"threadId":"stale-read","status":"active"}}}'); Start-Sleep -Seconds 30"#,
            r#"IFS= read -r q; printf '%s\n' '{"id":1,"result":{"goal":null}}' '{"method":"thread/goal/updated","params":{"threadId":"stale-read","goal":{"threadId":"stale-read","status":"active"}}}'; exec sleep 30"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let (到达, 放行) = 注册空快照闸门("stale-read");
        let 守卫 = RunningGuard::acquire(&目录, "stale-read").unwrap();
        let 副本 = 控制.clone();
        let 路径 = 目录.clone();
        let 请求 = tokio::spawn(async move {
            副本
                .独立读取目标(&路径, "stale-read".into(), 守卫, Duration::from_secs(5))
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), 到达)
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(事件) = 事件.recv().await {
                if let 目标控制事件::上游 {
                    事件: AppServerEvent::Notification(值),
                    ..
                } = 事件
                    && 值["method"] == "thread/goal/updated"
                {
                    return;
                }
            }
            panic!("未收到目标通知");
        })
        .await
        .unwrap();
        放行.send(()).unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), 请求)
                .await
                .unwrap()
                .unwrap(),
            Err(恢复请求错误::快照无效)
        );
        assert!(is_blocked(&目录, "stale-read").unwrap());
        drop(事件);
        let _ = 控制.关闭().await;
        let _ = std::fs::remove_dir_all(目录);
    }

    #[tokio::test]
    async fn 独立只读取消失权关闭或断连保留持久标记() {
        use crate::codex::goal_unknown_store::{RunningGuard, is_blocked};
        for 模式 in ["cancel", "lease", "closed", "disconnect"] {
            let 目录 = std::env::temp_dir()
                .join(format!("twinny-read-failure-{}-{模式}", std::process::id()));
            std::fs::create_dir_all(&目录).unwrap();
            let win = if 模式 == "disconnect" {
                r#"$q=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/held"}'); exit 3"#
            } else {
                r#"$q=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/held"}'); Start-Sleep -Seconds 1; [Console]::Out.WriteLine((@{id=$q.id;result=@{goal=$null}}|ConvertTo-Json -Compress)); Start-Sleep -Seconds 30"#
            };
            let unix = if 模式 == "disconnect" {
                r#"IFS= read -r q; printf '%s\n' '{"method":"fixture/held"}'; exit 3"#
            } else {
                r#"IFS= read -r q; printf '%s\n' '{"method":"fixture/held"}'; sleep 1; printf '%s\n' '{"id":1,"result":{"goal":null}}'; exec sleep 30"#
            };
            let 进程 = test_app_server(win, unix).await;
            let (连接, 上游) = Codex连接::启动(进程);
            let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
            let 守卫 = RunningGuard::acquire(&目录, "a").unwrap();
            let 副本 = 控制.clone();
            let 路径 = 目录.clone();
            let 请求 = tokio::spawn(async move {
                副本
                    .独立读取目标(&路径, "a".into(), 守卫, Duration::from_secs(4))
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(事件) = 事件.recv().await {
                    if let 目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } = 事件
                        && 值["method"] == "fixture/held"
                    {
                        return;
                    }
                }
                panic!("未收到夹具通知");
            })
            .await
            .unwrap();
            match 模式 {
                "cancel" => 请求.abort(),
                "lease" => {
                    let 锁 = std::fs::read_dir(&目录)
                        .unwrap()
                        .map(|项| 项.unwrap().path())
                        .find(|路径| {
                            路径
                                .file_name()
                                .unwrap()
                                .to_string_lossy()
                                .ends_with(".locktarget.lock")
                        })
                        .unwrap();
                    std::fs::set_times(
                        锁,
                        std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
                    )
                    .unwrap();
                }
                _ => {}
            }
            let 消费 = if 模式 == "closed" {
                drop(事件);
                None
            } else {
                Some(tokio::spawn(async move {
                    while 事件.recv().await.is_some() {}
                }))
            };
            let _ = tokio::time::timeout(Duration::from_secs(6), 请求)
                .await
                .unwrap();
            let _ = 控制.关闭().await;
            if let Some(消费) = 消费 {
                let _ = 消费.await;
            }
            assert!(is_blocked(&目录, "a").unwrap(), "{模式}");
            assert!(RunningGuard::acquire(&目录, "a").is_err());
            let _ = std::fs::remove_dir_all(目录);
        }
    }

    #[tokio::test]
    async fn 独立只读等待审批和消费者屏障后解除持久标记() {
        use crate::codex::goal_unknown_store::{RunningGuard, is_blocked};
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-read-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&目录).unwrap();
        let 进程 = test_app_server(
            r#"$q=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"id":"approval","method":"approve","params":{"threadId":"a"}}'); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.id -ne 'approval'){exit 3}; [Console]::Out.WriteLine('{"method":"fixture/before","params":{"threadId":"a"}}'); [Console]::Out.WriteLine((@{id=$q.id;result=@{goal=$null}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 30"#,
            r#"IFS= read -r q; printf '%s\n' '{"id":"approval","method":"approve","params":{"threadId":"a"}}'; IFS= read -r r; case "$r" in *approval*) ;; *) exit 3 ;; esac; printf '%s\n' '{"method":"fixture/before","params":{"threadId":"a"}}' '{"id":1,"result":{"goal":null}}'; exec sleep 30"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let 守卫 = RunningGuard::acquire(&目录, "a").unwrap();
        let 副本 = 控制.clone();
        let 路径 = 目录.clone();
        let mut 请求 = tokio::spawn(async move {
            副本
                .独立读取目标(&路径, "a".into(), 守卫, Duration::from_secs(5))
                .await
        });
        loop {
            match 事件.recv().await.unwrap() {
                目标控制事件::服务端请求 { 请求, .. } => 控制
                    .回复服务端(请求["id"].clone(), json!({"ok":true}))
                    .await
                    .unwrap(),
                目标控制事件::上游 {
                    事件: AppServerEvent::Notification(值),
                    ..
                } if 值["method"] == "fixture/before" => break,
                _ => {}
            }
        }
        assert!(
            tokio::time::timeout(Duration::from_millis(100), &mut 请求)
                .await
                .is_err()
        );
        assert!(is_blocked(&目录, "a").unwrap());
        let 消费 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(5), 请求)
                .await
                .unwrap()
                .unwrap()
                .unwrap()["goal"],
            Value::Null
        );
        assert!(!is_blocked(&目录, "a").unwrap());
        控制.关闭().await.unwrap();
        消费.await.unwrap();
        let _ = std::fs::remove_dir_all(目录);
    }

    use super::*;
    use crate::codex::app_server::tests::test_app_server;

    async fn 验证异常终态等待轮次响应(超时: bool) {
        let win = if 超时 {
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/received"}'); Start-Sleep -Seconds 60"#
        } else {
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"error","params":{"threadId":"t","turnId":"turn","willRetry":false,"error":{"message":"fatal"}}}'); [Console]::Out.WriteLine('{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"t"}}'); $c=[Console]::In.ReadLine()|ConvertFrom-Json; if($c.id -ne 'approval'){exit 3}; [Console]::Out.WriteLine((@{id=$b.id;result=@{}}|ConvertTo-Json -Compress)); Start-Sleep -Seconds 60"#
        };
        let unix = if 超时 {
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"active"}}}' '{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'; IFS= read -r b; printf '%s\n' '{"method":"fixture/received"}'; exec sleep 60"#
        } else {
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"active"}}}' '{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'; IFS= read -r b; printf '%s\n' '{"method":"error","params":{"threadId":"t","turnId":"turn","willRetry":false,"error":{"message":"fatal"}}}' '{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"t"}}'; IFS= read -r c; case "$c" in *approval*) ;; *) exit 3 ;; esac; printf '%s\n' '{"id":2,"result":{}}'; exec sleep 60"#
        };
        let win = win.replace(
            r#"[Console]::Out.WriteLine('{"method":"turn/started""#,
            r#"$ready=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"turn/started""#,
        );
        let unix = unix.replace(
            r#"}' '{"method":"turn/started""#,
            r#"}'; IFS= read -r ready; printf '%s\n' '{"method":"turn/started""#,
        );
        let 进程 = test_app_server(&win, &unix).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        let mut 启动 = 参数(
            "t",
            "op",
            if 超时 {
                Duration::ZERO
            } else {
                Duration::from_secs(10)
            },
        );
        启动.动作 = 目标操作::获取;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    } => break,
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            连接
                .发送原始(json!({"method":"fixture/start"}))
                .await
                .unwrap();
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::轮次开始 { .. } => break,
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            let 副本 = 控制.clone();
            let 请求 = tokio::spawn(async move {
                副本
                    .轮次请求有序(
                        "req".into(),
                        目标身份 {
                            操作: "op".into(),
                            线程: "t".into(),
                            代次,
                        },
                        "turn".into(),
                        "turn/interrupt".into(),
                        json!({"threadId":"t","turnId":"turn"}),
                        Duration::from_secs(10),
                    )
                    .await
            });
            let (mut 已收到, mut 已响应) = (false, false);
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(v),
                        ..
                    } if v["method"] == "fixture/received" || v["method"] == "error" => {
                        已收到 = true;
                        if 超时 {
                            let (发送, 接收) = oneshot::channel();
                            控制
                                .命令
                                .send(命令::测试设定截止("t".into(), 发送))
                                .await
                                .unwrap();
                            接收.await.unwrap();
                        }
                    }
                    目标控制事件::服务端请求 { 请求, .. } => {
                        assert!(已收到);
                        控制
                            .回复服务端(请求["id"].clone(), json!({"decision":"accept"}))
                            .await
                            .unwrap();
                    }
                    目标控制事件::轮次响应 { 编号, 结果 } => {
                        assert!(已收到);
                        assert_eq!(编号, "req");
                        assert_eq!(结果.is_err(), 超时);
                        已响应 = true;
                    }
                    目标控制事件::失败 { 代码, .. } if 超时 => {
                        assert!(已响应);
                        assert_eq!(代码, 目标失败代码::超时);
                        break;
                    }
                    目标控制事件::上游错误 { 参数, .. } if !超时 => {
                        assert!(已响应);
                        assert_eq!(参数["error"]["message"], "fatal");
                        break;
                    }
                    目标控制事件::结果 { .. }
                    | 目标控制事件::失败 { .. }
                    | 目标控制事件::上游错误 { .. } => panic!("终态顺序或类型错误"),
                    _ => {}
                }
            }
            请求.await.unwrap().unwrap();
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn goal超时先结算在途轮次() {
        验证异常终态等待轮次响应(true).await;
    }

    #[tokio::test]
    async fn 不可重试错误等待在途轮次响应() {
        验证异常终态等待轮次响应(false).await;
    }

    #[tokio::test]
    async fn 终态等待在途轮次请求成功后交付() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -eq 'thread/goal/get') { [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json }; if($b.method -ne 'turn/interrupt'){exit 2}; [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"t","goal":{"threadId":"t","status":"paused"}}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"turn","status":"interrupted"}}}'); [Console]::Out.WriteLine('{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"t"}}'); $c=[Console]::In.ReadLine()|ConvertFrom-Json; if($c.id -ne 'approval'){exit 3}; [Console]::Out.WriteLine((@{id=$b.id;result=@{}}|ConvertTo-Json -Compress)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"active"}}}' '{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'; IFS= read -r b; case "$b" in *thread/goal/get*) printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"t","status":"active"}}}'; IFS= read -r b; shift_dummy=1;; esac; case "$b" in *turn/interrupt*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"thread/goal/updated","params":{"threadId":"t","goal":{"threadId":"t","status":"paused"}}}' '{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"turn","status":"interrupted"}}}' '{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"t"}}'; IFS= read -r c; case "$c" in *approval*) ;; *) exit 3 ;; esac; printf '%s\n' "{\"id\":$((2+${shift_dummy:-0})),\"result\":{}}"; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数("t", "op", Duration::from_secs(10));
        启动.动作 = 目标操作::获取;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            let (mut 快照, mut 开始) = (false, false);
            while !快照 || !开始 {
                match 事件.recv().await.unwrap() {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    } => 快照 = true,
                    目标控制事件::轮次开始 { .. } => 开始 = true,
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            let (屏障, 确认) = oneshot::channel();
            let 副本 = 控制.clone();
            let 请求 = tokio::spawn(async move {
                副本
                    .轮次请求绑定(
                        目标身份 {
                            操作: "op".into(),
                            线程: "t".into(),
                            代次,
                        },
                        "turn".into(),
                        "turn/interrupt".into(),
                        json!({"threadId":"t","turnId":"turn"}),
                        Duration::from_secs(5),
                        屏障,
                    )
                    .await
            });
            let mut 已见完成 = false;
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(通知),
                        ..
                    } if 通知["method"] == "turn/completed" => 已见完成 = true,
                    目标控制事件::服务端请求 { 请求, .. } => {
                        assert!(已见完成);
                        控制
                            .回复服务端(请求["id"].clone(), json!({"decision":"accept"}))
                            .await
                            .unwrap();
                        break;
                    }
                    目标控制事件::结果 { .. } => panic!("轮次请求结算前不能报告 Goal 结果"),
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::结果 { 状态, .. } => {
                        assert_eq!(状态, "paused");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            assert!(请求.await.unwrap().is_ok());
            确认.await.unwrap();
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
    }

    type 测试闸门 = (oneshot::Sender<()>, oneshot::Receiver<()>);
    static 空快照闸门: std::sync::OnceLock<std::sync::Mutex<HashMap<String, 测试闸门>>> =
        std::sync::OnceLock::new();

    fn 注册空快照闸门(线程: &str) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (已到达, 等待到达) = oneshot::channel();
        let (放行, 等待放行) = oneshot::channel();
        assert!(
            空快照闸门
                .get_or_init(Default::default)
                .lock()
                .unwrap()
                .insert(线程.into(), (已到达, 等待放行))
                .is_none()
        );
        (等待到达, 放行)
    }

    pub(super) async fn 等待空快照测试闸门(线程: &str) {
        let 闸门 = 空快照闸门
            .get_or_init(Default::default)
            .lock()
            .unwrap()
            .remove(线程);
        if let Some((已到达, 放行)) = 闸门 {
            let _ = 已到达.send(());
            let _ = 放行.await;
        }
    }

    #[tokio::test]
    async fn 恢复激活响应晚于轮次或目标通知() {
        for 后续 in ["turn", "clear", "conflict"] {
            let 线程 = format!("activation-race-{后续}");
            let 通知 = match 后续 {
                "clear" => format!(
                    r#"{{"method":"thread/goal/cleared","params":{{"threadId":"{线程}"}}}}"#
                ),
                "conflict" => format!(
                    r#"{{"method":"thread/goal/updated","params":{{"threadId":"{线程}","goal":{{"threadId":"{线程}","status":"paused"}}}}}}"#
                ),
                _ => {
                    format!(r#"{{"method":"fixture/after-turn","params":{{"threadId":"{线程}"}}}}"#)
                }
            };
            let 开始通知 = format!(
                r#"{{"method":"turn/started","params":{{"threadId":"{线程}","turn":{{"id":"turn"}}}}}}"#
            );
            let win = format!(
                r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{{id=$a.id;result=@{{goal=@{{threadId='{线程}';status='paused'}}}}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{{id=$b.id;result=@{{goal=@{{threadId='{线程}';status='active'}}}}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine('{开始通知}'); [Console]::Out.WriteLine('{通知}'); Start-Sleep -Seconds 60"#
            );
            let unix = format!(
                r#"IFS= read -r a; printf '%s\n' '{{"id":1,"result":{{"goal":{{"threadId":"{线程}","status":"paused"}}}}}}'; IFS= read -r b; printf '%s\n' '{{"id":2,"result":{{"goal":{{"threadId":"{线程}","status":"active"}}}}}}' '{开始通知}' '{通知}'; exec sleep 60"#
            );
            let 进程 = test_app_server(&win, &unix).await;
            let (连接, 上游) = Codex连接::启动(进程);
            let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
            let mut 启动 = 参数(&线程, "op", Duration::from_secs(5));
            启动.动作 = 目标操作::恢复跟踪;
            let 代次 = 控制.开始带代次(启动).await.unwrap();
            控制
                .恢复请求(
                    线程.clone(),
                    "thread/goal/get".into(),
                    json!({"threadId":线程}),
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            控制.开始恢复激活周期(线程.clone()).await.unwrap();
            let (到达, 放行) = 注册空快照闸门(&线程);
            let 副本 = 控制.clone();
            let 请求线程 = 线程.clone();
            let 请求 = tokio::spawn(async move {
                副本
                    .恢复请求(
                        请求线程.clone(),
                        "thread/goal/set".into(),
                        json!({"threadId":请求线程,"status":"active"}),
                        Duration::from_secs(5),
                    )
                    .await
            });
            tokio::time::timeout(Duration::from_secs(10), async {
                到达.await.unwrap();
                loop {
                    if let 目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } = 事件.recv().await.expect("事件流提前关闭")
                        && 值["method"] == 通知解析方法(后续)
                    {
                        break;
                    }
                }
                放行.send(()).unwrap();
                let 结果 = 请求.await.unwrap();
                if 后续 == "conflict" {
                    assert!(matches!(结果, Err(恢复请求错误::快照无效)));
                } else {
                    assert_eq!(结果.unwrap()["goal"]["status"], "active");
                    let (屏障, _确认) = oneshot::channel();
                    控制
                        .恢复本地绑定(
                            "op".into(),
                            线程.clone(),
                            代次,
                            true,
                            std::sync::Arc::new(|| true),
                            屏障,
                        )
                        .await
                        .unwrap();
                    if 后续 == "clear" {
                        loop {
                            match 事件.recv().await.unwrap() {
                                目标控制事件::结果 { 状态, 目标, .. } => {
                                    assert_eq!(状态, "cleared");
                                    assert!(目标.is_none());
                                    break;
                                }
                                目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                                _ => {}
                            }
                        }
                    }
                }
            })
            .await
            .unwrap();
            let _ = 控制.关闭().await;
        }
    }

    fn 通知解析方法(后续: &str) -> &str {
        match 后续 {
            "clear" => "thread/goal/cleared",
            "conflict" => "thread/goal/updated",
            _ => "fixture/after-turn",
        }
    }

    #[tokio::test]
    async fn 普通读取旧空快照遇到后续通知时回读() {
        let 线程 = "null-race-read";
        let (到达, 放行) = 注册空快照闸门(线程);
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=$null}}|ConvertTo-Json -Compress)); [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"null-race-read","goal":{"threadId":"null-race-read","status":"active"}}}'); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -ne 'thread/goal/get'){exit 2}; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='null-race-read';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":null}}' '{"method":"thread/goal/updated","params":{"threadId":"null-race-read","goal":{"threadId":"null-race-read","status":"active"}}}'; IFS= read -r b; case "$b" in *thread/goal/get*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"null-race-read","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数(线程, "op", Duration::from_secs(5));
        启动.动作 = 目标操作::获取;
        控制.开始(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            到达.await.unwrap();
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::通知,
                        ..
                    } => break,
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            放行.send(()).unwrap();
            loop {
                match 事件.recv().await.unwrap() {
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
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 运行暂停旧空快照遇到后续通知时封存() {
        let 线程 = "null-race-pause";
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='null-race-pause';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=$null}}|ConvertTo-Json -Compress)); [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"null-race-pause","goal":{"threadId":"null-race-pause","status":"active","objective":"new"}}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"null-race-pause","status":"active"}}}'; IFS= read -r b; printf '%s\n' '{"id":2,"result":{"goal":null}}' '{"method":"thread/goal/updated","params":{"threadId":"null-race-pause","goal":{"threadId":"null-race-pause","status":"active","objective":"new"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数(线程, "op", Duration::from_secs(5));
        启动.动作 = 目标操作::获取;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(
                    事件.recv().await,
                    Some(目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    })
                ) {
                    break;
                }
            }
        })
        .await
        .unwrap();
        let (到达, 放行) = 注册空快照闸门(线程);
        let (屏障, _确认) = oneshot::channel();
        let 副本 = 控制.clone();
        let 请求 = tokio::spawn(async move {
            副本
                .运行暂停请求绑定(
                    目标身份 {
                        操作: "op".into(),
                        线程: 线程.into(),
                        代次,
                    },
                    "thread/goal/get".into(),
                    json!({"threadId":线程}),
                    Duration::from_secs(5),
                    std::sync::Arc::new(|| true),
                    屏障,
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            到达.await.unwrap();
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::通知,
                        ..
                    } => break,
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            放行.send(()).unwrap();
            assert!(matches!(请求.await.unwrap(), Err(恢复请求错误::快照无效)));
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::失败 {
                        代码: 目标失败代码::结果未知,
                        结果未知: true,
                        ..
                    } => break,
                    目标控制事件::结果 { .. } => panic!("旧空快照不得覆盖新通知"),
                    _ => {}
                }
            }
            assert!(
                控制
                    .开始(参数(线程, "new-op", Duration::ZERO))
                    .await
                    .is_err()
            );
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 运行暂停确认空快照终止跟踪并封存() {
        let 线程 = "pause-missing";
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='pause-missing';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=$null}}|ConvertTo-Json -Compress)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"pause-missing","status":"active"}}}'; IFS= read -r b; printf '%s\n' '{"id":2,"result":{"goal":null}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数(线程, "op", Duration::from_secs(5));
        启动.动作 = 目标操作::获取;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(
                    事件.recv().await,
                    Some(目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    })
                ) {
                    break;
                }
            }
            let (屏障, _确认) = oneshot::channel();
            assert!(matches!(
                控制
                    .运行暂停请求绑定(
                        目标身份 {
                            操作: "op".into(),
                            线程: 线程.into(),
                            代次
                        },
                        "thread/goal/get".into(),
                        json!({"threadId":线程}),
                        Duration::from_secs(5),
                        std::sync::Arc::new(|| true),
                        屏障
                    )
                    .await,
                Err(恢复请求错误::目标缺失)
            ));
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::失败 {
                        代码: 目标失败代码::缺失,
                        结果未知: true,
                        ..
                    } => break,
                    目标控制事件::结果 { .. } => panic!("不能伪造终态"),
                    _ => {}
                }
            }
            assert!(
                控制
                    .开始(参数(线程, "new-op", Duration::ZERO))
                    .await
                    .is_err()
            );
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 暂停空响应迟到不覆盖已输出的清除终态() {
        let 线程 = "pause-cleared";
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='pause-cleared';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=$null}}|ConvertTo-Json -Compress)); $null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"thread/goal/cleared","params":{"threadId":"pause-cleared"}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"pause-cleared","status":"active"}}}'; IFS= read -r b; printf '%s\n' '{"id":2,"result":{"goal":null}}'; IFS= read -r c; printf '%s\n' '{"method":"thread/goal/cleared","params":{"threadId":"pause-cleared"}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        let mut 启动 = 参数(线程, "op", Duration::from_secs(5));
        启动.动作 = 目标操作::获取;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if matches!(
                    事件.recv().await,
                    Some(目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    })
                ) {
                    break;
                }
            }
            let (到达, 放行) = 注册空快照闸门(线程);
            let (屏障, _确认) = oneshot::channel();
            let 副本 = 控制.clone();
            let 请求 = tokio::spawn(async move {
                副本
                    .运行暂停请求绑定(
                        目标身份 {
                            操作: "op".into(),
                            线程: 线程.into(),
                            代次,
                        },
                        "thread/goal/get".into(),
                        json!({"threadId":线程}),
                        Duration::from_secs(5),
                        std::sync::Arc::new(|| true),
                        屏障,
                    )
                    .await
            });
            到达.await.unwrap();
            连接
                .发送原始(json!({"method":"fixture/release"}))
                .await
                .unwrap();
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::结果 { 状态, .. } => {
                        assert_eq!(状态, "cleared");
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            放行.send(()).unwrap();
            assert!(请求.await.unwrap().is_err());
            assert!(
                tokio::time::timeout(Duration::from_millis(200), async {
                    loop {
                        if matches!(
                            事件.recv().await,
                            Some(目标控制事件::失败 { .. } | 目标控制事件::结果 { .. })
                        ) {
                            return;
                        }
                    }
                })
                .await
                .is_err()
            );
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 终态等待在途轮次请求并在超时时报告未知() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $ready=[Console]::In.ReadLine()|ConvertFrom-Json; if($ready.method -ne 'fixture/ready'){exit 2}; [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -ne 'turn/interrupt'){exit 2}; [Console]::Out.WriteLine('{"method":"thread/goal/updated","params":{"threadId":"t","goal":{"threadId":"t","status":"paused"}}}'); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"turn","status":"interrupted"}}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"active"}}}'; IFS= read -r ready; case "$ready" in *fixture/ready*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'; IFS= read -r b; case "$b" in *turn/interrupt*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"thread/goal/updated","params":{"threadId":"t","goal":{"threadId":"t","status":"paused"}}}' '{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"turn","status":"interrupted"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        let mut 启动 = 参数("t", "op", Duration::from_secs(10));
        启动.动作 = 目标操作::获取;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            let (mut 快照, mut 开始) = (false, false);
            while !快照 || !开始 {
                match 事件.recv().await.unwrap() {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    } => {
                        快照 = true;
                        连接
                            .发送原始(json!({"method":"fixture/ready"}))
                            .await
                            .unwrap();
                    }
                    目标控制事件::轮次开始 { .. } => 开始 = true,
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            let (屏障, 确认) = oneshot::channel();
            let 副本 = 控制.clone();
            let 请求 = tokio::spawn(async move {
                副本
                    .轮次请求绑定(
                        目标身份 {
                            操作: "op".into(),
                            线程: "t".into(),
                            代次,
                        },
                        "turn".into(),
                        "turn/interrupt".into(),
                        json!({"threadId":"t","turnId":"turn"}),
                        Duration::from_secs(1),
                        屏障,
                    )
                    .await
            });
            let mut 已见完成 = false;
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(通知),
                        ..
                    } if 通知["method"] == "turn/completed" => 已见完成 = true,
                    目标控制事件::结果 { .. } => panic!("轮次请求结算前不能报告 Goal 结果"),
                    目标控制事件::失败 { 代码, .. } => {
                        assert!(已见完成);
                        assert_eq!(代码, 目标失败代码::结果未知);
                        break;
                    }
                    _ => {}
                }
            }
            assert!(matches!(请求.await.unwrap(), Err(恢复请求错误::结果未知)));
            确认.await.unwrap();
            assert!(
                控制
                    .开始带代次(参数("t", "again", Duration::from_secs(5)))
                    .await
                    .is_err()
            );
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 失权等待已开始的轮次写入终结() {
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
                "twinny-turn-write-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        std::fs::create_dir(&目录.0).unwrap();
        let 放行 = 目录.0.join("release");
        let 脚本 = r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='write-test';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $ready=[Console]::In.ReadLine()|ConvertFrom-Json; if($ready.method -ne 'fixture/ready'){exit 2}; [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"write-test","turn":{"id":"turn"}}}'); $stream=[Console]::OpenStandardInput(); $buf=New-Object byte[] 4096; $n=0; while($n -lt 4096){$v=$stream.Read($buf,$n,4096-$n); if($v -eq 0){exit 2}; $n += $v}; [Console]::Out.WriteLine('{"method":"fixture/partial"}'); while(!(Test-Path -LiteralPath 'RELEASE')){Start-Sleep -Milliseconds 10}; $reader=[IO.StreamReader]::new($stream); $null=$reader.ReadLine(); [Console]::Out.WriteLine('{"id":2,"result":{"turnId":"turn"}}'); [Console]::Out.WriteLine('{"method":"fixture/late"}'); Start-Sleep -Seconds 60"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"write-test","status":"active"}}}'; IFS= read -r ready; case "$ready" in *fixture/ready*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"turn/started","params":{"threadId":"write-test","turn":{"id":"turn"}}}'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"method":"fixture/partial"}'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r rest; printf '%s\n' '{"id":2,"result":{"turnId":"turn"}}' '{"method":"fixture/late"}'; exec sleep 60"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        let mut 启动 = 参数("write-test", "op", Duration::from_secs(10));
        启动.动作 = 目标操作::获取;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(15), async {
            let (mut 快照, mut 开始) = (false, false);
            while !快照 || !开始 { match 事件.recv().await.unwrap() {
                目标控制事件::目标变化 { 来源: 目标更新来源::快照, .. } => { 快照 = true; 连接.发送原始(json!({"method":"fixture/ready"})).await.unwrap(); },
                目标控制事件::轮次开始 { .. } => 开始 = true,
                目标控制事件::失败 { 原因, .. } => panic!("{原因}"), _ => {}
            }}
            let (屏障, _确认) = oneshot::channel();
            let 副本 = 控制.clone();
            let 请求 = tokio::spawn(async move { 副本.轮次请求绑定(目标身份 { 操作: "op".into(), 线程: "write-test".into(), 代次 }, "turn".into(), "turn/steer".into(), json!({"threadId":"write-test","expectedTurnId":"turn","input":[{"type":"text","text":"x".repeat(2*1024*1024)}]}), Duration::from_secs(10), 屏障).await });
            loop { if let 目标控制事件::上游 { 事件: AppServerEvent::Notification(v), .. } = 事件.recv().await.unwrap() && v["method"] == "fixture/partial" { break; } }
            let 副本 = 控制.clone();
            let mut 停止 = tokio::spawn(async move { 副本.恢复租约失权绑定("op".into(), "write-test".into(), 代次).await });
            assert!(tokio::time::timeout(Duration::from_millis(200), &mut 停止).await.is_err());
            std::fs::write(&放行, "release").unwrap();
            assert!(停止.await.unwrap().unwrap());
            assert!(matches!(请求.await.unwrap(), Err(恢复请求错误::结果未知)));
            loop { if let 目标控制事件::上游 { 事件: AppServerEvent::Notification(v), .. } = 事件.recv().await.unwrap() && v["method"] == "fixture/late" { break; } }
            assert!(控制.开始带代次(参数("write-test", "again", Duration::from_secs(5))).await.is_err());
        }).await.unwrap();
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 停止或失权撤销排队轮次写入() {
        for 绑定失权 in [false, true] {
            struct 临时目录(std::path::PathBuf);
            impl Drop for 临时目录 {
                fn drop(&mut self) {
                    let _ = std::fs::remove_dir_all(&self.0);
                }
            }
            let 名称 = format!(
                "twinny-stop-turn-{}-{}-{绑定失权}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            );
            let 目录 = 临时目录(std::env::temp_dir().join(名称));
            std::fs::create_dir(&目录.0).unwrap();
            let 放行 = 目录.0.join("release");
            let 已读 = 目录.0.join("next");
            let 路径 = 放行.to_string_lossy();
            let 脚本 = r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'); $stream=[Console]::OpenStandardInput(); $buf=New-Object byte[] 4096; $n=0; while($n -lt 4096){$v=$stream.Read($buf,$n,4096-$n); if($v -eq 0){exit 2}; $n += $v}; [Console]::Out.WriteLine('{"method":"fixture/blocked"}'); while(!(Test-Path -LiteralPath 'RELEASE')){Start-Sleep -Milliseconds 10}; $reader=[IO.StreamReader]::new($stream); $null=$reader.ReadLine(); $next=$reader.ReadLine()|ConvertFrom-Json; [IO.File]::WriteAllText('SEEN',$next.method); Start-Sleep -Seconds 60"#.replace("RELEASE", &路径.replace("'", "''")).replace("SEEN", &已读.to_string_lossy().replace("'", "''"));
            let 脚本_unix = r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"active"}}}'; IFS= read -r ready; printf '%s\n' '{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'; dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"method":"fixture/blocked"}'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r rest; IFS= read -r next; case "$next" in *fixture/probe*) printf 'fixture/probe' > 'SEEN';; *) printf 'unexpected' > 'SEEN';; esac; exec sleep 60"#.replace("RELEASE", &路径.replace("'", "'\\''")).replace("SEEN", &已读.to_string_lossy().replace("'", "'\\''"));
            let 进程 = test_app_server(&脚本, &脚本_unix).await;
            let (连接, 上游) = Codex连接::启动带空位(进程);
            let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
            let mut 启动 = 参数("t", "op", Duration::from_secs(40));
            启动.请求超时 = Duration::from_secs(30);
            启动.动作 = 目标操作::获取;
            let 代次 = 控制.开始带代次(启动).await.unwrap();
            tokio::time::timeout(Duration::from_secs(45), async {
                let (mut 快照, mut 开始) = (false, false);
                while !快照 || !开始 {
                    match 事件.recv().await.unwrap() {
                        目标控制事件::目标变化 { 来源: 目标更新来源::快照, .. } => { 快照 = true; 连接.发送原始(json!({"method":"fixture/ready"})).await.unwrap(); },
                        目标控制事件::轮次开始 { .. } => 开始 = true,
                        目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                        _ => {}
                    }
                }
                let 副本 = 连接.clone();
                let 大帧 = tokio::spawn(async move { 副本.发送原始(json!({"id":"block","method":"fixture/block","params":{"payload":"x".repeat(2*1024*1024)}})).await });
                loop {
                    if let 目标控制事件::上游 { 事件: AppServerEvent::Notification(v), .. } = 事件.recv().await.unwrap() && v["method"] == "fixture/blocked" { break; }
                }
                assert!(!大帧.is_finished());
                let (屏障, _确认) = oneshot::channel();
                let (回复, 轮次结果) = oneshot::channel();
                控制.命令.send(命令::轮次请求 { 操作: "op".into(), 线程: "t".into(), 代次, 轮次: "turn".into(), 方法: "turn/interrupt".into(), 参数: json!({"threadId":"t","turnId":"turn"}), 超时: Duration::from_secs(5), 屏障, 回复, 事件编号: None }).await.unwrap();
                let (停止回复, 停止结果) = oneshot::channel();
                let 命令 = if 绑定失权 { 命令::租约失权绑定("op".into(), "t".into(), 代次, 停止回复) } else { 命令::停止("t".into(), 停止回复) };
                控制.命令.send(命令).await.unwrap();
                let (确认回复, 确认结果) = oneshot::channel();
                控制.命令.send(命令::订阅暂停就绪(目标身份 { 操作: "op".into(), 线程: "t".into(), 代次 }, 确认回复)).await.unwrap();
                assert!(确认结果.await.unwrap().is_err());
                std::fs::write(&放行, "release").unwrap();
                大帧.await.unwrap().unwrap();
                连接.发送原始(json!({"method":"fixture/probe"})).await.unwrap();
                while !已读.exists() { tokio::time::sleep(Duration::from_millis(10)).await; }
                assert_eq!(std::fs::read_to_string(&已读).unwrap(), "fixture/probe");
                assert!(停止结果.await.unwrap());
                assert!(matches!(轮次结果.await.unwrap(), Err(恢复请求错误::不可用 | 恢复请求错误::结果未知)));
                assert!(控制.开始带代次(参数("t", "again", Duration::from_secs(5))).await.is_err());
            }).await.unwrap();
            let _ = 控制.关闭().await;
        }
    }

    #[tokio::test]
    async fn 取消已发送轮次请求后迟到响应不影响其他线程() {
        // 快照与 turn/started 相邻时，控制器可能先消费通知并补发一次只读回读。
        // 夹具必须接受该合法顺序，同时保持后续响应编号与真实请求一致。
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -eq 'thread/goal/get') { [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json }; if($b.method -ne 'turn/interrupt'){exit 2}; [Console]::Out.WriteLine('{"method":"test/seen","params":{"threadId":"t"}}'); $c=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$b.id;result=@{}}|ConvertTo-Json -Compress)); [Console]::Out.WriteLine((@{id=$c.id;result=@{goal=@{threadId='u';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"active"}}}' '{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'; IFS= read -r b; case "$b" in *thread/goal/get*) printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"t","status":"active"}}}'; IFS= read -r b; shift_dummy=1;; esac; case "$b" in *turn/interrupt*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"test/seen","params":{"threadId":"t"}}'; IFS= read -r c; printf '%s\n' "{\"id\":$((2+${shift_dummy:-0})),\"result\":{}}" "{\"id\":$((3+${shift_dummy:-0})),\"result\":{\"goal\":{\"threadId\":\"u\",\"status\":\"active\"}}}"; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数("t", "op", Duration::from_secs(10));
        启动.动作 = 目标操作::获取;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            let (mut 快照, mut 开始) = (false, false);
            while !快照 || !开始 {
                match 事件.recv().await.unwrap() {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    } => 快照 = true,
                    目标控制事件::轮次开始 { .. } => 开始 = true,
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            let (屏障, _确认) = oneshot::channel();
            let 副本 = 控制.clone();
            let 请求 = tokio::spawn(async move {
                副本
                    .轮次请求绑定(
                        目标身份 {
                            操作: "op".into(),
                            线程: "t".into(),
                            代次,
                        },
                        "turn".into(),
                        "turn/interrupt".into(),
                        json!({"threadId":"t","turnId":"turn"}),
                        Duration::from_secs(5),
                        屏障,
                    )
                    .await
            });
            loop {
                if let 目标控制事件::上游 {
                    事件: AppServerEvent::Notification(通知),
                    ..
                } = 事件.recv().await.unwrap()
                    && 通知["method"] == "test/seen"
                {
                    break;
                }
            }
            请求.abort();
            loop {
                if let 目标控制事件::失败 { 线程, 代码, .. } = 事件.recv().await.unwrap()
                {
                    assert_eq!(线程, "t");
                    assert_eq!(代码, 目标失败代码::结果未知);
                    break;
                }
            }
            assert!(
                控制
                    .开始带代次(参数("t", "again", Duration::from_secs(5)))
                    .await
                    .is_err()
            );
            let mut 其他 = 参数("u", "other", Duration::from_secs(5));
            其他.动作 = 目标操作::获取;
            控制.开始带代次(其他).await.unwrap();
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::目标变化 {
                        线程,
                        来源: 目标更新来源::快照,
                        ..
                    } if 线程 == "u" => break,
                    目标控制事件::失败 { 线程, 原因, .. } if 线程 == "u" => {
                        panic!("{原因}")
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 绑定轮次请求在审批和通知之间按序交付() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -eq 'thread/goal/get') { [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json }; if($b.method -ne 'turn/steer'){exit 2}; [Console]::Out.WriteLine('{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"t"}}'); $c=[Console]::In.ReadLine()|ConvertFrom-Json; if($c.id -ne 'approval'){exit 3}; [Console]::Out.WriteLine((@{id=$b.id;result=@{turnId='turn'}}|ConvertTo-Json -Compress)); [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"turn","status":"completed"}}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"active"}}}' '{"method":"turn/started","params":{"threadId":"t","turn":{"id":"turn"}}}'; IFS= read -r b; case "$b" in *thread/goal/get*) printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"t","status":"active"}}}'; IFS= read -r b; shift_dummy=1;; esac; case "$b" in *turn/steer*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":"approval","method":"item/commandExecution/requestApproval","params":{"threadId":"t"}}'; IFS= read -r c; case "$c" in *approval*) ;; *) exit 3 ;; esac; printf '%s\n' "{\"id\":$((2+${shift_dummy:-0})),\"result\":{\"turnId\":\"turn\"}}" '{"method":"turn/completed","params":{"threadId":"t","turn":{"id":"turn","status":"completed"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数("t", "op", Duration::from_secs(10));
        启动.动作 = 目标操作::获取;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            let (mut 目标已确认, mut 轮次已开始) = (false, false);
            while !目标已确认 || !轮次已开始 {
                match 事件.recv().await.unwrap() {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    } => 目标已确认 = true,
                    目标控制事件::轮次开始 { 轮次, .. } if 轮次 == "turn" => {
                        轮次已开始 = true
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            let (屏障, _确认) = oneshot::channel();
            assert!(matches!(
                控制
                    .轮次请求绑定(
                        目标身份 {
                            操作: "op".into(),
                            线程: "t".into(),
                            代次
                        },
                        "old".into(),
                        "turn/interrupt".into(),
                        json!({"threadId":"t","turnId":"old"}),
                        Duration::from_secs(5),
                        屏障
                    )
                    .await,
                Err(恢复请求错误::不可用)
            ));
            let (屏障, 确认) = oneshot::channel();
            let 副本 = 控制.clone();
            let 请求 = tokio::spawn(async move {
                let 结果 = 副本
                    .轮次请求绑定(
                        目标身份 {
                            操作: "op".into(),
                            线程: "t".into(),
                            代次,
                        },
                        "turn".into(),
                        "turn/steer".into(),
                        json!({"threadId":"t","expectedTurnId":"turn","input":[]}),
                        Duration::from_secs(5),
                        屏障,
                    )
                    .await;
                (结果, 确认.await)
            });
            let mut 审批 = false;
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::服务端请求 { 请求, .. } => {
                        assert_eq!(请求["id"], "approval");
                        控制
                            .回复服务端(json!("approval"), json!({"decision":"accept"}))
                            .await
                            .unwrap();
                        审批 = true;
                    }
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(通知),
                        ..
                    } if 通知["method"] == "turn/completed" => break,
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
            let (结果, 确认结果) = 请求.await.unwrap();
            assert!(审批);
            assert_eq!(结果.unwrap()["turnId"], "turn");
            确认结果.unwrap();
            let (屏障, _) = oneshot::channel();
            assert!(matches!(
                控制
                    .轮次请求绑定(
                        目标身份 {
                            操作: "op".into(),
                            线程: "t".into(),
                            代次
                        },
                        "turn".into(),
                        "turn/interrupt".into(),
                        json!({"threadId":"t","turnId":"turn"}),
                        Duration::from_secs(5),
                        屏障
                    )
                    .await,
                Err(恢复请求错误::不可用)
            ));
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 连续短轮次输出诊断但保留活动目标() {
        let mut 路由 = 目标事件路由::default();
        路由.开始跟踪("t").unwrap();
        路由.处理通知(&json!({"method":"thread/goal/updated","params":{"threadId":"t","goal":{"threadId":"t","status":"active"}}})).unwrap();
        for 轮次 in ["one", "two", "three"] {
            路由
                .处理通知(
                    &json!({"method":"turn/started","params":{"threadId":"t","turn":{"id":轮次}}}),
                )
                .unwrap();
            路由.处理通知(&json!({"method":"turn/completed","params":{"threadId":"t","turn":{"id":轮次,"status":"completed"}}})).unwrap();
        }
        let mut 活动 = HashMap::from([(
            "t".into(),
            运行中 {
                暂停就绪: tokio::sync::watch::channel(true).0,
                租约检查: None,
                操作: "op".into(),
                代次: 1,
                截止: None,
                已响应: true,
                最近快照相关通知序号: 0,
                最近目标通知序号: 0,
                请求超时: Duration::from_secs(1),
                补充回读次数: 0,
                恢复准备中: false,
                待派发: false,
                完成超时: Duration::ZERO,
                恢复请求中: false,
                清除请求中: false,
                恢复回复: None,
                恢复屏障: None,
                恢复取消: None,
                请求取消: None,
                激活周期已开始: false,
                激活写入已发: false,
            },
        )]);
        let (发送, 接收) = mpsc::channel(8);
        let 发送 = 事件发送器::新建(发送);
        let mut 接收 = 目标事件接收器::新建(接收, &发送);
        let mut 不确定 = HashSet::new();
        assert!(输出(&mut 活动, &mut 不确定, &mut 路由, &发送, "t", false));
        assert!(
            matches!(接收.recv().await, Some(目标控制事件::短轮次诊断 { 操作, 线程, 最近轮次 }) if 操作 == "op" && 线程 == "t" && 最近轮次.len() == 3)
        );
        assert_eq!(路由.获取("t").unwrap().目标状态(), Some("active"));
        assert!(活动.contains_key("t"));
        assert!(输出(&mut 活动, &mut 不确定, &mut 路由, &发送, "t", false));
        assert!(接收.is_empty());
    }

    #[tokio::test]
    async fn 登记确认前不发请求且取消后封存线程() {
        let 进程 = test_app_server(
            r#"$null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"test/request-received"}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"method":"test/request-received"}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数("a", "op", Duration::ZERO);
        启动.动作 = 目标操作::获取;
        let 准备参数 = 目标准备参数 {
            启动,
            恢复参数: json!({"threadId":"a","model":"m","modelProvider":"p"}),
            设置参数: json!({"threadId":"a","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}}),
            模型: "m".into(),
            供应商: "p".into(),
            强度: None,
            复用已加载: false,
        };
        let (登记, 等待登记) = oneshot::channel();
        let 准备控制 = 控制.clone();
        let 任务 = tokio::spawn(async move {
            准备控制.准备并派发已登记(准备参数, 登记).await
        });
        let (代次, 确认) = tokio::time::timeout(Duration::from_secs(5), 等待登记)
            .await
            .unwrap()
            .unwrap();
        assert!(代次 > 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(200), 事件.recv())
                .await
                .is_err()
        );
        drop(确认);
        assert!(任务.await.unwrap().is_err());
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut 再次启动 = 参数("a", "next", Duration::ZERO);
                再次启动.动作 = 目标操作::准备;
                match 控制.开始带代次(再次启动).await {
                    Err(错误) if 错误.contains("上游执行结果未知") => break,
                    Err(_) => tokio::task::yield_now().await,
                    Ok(_) => panic!("取消登记后不得允许新跟踪"),
                }
            }
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 启动确认已送达但未读取时取消仍封存线程() {
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let 消费 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let mut 启动 = 参数("a", "op", Duration::ZERO);
        启动.动作 = 目标操作::准备;
        let (确认, 任务) = 控制.启动准备守卫(启动);
        任务.await.unwrap();
        drop(确认);
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut 再次启动 = 参数("a", "next", Duration::ZERO);
                再次启动.动作 = 目标操作::准备;
                match 控制.开始带代次(再次启动).await {
                    Err(错误) if 错误.contains("上游执行结果未知") => break,
                    Err(_) => tokio::task::yield_now().await,
                    Ok(_) => panic!("被取消的准备不得允许新跟踪"),
                }
            }
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
        let _ = 消费.await;
    }

    #[tokio::test]
    async fn 已加载线程须核对身份配置和空闲状态后才派发() {
        for (状态, 模型, 供应商, 强度, 工作目录, 应成功) in [
            ("idle", "m", "p", "high", "work", true),
            ("active", "m", "p", "high", "work", false),
            ("idle", "other", "p", "high", "work", false),
            ("idle", "m", "other", "high", "work", false),
            ("idle", "m", "p", "low", "work", false),
            ("idle", "m", "p", "high", "other", false),
        ] {
            let win = format!(
                r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; if($a.method -ne 'thread/read'){{exit 2}}; [Console]::Out.WriteLine((@{{id=$a.id;result=@{{thread=@{{id='a';model='{模型}';modelProvider='{供应商}';reasoningEffort='{强度}';cwd='{工作目录}';status=@{{type='{状态}'}}}}}}}}|ConvertTo-Json -Compress -Depth 10)); while($b=[Console]::In.ReadLine()|ConvertFrom-Json) {{ if($b.method -eq 'thread/goal/get'){{$r=@{{goal=@{{threadId='a';status='blocked'}}}}}} else {{$r=@{{}}}}; [Console]::Out.WriteLine((@{{id=$b.id;result=$r}}|ConvertTo-Json -Compress -Depth 10)) }}"#
            );
            let unix = format!(
                r#"IFS= read -r a; case "$a" in *thread/read*) ;; *) exit 2 ;; esac; printf '%s\n' '{{"id":1,"result":{{"thread":{{"id":"a","model":"{模型}","modelProvider":"{供应商}","reasoningEffort":"{强度}","cwd":"{工作目录}","status":{{"type":"{状态}"}}}}}}}}'; IFS= read -r b; printf '%s\n' '{{"id":2,"result":{{}}}}'; IFS= read -r c; printf '%s\n' '{{"id":3,"result":{{}}}}'; IFS= read -r d; printf '%s\n' '{{"id":4,"result":{{"goal":{{"threadId":"a","status":"blocked"}}}}}}'; exec sleep 60"#
            );
            let 进程 = test_app_server(&win, &unix).await;
            let (连接, 上游) = Codex连接::启动(进程);
            let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
            let 消费 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
            let mut 启动 = 参数("a", "op", Duration::ZERO);
            启动.动作 = 目标操作::获取;
            let 参数 = 目标准备参数 {
                启动,
                恢复参数: json!({"threadId":"a","cwd":"work","model":"m","modelProvider":"p"}),
                设置参数: json!({"threadId":"a","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":"high"}}}),
                模型: "m".into(),
                供应商: "p".into(),
                强度: Some("high".into()),
                复用已加载: true,
            };
            let 结果 = tokio::time::timeout(Duration::from_secs(5), 控制.准备并派发(参数))
                .await
                .unwrap();
            assert_eq!(
                结果.is_ok(),
                应成功,
                "{状态}/{模型}/{供应商}/{强度}/{工作目录}: {结果:?}"
            );
            let _ = 控制.关闭().await;
            let _ = 消费.await;
        }
    }

    #[tokio::test]
    async fn 编排先恢复并设置再读取目标() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; if($a.method -ne 'thread/resume'){exit 2}; [Console]::Out.WriteLine((@{id=$a.id;result=@{thread=@{id='a'};model='m';modelProvider='p'}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -ne 'thread/settings/update' -or $b.params.model -ne 'm'){exit 3}; [Console]::Out.WriteLine((@{id=$b.id;result=@{}}|ConvertTo-Json -Compress)); $c=[Console]::In.ReadLine()|ConvertFrom-Json; if($c.method -ne 'thread/settings/update' -or $c.params.collaborationMode.mode -ne 'default'){exit 4}; [Console]::Out.WriteLine((@{id=$c.id;result=@{}}|ConvertTo-Json -Compress)); $d=[Console]::In.ReadLine()|ConvertFrom-Json; if($d.method -ne 'thread/goal/get'){exit 5}; [Console]::Out.WriteLine((@{id=$d.id;result=@{goal=@{threadId='a';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *thread/resume*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":1,"result":{"thread":{"id":"a"},"model":"m","modelProvider":"p"}}'; IFS= read -r b; case "$b" in *thread/settings/update*'"model":"m"'*) ;; *) exit 3 ;; esac; printf '%s\n' '{"id":2,"result":{}}'; IFS= read -r c; case "$c" in *thread/settings/update*collaborationMode*) ;; *) exit 4 ;; esac; printf '%s\n' '{"id":3,"result":{}}'; IFS= read -r d; case "$d" in *thread/goal/get*) ;; *) exit 5 ;; esac; printf '%s\n' '{"id":4,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let 消费 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let mut 启动 = 参数("a", "op", Duration::ZERO);
        启动.动作 = 目标操作::获取;
        let 参数 = 目标准备参数 {
            启动,
            恢复参数: json!({"threadId":"a","model":"m","modelProvider":"p"}),
            设置参数: json!({"threadId":"a","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}}),
            模型: "m".into(),
            供应商: "p".into(),
            强度: None,
            复用已加载: false,
        };
        tokio::time::timeout(Duration::from_secs(5), 控制.准备并派发(参数))
            .await
            .unwrap()
            .unwrap();
        let _ = 控制.关闭().await;
        let _ = 消费.await;
    }

    #[tokio::test]
    async fn 非默认模式不得开始目标准备() {
        let 进程 = test_app_server(
            r#"$null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"test/request-received"}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"method":"test/request-received"}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数("a", "op", Duration::ZERO);
        启动.动作 = 目标操作::获取;
        let 参数 = 目标准备参数 {
            启动,
            恢复参数: json!({"threadId":"a","model":"m","modelProvider":"p"}),
            设置参数: json!({"threadId":"a","collaborationMode":{"mode":"plan","settings":{"model":"m","reasoning_effort":null}}}),
            模型: "m".into(),
            供应商: "p".into(),
            强度: None,
            复用已加载: false,
        };
        assert!(控制.准备并派发(参数).await.is_err());
        assert!(
            tokio::time::timeout(Duration::from_millis(200), 事件.recv())
                .await
                .is_err()
        );
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 设置不支持时不得派发目标() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;result=@{thread=@{id='a'};model='m';modelProvider='p';reasoningEffort=$null}}|ConvertTo-Json -Compress -Depth 10)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$b.id;error=@{code=-32601;message='not found'}}|ConvertTo-Json -Compress)); $c=[Console]::In.ReadLine(); if($null -ne $c){[Console]::Out.WriteLine('{"method":"test/unexpected"}')}; Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"result":{"thread":{"id":"a"},"model":"m","modelProvider":"p","reasoningEffort":null}}'; IFS= read -r b; printf '%s\n' '{"id":2,"error":{"code":-32601,"message":"not found"}}'; if IFS= read -r c; then printf '%s\n' '{"method":"test/unexpected"}'; fi; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let (通知发送, mut 通知接收) = mpsc::channel(1);
        let 消费 = tokio::spawn(async move {
            while let Some(事件) = 事件.recv().await {
                if let 目标控制事件::上游 {
                    事件: AppServerEvent::Notification(值),
                    ..
                } = 事件
                    && 值["method"] == "test/unexpected"
                {
                    let _ = 通知发送.send(()).await;
                }
            }
        });
        let mut 启动 = 参数("a", "op", Duration::ZERO);
        启动.动作 = 目标操作::获取;
        let 准备参数 = 目标准备参数 {
            启动,
            恢复参数: json!({"threadId":"a","model":"m","modelProvider":"p"}),
            设置参数: json!({"threadId":"a","collaborationMode":{"mode":"default","settings":{"model":"m","reasoning_effort":null}}}),
            模型: "m".into(),
            供应商: "p".into(),
            强度: None,
            复用已加载: false,
        };
        let 错误 = tokio::time::timeout(Duration::from_secs(5), 控制.准备并派发(准备参数))
            .await
            .unwrap()
            .unwrap_err();
        assert!(错误.contains("not supported"), "{错误}");
        assert!(
            tokio::time::timeout(Duration::from_millis(250), 通知接收.recv())
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let mut 再次启动 = 参数("a", "next", Duration::ZERO);
                再次启动.动作 = 目标操作::准备;
                match 控制.开始带代次(再次启动).await {
                    Err(错误) if 错误.contains("上游执行结果未知") => break,
                    Err(_) => tokio::task::yield_now().await,
                    Ok(_) => panic!("设置失败后不得允许新跟踪"),
                }
            }
        })
        .await
        .unwrap();
        let _ = 控制.关闭().await;
        let _ = 消费.await;
    }

    #[tokio::test]
    async fn 准备投影后按代次派发目标() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; if($a.method -ne 'thread/resume'){exit 2}; [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"early"}}}'); $ready=[Console]::In.ReadLine()|ConvertFrom-Json; if($ready.method -ne 'fixture/release'){exit 4}; [Console]::Out.WriteLine((@{id=$a.id;result=@{}}|ConvertTo-Json -Compress)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -ne 'thread/goal/get'){exit 3}; [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='a';status='blocked'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *thread/resume*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"early"}}}'; IFS= read -r ready; case "$ready" in *fixture/release*) ;; *) exit 4 ;; esac; printf '%s\n' '{"id":1,"result":{}}'; IFS= read -r b; case "$b" in *thread/goal/get*) ;; *) exit 3 ;; esac; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        let mut 启动 = 参数("a", "op", Duration::ZERO);
        启动.动作 = 目标操作::准备;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        assert!(
            控制
                .派发目标("op".into(), "a".into(), 代次 + 1, 目标操作::获取)
                .await
                .is_err()
        );
        let (屏障, 确认) = oneshot::channel();
        assert!(
            控制
                .准备请求(
                    目标身份 {
                        操作: "op".into(),
                        线程: "a".into(),
                        代次: 代次 + 1
                    },
                    "thread/resume".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(5),
                    屏障
                )
                .await
                .is_err()
        );
        drop(确认);
        let (屏障, 确认) = oneshot::channel();
        let 准备控制 = 控制.clone();
        let 请求 = tokio::spawn(async move {
            准备控制
                .准备请求(
                    目标身份 {
                        操作: "op".into(),
                        线程: "a".into(),
                        代次,
                    },
                    "thread/resume".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(5),
                    屏障,
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(事件) = 事件.recv().await {
                if matches!(事件, 目标控制事件::轮次开始 { 轮次, .. } if 轮次 == "early")
                {
                    return;
                }
            }
            panic!("控制器提前关闭");
        })
        .await
        .unwrap();
        assert!(
            控制
                .派发目标("op".into(), "a".into(), 代次, 目标操作::获取)
                .await
                .is_err()
        );
        连接
            .发送原始(json!({"method":"fixture/release"}))
            .await
            .unwrap();
        assert!(请求.await.unwrap().is_ok());
        let 消费屏障 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        确认.await.unwrap();
        控制
            .派发目标("op".into(), "a".into(), 代次, 目标操作::获取)
            .await
            .unwrap();
        assert!(
            控制
                .派发目标("op".into(), "a".into(), 代次, 目标操作::获取)
                .await
                .is_err()
        );
        let _ = 控制.关闭().await;
        let _ = 消费屏障.await;
    }

    #[tokio::test]
    async fn 设置方法不支持后允许恢复核验() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; if($a.method -ne 'thread/settings/update'){exit 2}; [Console]::Out.WriteLine((@{id=$a.id;error=@{code=-32601;message='not found'}}|ConvertTo-Json -Compress)); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.method -ne 'thread/resume'){exit 3}; [Console]::Out.WriteLine((@{id=$b.id;result=@{model='expected'}}|ConvertTo-Json -Compress)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *thread/settings/update*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":1,"error":{"code":-32601,"message":"not found"}}'; IFS= read -r b; case "$b" in *thread/resume*) ;; *) exit 3 ;; esac; printf '%s\n' '{"id":2,"result":{"model":"expected"}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数("a", "op", Duration::ZERO);
        启动.动作 = 目标操作::准备;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        let 消费 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let (屏障, 确认) = oneshot::channel();
        assert!(matches!(
            控制
                .准备请求(
                    目标身份 {
                        操作: "op".into(),
                        线程: "a".into(),
                        代次
                    },
                    "thread/settings/update".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(5),
                    屏障
                )
                .await,
            Err(恢复请求错误::不支持)
        ));
        确认.await.unwrap();
        let (屏障, 确认) = oneshot::channel();
        let 值 = 控制
            .准备请求(
                目标身份 {
                    操作: "op".into(),
                    线程: "a".into(),
                    代次,
                },
                "thread/resume".into(),
                json!({"threadId":"a"}),
                Duration::from_secs(5),
                屏障,
            )
            .await
            .unwrap();
        确认.await.unwrap();
        assert_eq!(值["model"], "expected");
        let _ = 控制.关闭().await;
        let _ = 消费.await;
    }

    #[tokio::test]
    async fn 准备请求被拒绝后不能派发目标() {
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$a.id;error=@{code=-32603;message='rejected'}}|ConvertTo-Json -Compress)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; printf '%s\n' '{"id":1,"error":{"code":-32603,"message":"rejected"}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数("a", "op", Duration::ZERO);
        启动.动作 = 目标操作::准备;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        let (屏障, 确认) = oneshot::channel();
        let 消费 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        assert!(matches!(
            控制
                .准备请求(
                    目标身份 {
                        操作: "op".into(),
                        线程: "a".into(),
                        代次
                    },
                    "thread/resume".into(),
                    json!({"threadId":"a"}),
                    Duration::from_secs(5),
                    屏障
                )
                .await,
            Err(恢复请求错误::拒绝)
        ));
        确认.await.unwrap();
        assert!(
            控制
                .派发目标("op".into(), "a".into(), 代次, 目标操作::获取)
                .await
                .is_err()
        );
        let _ = 控制.关闭().await;
        let _ = 消费.await;
    }

    #[tokio::test]
    async fn 恢复失权后租约引用等待已派发写入终结() {
        let mut 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (进入, 已进入) = oneshot::channel();
        let (放行, 等待放行) = oneshot::channel();
        进程.写入等待测试钩子 = Some((进入, 等待放行));
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        let mut 参数 = 参数("a", "op", Duration::ZERO);
        参数.动作 = 目标操作::恢复跟踪;
        let 代次 = 控制.开始带代次(参数).await.unwrap();
        let 租约 = std::sync::Arc::new(());
        let 弱引用 = std::sync::Arc::downgrade(&租约);
        let 检查: std::sync::Arc<dyn Fn() -> bool + Send + Sync> = std::sync::Arc::new(move || {
            let _ = &租约;
            true
        });
        let (屏障, _确认) = oneshot::channel();
        let 请求控制 = 控制.clone();
        let 请求 = tokio::spawn(async move {
            请求控制
                .恢复请求绑定(
                    目标身份 {
                        操作: "op".into(),
                        线程: "a".into(),
                        代次,
                    },
                    "thread/resume".into(),
                    json!({"threadId":"a", "config":{"payload":"x".repeat(2 * 1024 * 1024)}}),
                    Duration::from_secs(10),
                    检查,
                    屏障,
                )
                .await
        });
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            控制
                .恢复租约失权绑定("op".into(), "a".into(), 代次)
                .await
                .unwrap()
        );
        assert!(matches!(请求.await.unwrap(), Err(恢复请求错误::租约失权)));
        let 关闭控制 = 控制.clone();
        let 关闭 = tokio::spawn(async move { 关闭控制.关闭().await });
        tokio::time::timeout(Duration::from_secs(5), 已进入)
            .await
            .unwrap()
            .unwrap();
        assert!(弱引用.upgrade().is_some());
        放行.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while 弱引用.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let _ = 关闭.await;
    }

    #[tokio::test]
    async fn 事件屏障等待前序事件被消费() {
        let (发送, 接收) = mpsc::channel(4);
        let 发送 = 事件发送器::新建(发送);
        let mut 接收 = 目标事件接收器::新建(接收, &发送);
        发送
            .try_send(目标控制事件::轮次开始 {
                操作: "op".into(),
                线程: "a".into(),
                轮次: "turn".into(),
            })
            .unwrap();
        let (确认, mut 等待) = oneshot::channel();
        发送.屏障(确认).unwrap();
        assert!(matches!(
            接收.recv().await,
            Some(目标控制事件::轮次开始 { .. })
        ));
        assert!(matches!(
            等待.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(20), 接收.recv())
                .await
                .is_err()
        );
        assert!(等待.await.is_ok());
    }

    #[tokio::test]
    async fn 事件队列按字节背压且消费后回收额度() {
        let (发送, 接收) = mpsc::channel(8);
        let 发送 = 事件发送器::新建(发送);
        let mut 接收 = 目标事件接收器::新建(接收, &发送);
        let 大消息 = || 目标控制事件::上游 {
            序号: 1,
            操作: None,
            线程: Some("t".into()),
            事件: AppServerEvent::Notification(json!({
                "method": "test/large",
                "params": {"payload": "x".repeat(5 * 1024 * 1024)}
            })),
        };
        发送.try_send(大消息()).unwrap();
        assert!(发送.try_send(大消息()).is_err());
        assert!(matches!(接收.recv().await, Some(目标控制事件::上游 { .. })));
        发送.try_send(大消息()).unwrap();
    }

    #[tokio::test]
    async fn 未知恢复仅在官方线程空闲且目标存在时解除标记() {
        use super::super::goal_unknown_store::{RunningGuard, is_blocked};
        use sha2::{Digest, Sha256};

        let 目录 = std::env::temp_dir().join(format!(
            "twinny-goal-reconcile-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 初始守卫 = RunningGuard::acquire(&目录, "t").unwrap();
        let 锁 = 目录.join(format!(
            "twinny-goal-running-{:x}.locktarget.lock",
            Sha256::digest(b"t")
        ));
        std::fs::set_times(
            &锁,
            std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
        )
        .unwrap();
        drop(初始守卫);
        assert!(is_blocked(&目录, "t").unwrap());
        assert!(锁.is_dir());
        let 进程 = test_app_server(
            r#"$线程读取请求=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$线程读取请求.id;result=@{thread=@{id='t';status=@{type='notLoaded'};turns=@(@{id='turn';status='interrupted'})}}}|ConvertTo-Json -Compress -Depth 10)); $目标读取请求=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$目标读取请求.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r thread_read_request; printf '%s\n' '{"id":1,"result":{"thread":{"id":"t","status":{"type":"notLoaded"},"turns":[{"id":"turn","status":"interrupted"}]}}}'; IFS= read -r goal_read_request; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"t","status":"active"}}}'; exec sleep 60"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let 守卫 = RunningGuard::acquire_existing_for_reconciliation(&目录, "t").unwrap();
        let (结果, 恢复守卫) = tokio::time::timeout(
            Duration::from_secs(5),
            控制.核对恢复状态(&目录, "t".into(), 守卫, Duration::from_secs(5)),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(结果["thread"]["status"]["type"], "notLoaded");
        assert_eq!(结果["goal"]["status"], "active");
        assert!(is_blocked(&目录, "t").unwrap());
        let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        assert!(matches!(控制.关闭().await, Ok(())));
        消费者.await.unwrap();
        drop(恢复守卫);
        assert!(is_blocked(&目录, "t").unwrap());
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 未知恢复遇到活动轮次或缺失目标时保留标记() {
        use super::super::goal_unknown_store::{RunningGuard, is_blocked};

        async fn 运行反例(windows_script: &str, unix_script: &str) {
            let 目录 = std::env::temp_dir().join(format!(
                "twinny-goal-reconcile-reject-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir(&目录).unwrap();
            drop(RunningGuard::acquire(&目录, "t").unwrap());
            let 进程 = test_app_server(windows_script, unix_script).await;
            let (连接, 上游) = Codex连接::启动(进程);
            let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
            let 消费者 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
            let 守卫 = RunningGuard::acquire_existing_for_reconciliation(&目录, "t").unwrap();
            assert!(
                tokio::time::timeout(
                    Duration::from_secs(5),
                    控制.核对恢复状态(&目录, "t".into(), 守卫, Duration::from_secs(5)),
                )
                .await
                .unwrap()
                .is_err()
            );
            assert!(is_blocked(&目录, "t").unwrap());
            assert!(matches!(控制.关闭().await, Ok(())));
            消费者.await.unwrap();
            std::fs::remove_dir_all(目录).unwrap();
        }

        运行反例(
            r#"$线程读取请求=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$线程读取请求.id;result=@{thread=@{id='t';status=@{type='notLoaded'};turns=@(@{id='turn';status='inProgress'})}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r thread_read_request; printf '%s\n' '{"id":1,"result":{"thread":{"id":"t","status":{"type":"notLoaded"},"turns":[{"id":"turn","status":"inProgress"}]}}}'; exec sleep 60"#,
        )
        .await;
        运行反例(
            r#"$线程读取请求=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$线程读取请求.id;result=@{thread=@{id='t';status=@{type='notLoaded'};turns=@(@{id='turn';status='interrupted'})}}}|ConvertTo-Json -Compress -Depth 10)); $目标读取请求=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$目标读取请求.id;result=@{goal=$null}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r thread_read_request; printf '%s\n' '{"id":1,"result":{"thread":{"id":"t","status":{"type":"notLoaded"},"turns":[{"id":"turn","status":"interrupted"}]}}}'; IFS= read -r goal_read_request; printf '%s\n' '{"id":2,"result":{"goal":null}}'; exec sleep 60"#,
        )
        .await;
        运行反例(
            r#"$线程读取请求=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$线程读取请求.id;result=@{thread=@{id='t';status=@{type='notLoaded'};turns=@(@{id='turn';status='interrupted'})}}}|ConvertTo-Json -Compress -Depth 10)); $目标读取请求=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$目标读取请求.id;result=@{goal=@{threadId='t';status='unexpected'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r thread_read_request; printf '%s\n' '{"id":1,"result":{"thread":{"id":"t","status":{"type":"notLoaded"},"turns":[{"id":"turn","status":"interrupted"}]}}}'; IFS= read -r goal_read_request; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"t","status":"unexpected"}}}'; exec sleep 60"#,
        )
        .await;
        运行反例(
            r#"$线程读取请求=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$线程读取请求.id;result=@{thread=@{id='t';status=@{type='notLoaded'};turns=@(@{id='turn';status='interrupted'})}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine('{"method":"turn/started","params":{"threadId":"t","turn":{"id":"new-turn"}}}'); $目标读取请求=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$目标读取请求.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r thread_read_request; printf '%s\n' '{"id":1,"result":{"thread":{"id":"t","status":{"type":"notLoaded"},"turns":[{"id":"turn","status":"interrupted"}]}}}' '{"method":"turn/started","params":{"threadId":"t","turn":{"id":"new-turn"}}}'; IFS= read -r goal_read_request; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"t","status":"active"}}}'; exec sleep 60"#,
        )
        .await;
    }

    #[tokio::test]
    async fn 真实恢复资源拒绝已停止操作的状态写入() {
        use crate::codex::{goal_resume::恢复资源, goal_resume_store::读取状态};
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-resume-permit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&目录).unwrap();
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数("a", "op", Duration::ZERO);
        启动.动作 = 目标操作::恢复跟踪;
        let 代次 = 控制.开始带代次(启动).await.unwrap();
        let 资源 =
            恢复资源::获取(目录.clone(), "a".into(), "op".into(), 代次, 控制.clone()).unwrap();
        资源.写入标记(Some(42.0)).await.unwrap();
        assert_eq!(读取状态(&目录).unwrap().标记("a").unwrap(), Some(42.0));
        assert!(控制.结束跟踪("a".into()).await.unwrap());
        assert!(资源.写入标记(Some(43.0)).await.is_err());
        assert_eq!(读取状态(&目录).unwrap().标记("a").unwrap(), Some(42.0));
        drop(资源);
        let _ = 控制.关闭().await;
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 状态写入许可拒绝旧代次并阻止跟踪越过未结束写入() {
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        let mut 参数a = 参数("a", "op", Duration::ZERO);
        参数a.动作 = 目标操作::恢复跟踪;
        let 代次 = 控制.开始带代次(参数a).await.unwrap();
        assert!(
            控制
                .预留状态写入("old".into(), "a".into(), 代次)
                .await
                .is_err()
        );
        assert!(
            控制
                .预留状态写入("op".into(), "a".into(), 代次 + 1)
                .await
                .is_err()
        );
        let 许可 = 控制
            .预留状态写入("op".into(), "a".into(), 代次)
            .await
            .unwrap();
        assert!(
            控制
                .预留状态写入("op".into(), "a".into(), 代次)
                .await
                .is_err()
        );
        assert!(控制.结束跟踪("a".into()).await.unwrap());
        let mut 下个 = 参数("a", "next", Duration::ZERO);
        下个.动作 = 目标操作::恢复跟踪;
        assert_eq!(
            控制.开始带代次(下个).await.unwrap_err(),
            "此线程仍有状态写入未结束"
        );
        drop(许可);
        assert!(
            控制
                .预留状态写入("op".into(), "a".into(), 代次)
                .await
                .is_err()
        );
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 恢复失权只封存匹配操作和代次() {
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        let mut a = 参数("a", "op-a", Duration::ZERO);
        a.动作 = 目标操作::恢复跟踪;
        let 代次 = 控制.开始带代次(a).await.unwrap();
        let mut b = 参数("b", "op-b", Duration::ZERO);
        b.动作 = 目标操作::恢复跟踪;
        let 另一代次 = 控制.开始带代次(b).await.unwrap();
        assert!(
            !控制
                .恢复租约失权绑定("wrong".into(), "a".into(), 代次)
                .await
                .unwrap()
        );
        assert!(
            !控制
                .恢复租约失权绑定("op-a".into(), "a".into(), 另一代次)
                .await
                .unwrap()
        );
        assert!(
            控制
                .恢复租约失权绑定("op-a".into(), "a".into(), 代次)
                .await
                .unwrap()
        );
        assert!(
            !控制
                .恢复租约失权绑定("op-a".into(), "a".into(), 代次)
                .await
                .unwrap()
        );
        assert!(控制.结束跟踪("b".into()).await.unwrap());
        let _ = 控制.关闭().await;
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
        let 报告 = 控制.清理报告().await.unwrap();
        assert!(matches!(
            报告.tree,
            crate::process::TreeCleanup::Unknown { .. }
        ));
        assert_eq!(控制.清理报告().await.unwrap(), 报告);
        assert!(matches!(控制.关闭().await, Ok(())));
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
            assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(
            控制
                .恢复请求(
                    "a".into(),
                    "thread/goal/set".into(),
                    json!({"threadId":"a","status":"active","origin":"user"}),
                    Duration::from_secs(5)
                )
                .await,
            Err(恢复请求错误::不可用)
        ));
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
        assert!(matches!(控制.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 活动目标更新只发送目标文本并拒绝错误代次和暂停参数() {
        let 进程 = test_app_server(
            r#"$q=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$q.id;result=@{goal=@{threadId='a';status='active';objective='old'}}}|ConvertTo-Json -Compress -Depth 10)); $q=[Console]::In.ReadLine()|ConvertFrom-Json; if($q.method -ne 'thread/goal/set' -or $q.params.objective -ne 'new' -or @($q.params.PSObject.Properties).Count -ne 2){exit 3}; [Console]::Out.WriteLine('{"method":"fixture/before-update-response"}'); [Console]::Out.WriteLine((@{id=$q.id;result=@{goal=@{threadId='a';status='active';objective='new'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r q; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active","objective":"old"}}}'; IFS= read -r q; case "$q" in *'"objective":"new"'*'"threadId":"a"'*) ;; *) exit 3 ;; esac; case "$q" in *'"status"'*|*'"origin"'*) exit 4 ;; esac; printf '%s\n' '{"method":"fixture/before-update-response"}' '{"id":2,"result":{"goal":{"threadId":"a","status":"active","objective":"new"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let 已见事件 = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let 消费标记 = 已见事件.clone();
        let 消费 = tokio::spawn(async move {
            while let Some(事件) = 事件.recv().await {
                if let 目标控制事件::上游 {
                    事件: AppServerEvent::Notification(值),
                    ..
                } = 事件
                    && 值["method"] == "fixture/before-update-response"
                {
                    消费标记.store(true, std::sync::atomic::Ordering::SeqCst);
                }
            }
        });
        let 代次 = 控制
            .开始带代次(参数("a", "op", Duration::from_secs(5)))
            .await
            .unwrap();
        let 身份 = || 目标身份 {
            操作: "op".into(),
            线程: "a".into(),
            代次,
        };
        控制.等待运行暂停就绪(身份()).await.unwrap();
        let 检查: std::sync::Arc<dyn Fn() -> bool + Send + Sync> = std::sync::Arc::new(|| true);
        let (屏障, _) = oneshot::channel();
        assert_eq!(
            控制
                .运行暂停请求绑定(
                    身份(),
                    "thread/goal/set".into(),
                    json!({"threadId":"a","status":"paused","objective":"new"}),
                    Duration::from_secs(5),
                    检查.clone(),
                    屏障
                )
                .await,
            Err(恢复请求错误::不可用)
        );
        let (屏障, _) = oneshot::channel();
        let 错误身份 = 目标身份 {
            操作: "op".into(),
            线程: "a".into(),
            代次: 代次 + 1,
        };
        assert_eq!(
            控制
                .运行目标更新绑定(
                    错误身份,
                    "new".into(),
                    Duration::from_secs(5),
                    检查.clone(),
                    屏障
                )
                .await,
            Err(恢复请求错误::不可用)
        );
        let (屏障, _) = oneshot::channel();
        assert_eq!(
            控制
                .运行目标更新绑定(
                    身份(),
                    "new".into(),
                    Duration::from_secs(5),
                    std::sync::Arc::new(|| false),
                    屏障
                )
                .await,
            Err(恢复请求错误::租约失权)
        );
        let (屏障, 确认) = oneshot::channel();
        let 响应 = 控制
            .运行目标更新绑定(身份(), "new".into(), Duration::from_secs(5), 检查, 屏障)
            .await
            .unwrap();
        确认.await.unwrap();
        assert!(已见事件.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(响应["goal"]["objective"], "new");
        控制.关闭().await.unwrap();
        消费.await.unwrap();
    }

    #[tokio::test]
    async fn 恢复状态写入携带自动来源且拒绝伪造来源() {
        let 进程 = test_app_server(
            r#"$q=[Console]::In.ReadLine()|ConvertFrom-Json; if($q.method -ne 'thread/goal/set' -or $q.params.origin -ne 'automatic'){exit 2}; [Console]::Out.WriteLine((@{id=$q.id;result=@{goal=@{threadId='a';status='paused'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r q; case "$q" in *'"method":"thread/goal/set"'*'"origin":"automatic"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"paused"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        let mut 启动 = 参数("a", "resume", Duration::from_secs(5));
        启动.动作 = 目标操作::恢复跟踪;
        控制.开始(启动).await.unwrap();
        for 参数 in [
            json!({"threadId":"a","status":"paused","origin":"user"}),
            json!({"threadId":"a","status":"paused","unexpected":true}),
        ] {
            assert!(matches!(
                控制
                    .恢复请求(
                        "a".into(),
                        "thread/goal/set".into(),
                        参数,
                        Duration::from_secs(5)
                    )
                    .await,
                Err(恢复请求错误::不可用)
            ));
        }
        let 响应 = 控制
            .恢复请求(
                "a".into(),
                "thread/goal/set".into(),
                json!({"threadId":"a","status":"paused"}),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        assert_eq!(响应["goal"]["status"], "paused");
        assert!(matches!(控制.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 初始化移交后取消外部响应空位仍按水位交付审批和快照() {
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
        let (控制, mut 事件) = 目标控制器::启动于水位(连接.clone(), 接收, 水位);
        let mut 启动参数 = 参数("a", "op", Duration::ZERO);
        启动参数.请求超时 = Duration::from_secs(3);
        控制.开始(启动参数).await.unwrap();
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
                        目标: Some(目标),
                        ..
                    } => {
                        assert!(通知 && 审批);
                        assert_eq!(目标["status"], "active");
                        break;
                    }
                    目标控制事件::上游 {
                        事件: AppServerEvent::Response(_),
                        ..
                    } => panic!("取消的外部响应不得交付"),
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
            r#"IFS= read -r goal_request; case "$goal_request" in *'thread/goal/get'*'"threadId":"a"'*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"blocked"}}}'; exec sleep 60"#,
        ).await;
        let (连接, _事件) = Codex连接::启动(进程);
        let (发送, mut 接收) = mpsc::channel(1);
        let (_取消, 取消接收) = tokio::sync::watch::channel(false);
        派发请求(
            连接.clone(),
            发送,
            ("a".into(), 1),
            (Duration::from_secs(5), "thread/goal/get"),
            json!({"threadId":"a"}),
            取消接收,
            None,
        );
        let 响应 = tokio::time::timeout(Duration::from_secs(5), 接收.recv())
            .await
            .unwrap()
            .unwrap();
        let 目标 = 响应.结果.unwrap()["goal"].clone();
        assert_eq!(目标["status"], "blocked");
        assert!(应用有序快照(&mut 投影, 水位, 水位, 目标).unwrap());
        assert_eq!(投影.目标状态(), Some("blocked"));
        assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        let (代码, 结果未知) = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(目标控制事件::失败 {
                    代码, 结果未知,
                ..
                }) = 事件.recv().await
                {
                    break (代码, 结果未知);
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(代码.as_str(), "CODEX_THREAD_GOAL_MISSING");
        assert!(!结果未知);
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(连接.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
    }

    #[tokio::test]
    async fn 历史轮次重放不重复开始且暂停等待当前轮次() {
        let 进程 = test_app_server(
            r#"$request=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$request.id;result=@{goal=@{threadId='a';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); $ready=[Console]::In.ReadLine()|ConvertFrom-Json; if($ready.method -ne 'fixture/ready'){exit 2}; @('{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}','{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"old","status":"completed"}}}','{"method":"turn/started","params":{"threadId":"a","turn":{"id":"new"}}}','{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}','{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"old","status":"completed"}}}','{"method":"turn/started","params":{"threadId":"a","turn":{"id":"new"}}}','{"method":"thread/goal/updated","params":{"threadId":"a","goal":{"threadId":"a","status":"paused"}}}','{"method":"fixture/waiting"}') | ForEach-Object {[Console]::Out.WriteLine($_)}; $release=[Console]::In.ReadLine()|ConvertFrom-Json; if($release.method -ne 'fixture/release'){exit 3}; [Console]::Out.WriteLine('{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"new","status":"interrupted"}}}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active"}}}'; IFS= read -r ready; case "$ready" in *fixture/ready*) ;; *) exit 2 ;; esac; printf '%s\n' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"old","status":"completed"}}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"new"}}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"old"}}}' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"old","status":"completed"}}}' '{"method":"turn/started","params":{"threadId":"a","turn":{"id":"new"}}}' '{"method":"thread/goal/updated","params":{"threadId":"a","goal":{"threadId":"a","status":"paused"}}}' '{"method":"fixture/waiting"}'; IFS= read -r release; case "$release" in *fixture/release*) ;; *) exit 3 ;; esac; printf '%s\n' '{"method":"turn/completed","params":{"threadId":"a","turn":{"id":"new","status":"interrupted"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接.clone(), 上游);
        控制
            .开始(参数("a", "op", Duration::from_secs(10)))
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut 开始 = Vec::new();
            let mut 已放行 = false;
            loop {
                match 事件.recv().await.expect("事件流提前关闭") {
                    目标控制事件::目标变化 {
                        来源: 目标更新来源::快照,
                        ..
                    } => 连接
                        .发送原始(json!({"method":"fixture/ready"}))
                        .await
                        .unwrap(),
                    目标控制事件::轮次开始 { 轮次, .. } => 开始.push(轮次),
                    目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } if 值["method"] == "fixture/waiting" => {
                        assert_eq!(开始, ["old", "new"]);
                        已放行 = true;
                        连接
                            .发送原始(json!({"method":"fixture/release"}))
                            .await
                            .unwrap();
                    }
                    目标控制事件::结果 {
                        状态,
                        轮次,
                        轮次状态,
                        ..
                    } => {
                        assert!(已放行, "不能在当前轮次完成前确认暂停");
                        assert_eq!(开始, ["old", "new"]);
                        assert_eq!(
                            (状态.as_str(), 轮次.as_deref(), 轮次状态.as_deref()),
                            ("paused", Some("new"), Some("interrupted"))
                        );
                        break;
                    }
                    目标控制事件::失败 { 原因, .. } => panic!("{原因}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
    }

    async fn 验证挂起请求槽回收(主动停止: bool) {
        let 进程 = test_app_server(
            r#"while($null -ne [Console]::In.ReadLine()) {}"#,
            r#"while IFS= read -r line; do :; done"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        for 索引 in 0..64 {
            let 线程 = format!("slot-{索引}");
            let 完成超时 = if !主动停止 && 索引 == 0 {
                Duration::from_secs(2)
            } else {
                Duration::ZERO
            };
            let mut 启动 = 参数(&线程, &线程, 完成超时);
            启动.请求超时 = Duration::from_secs(60);
            控制.开始(启动).await.unwrap();
        }
        assert!(
            控制
                .开始(参数("extra", "extra", Duration::ZERO))
                .await
                .is_err()
        );
        if 主动停止 {
            assert!(控制.结束跟踪("slot-0".into()).await.unwrap());
        } else {
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Some(事件) = 事件.recv().await {
                    if matches!(
                        事件,
                        目标控制事件::失败 {
                            代码: 目标失败代码::超时,
                            结果未知: true,
                            ..
                        }
                    ) {
                        return;
                    }
                }
                panic!("控制器提前关闭");
            })
            .await
            .unwrap();
        }
        assert!(
            控制
                .开始(参数("slot-0", "retry", Duration::ZERO))
                .await
                .is_err()
        );
        tokio::time::timeout(Duration::from_secs(5), async {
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
        assert!(
            控制
                .开始(参数("overflow", "overflow", Duration::ZERO))
                .await
                .is_err()
        );
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 停止跟踪回收挂起请求槽() {
        验证挂起请求槽回收(true).await;
    }

    #[tokio::test]
    async fn 完成超时回收挂起请求槽() {
        验证挂起请求槽回收(false).await;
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
        assert!(matches!(控制.关闭().await, Ok(())));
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
                if let 目标控制事件::失败 {
                    操作,
                    代码,
                    结果未知,
                    ..
                } = 事件
                {
                    assert_eq!(代码, 目标失败代码::结果未知);
                    assert!(结果未知);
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
        assert!(matches!(控制.关闭().await, Ok(())));
    }
}
