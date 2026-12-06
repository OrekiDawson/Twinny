//! WIP：恢复编排尚未接入生产。锁、持久状态和有序连接必须由兼容的适配器提供。
//! 激活前的状态检查和上游状态更新之间仍存在用户暂停竞态，不能用于生产。

use serde_json::{Map, Value, json};
use std::future::Future;
use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum 恢复错误 {
    #[error("Recovery ownership was lost; the outcome may be unknown")]
    租约失权,
    #[error("Goal recovery infrastructure failed")]
    基础设施,
    #[error("Goal is missing or the official response is invalid")]
    目标无效,
    #[error("Goal was paused by the user and cannot be automatically resumed")]
    用户暂停,
    #[error("Official thread identity or model settings do not match")]
    设置不匹配,
    #[error("The official settings could not be confirmed")]
    设置未确认,
    #[error("Recovery parameters are invalid")]
    参数无效,
    #[error("Recovery request failed")]
    请求(super::goal_controller::恢复请求错误),
}

/// 有屏障只证明控制器事件入队；调用方须等待消费匹配令牌的事件。
#[derive(Debug, PartialEq, Eq)]
pub enum 恢复响应顺序 {
    已入队 { 请求令牌: u64 },
    无可靠屏障,
}

#[derive(Debug, PartialEq)]
pub struct 带屏障恢复结果 {
    pub 结果: Result<Value, 恢复错误>,
    pub 顺序: 恢复响应顺序,
}

/// WIP：在每次恢复 RPC、状态读写及配置操作的前后检查两把租约，等待时监听失权。
/// 检查和操作不是原子事务；已提交的文件写入或已发送的上游 RPC 仍可能生效。
/// 调用方需把失权处理绑定到控制器的 `恢复租约失权`，并在错误后持锁核对。
pub struct 双租约保护<'a> {
    运行检查: &'a (dyn Fn() -> bool + Send + Sync),
    恢复检查: &'a (dyn Fn() -> bool + Send + Sync),
    运行通知: tokio::sync::watch::Receiver<bool>,
    恢复通知: tokio::sync::watch::Receiver<bool>,
}

impl<'a> 双租约保护<'a> {
    pub fn 新建(
        运行检查: &'a (dyn Fn() -> bool + Send + Sync),
        恢复检查: &'a (dyn Fn() -> bool + Send + Sync),
        运行通知: tokio::sync::watch::Receiver<bool>,
        恢复通知: tokio::sync::watch::Receiver<bool>,
    ) -> Self {
        Self {
            运行检查,
            恢复检查,
            运行通知,
            恢复通知,
        }
    }

    fn 两锁有效(&self) -> bool {
        let 运行有效 = (self.运行检查)();
        let 恢复有效 = (self.恢复检查)();
        运行有效
            && 恢复有效
            && self.运行通知.has_changed().is_ok()
            && self.恢复通知.has_changed().is_ok()
            && !*self.运行通知.borrow()
            && !*self.恢复通知.borrow()
    }

    /// 失权回调须封存控制器线程；若操作已执行，错误不代表其未生效。
    pub async fn 执行<T, F, H, HF>(
        &mut self, 操作: F, 失权处理: H
    ) -> Result<T, 恢复错误>
    where
        F: Future<Output = Result<T, 恢复错误>>,
        H: FnOnce() -> HF,
        HF: Future<Output = ()>,
    {
        if !self.两锁有效() {
            失权处理().await;
            return Err(恢复错误::租约失权);
        }
        let 结果 = tokio::select! {
            biased;
            _ = 等待失权(&mut self.运行通知) => None,
            _ = 等待失权(&mut self.恢复通知) => None,
            值 = 操作 => Some(值),
        };
        if 结果.is_none() || !self.两锁有效() {
            失权处理().await;
            return Err(恢复错误::租约失权);
        }
        结果.expect("已检查操作结果")
    }
}

async fn 等待失权(通知: &mut tokio::sync::watch::Receiver<bool>) {
    loop {
        if *通知.borrow_and_update() {
            return;
        }
        if 通知.changed().await.is_err() {
            return;
        }
    }
}

/// 状态写入不能因等待方取消或检测到失权而释放租约：阻塞写入可能仍在执行。
/// 一经发现失权或等待方取消便立即封存，同时持有两把租约直到写入结束。
/// 已发生的写入不可撤销；回读须重新取得并确认有效租约。
/// `写入` 必须在自身完成时确保所有实际文件写入已结束，不能先另行分离写入任务。
/// 运行时关闭仍会中断此任务。调用方须处理旧锁协议的竞态，不能据此启用生产恢复。
pub fn 持租约执行状态写入<L, T, F, C, H, HF>(
    运行锁: std::sync::Arc<L>,
    恢复锁: std::sync::Arc<L>,
    检查: C,
    mut 运行通知: tokio::sync::watch::Receiver<bool>,
    mut 恢复通知: tokio::sync::watch::Receiver<bool>,
    写入: F,
    失权处理: H,
) -> tokio::sync::oneshot::Receiver<Result<T, 恢复错误>>
where
    L: Send + Sync + 'static,
    T: Send + 'static,
    F: Future<Output = Result<T, 恢复错误>> + Send + 'static,
    C: Fn(&L) -> bool + Send + Sync + 'static,
    H: FnOnce() -> HF + Send + 'static,
    HF: Future<Output = ()> + Send + 'static,
{
    let (mut 发送, 接收) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let 有效 = |运行通知: &tokio::sync::watch::Receiver<bool>,
                    恢复通知: &tokio::sync::watch::Receiver<bool>| {
            let 运行有效 = 检查(&运行锁);
            let 恢复有效 = 检查(&恢复锁);
            运行有效
                && 恢复有效
                && 运行通知.has_changed().is_ok()
                && 恢复通知.has_changed().is_ok()
                && !*运行通知.borrow()
                && !*恢复通知.borrow()
        };
        let mut 失权处理 = Some(失权处理);
        if 发送.is_closed() || !有效(&运行通知, &恢复通知) {
            失权处理.take().expect("失权处理只能调用一次")().await;
            let _ = 发送.send(Err(恢复错误::租约失权));
            return;
        }
        tokio::pin!(写入);
        let mut 已轮询 = false;
        let 结果 = tokio::select! {
            biased;
            _ = 等待失权(&mut 运行通知) => None,
            _ = 等待失权(&mut 恢复通知) => None,
            _ = 发送.closed() => None,
            结果 = std::future::poll_fn(|cx| {
                已轮询 = true;
                写入.as_mut().poll(cx)
            }) => Some(结果),
        };
        let 结果 = match 结果 {
            Some(结果) if !发送.is_closed() && 有效(&运行通知, &恢复通知) => 结果,
            Some(_) => {
                失权处理.take().expect("失权处理只能调用一次")().await;
                Err(恢复错误::租约失权)
            }
            None => {
                失权处理.take().expect("失权处理只能调用一次")().await;
                if 已轮询 {
                    let _ = 写入.await;
                }
                Err(恢复错误::租约失权)
            }
        };
        if 发送.send(结果).is_err()
            && let Some(失权处理) = 失权处理.take()
        {
            失权处理().await;
        }
    });
    接收
}

/// 将状态写入的失权和取消直接封存到唯一连接的目标控制器。
/// 此接口仍须由恢复环境接入；不解决旧锁协议和运行时退出问题。
pub fn 持租约执行控制器状态写入<L, T, F, C>(
    运行锁: std::sync::Arc<L>,
    恢复锁: std::sync::Arc<L>,
    检查: C,
    运行通知: tokio::sync::watch::Receiver<bool>,
    恢复通知: tokio::sync::watch::Receiver<bool>,
    写入: F,
    控制: (super::goal_controller::目标控制器, String),
) -> tokio::sync::oneshot::Receiver<Result<T, 恢复错误>>
where
    L: Send + Sync + 'static,
    T: Send + 'static,
    F: Future<Output = Result<T, 恢复错误>> + Send + 'static,
    C: Fn(&L) -> bool + Send + Sync + 'static,
{
    持租约执行状态写入(
        运行锁,
        恢复锁,
        检查,
        运行通知,
        恢复通知,
        写入,
        || async move {
            let _ = 控制.0.恢复租约失权(控制.1).await;
        },
    )
}

/// WIP：真实租约及状态存储的恢复资源，尚未接入完整恢复编排或生产调用链。
/// 租约检查和官方 RPC 写入之间仍非原子；运行时关闭也可能中断后台任务。
pub struct 恢复资源 {
    目录: std::path::PathBuf,
    线程: String,
    控制器: super::goal_controller::目标控制器,
    运行锁: std::sync::Arc<super::goal_resume_lock::目标租约>,
    恢复锁: std::sync::Arc<super::goal_resume_lock::目标租约>,
    已就绪: std::sync::atomic::AtomicBool,
}

impl 恢复资源 {
    pub fn 获取(
        目录: std::path::PathBuf,
        线程: String,
        控制器: super::goal_controller::目标控制器,
    ) -> Result<Self, 恢复错误> {
        use super::goal_resume_lock::{目标租约, 锁范围};
        let 运行锁 = std::sync::Arc::new(
            目标租约::获取(&目录, 锁范围::运行, &线程).map_err(|_| 恢复错误::基础设施)?,
        );
        let 恢复锁 = std::sync::Arc::new(
            目标租约::获取(&目录, 锁范围::恢复, &线程).map_err(|_| 恢复错误::基础设施)?,
        );
        Ok(Self {
            目录,
            线程,
            控制器,
            运行锁,
            恢复锁,
            已就绪: std::sync::atomic::AtomicBool::new(false),
        })
    }

    pub async fn 读取标记(&self) -> Result<Option<f64>, 恢复错误> {
        let 目录 = self.目录.clone();
        let 线程 = self.线程.clone();
        self.执行(async move {
            tokio::task::spawn_blocking(move || {
                super::goal_resume_store::读取状态(&目录)
                    .and_then(|状态| 状态.标记(&线程))
                    .map_err(|_| 恢复错误::基础设施)
            })
            .await
            .map_err(|_| 恢复错误::基础设施)?
        })
        .await
    }

    pub async fn 写入标记(
        &self,
        操作: String,
        代次: u64,
        标记: Option<f64>,
    ) -> Result<(), 恢复错误> {
        let 目录 = self.目录.clone();
        let 线程 = self.线程.clone();
        let 运行锁 = self.运行锁.clone();
        let 恢复锁 = self.恢复锁.clone();
        let 控制器 = self.控制器.clone();
        let 控制线程 = self.线程.clone();
        持租约执行状态写入(
            self.运行锁.clone(),
            self.恢复锁.clone(),
            |锁| 锁.检查().is_ok(),
            self.运行锁.订阅失权(),
            self.恢复锁.订阅失权(),
            async move {
                super::goal_resume_store::带租约检查更新标记(&目录, &线程, 标记, move || {
                    let 运行有效 = 运行锁.检查().is_ok();
                    let 恢复有效 = 恢复锁.检查().is_ok();
                    运行有效 && 恢复有效
                })
                .await
                .map_err(|错误| match 错误 {
                    super::goal_resume_store::状态错误::租约失权 => {
                        恢复错误::租约失权
                    }
                    _ => 恢复错误::基础设施,
                })
            },
            move || async move {
                let _ = 控制器.恢复租约失权绑定(操作, 控制线程, 代次).await;
            },
        )
        .await
        .map_err(|_| 恢复错误::基础设施)?
    }

    /// 控制器出队时再检查租约；响应按连接事件水位应用后返回。
    /// 仅提交入队，不等待上游；后台持续监视双租约和调用方取消。
    /// 本地未知不结束此接收器，远端结果与写入终结仍需分别处理。
    pub fn 发起请求带令牌(
        self: &std::sync::Arc<Self>,
        方法: String,
        参数: Value,
        超时: std::time::Duration,
        请求令牌: u64,
    ) -> Result<tokio::sync::oneshot::Receiver<Result<Value, 恢复错误>>, 恢复错误> {
        let 运行时 =
            tokio::runtime::Handle::try_current().map_err(|_| 恢复错误::基础设施)?;
        let 接收 = self
            .控制器
            .发起恢复请求带令牌(
                self.线程.clone(),
                方法,
                参数,
                超时,
                请求令牌,
                Some(self.租约检查()),
            )
            .map_err(恢复错误::请求)?;
        let 资源 = self.clone();
        let (mut 发送, 等待) = tokio::sync::oneshot::channel();
        运行时.spawn(async move {
            let 操作 = 资源.执行(async move {
                接收
                    .await
                    .map_err(|_| 恢复错误::基础设施)?
                    .map_err(恢复错误::请求)
            });
            tokio::select! {
                biased;
                _ = 发送.closed() => {
                    let _ = 资源.控制器.恢复租约失权(资源.线程.clone()).await;
                },
                值 = 操作 => {
                    if 发送.send(值).is_err() {
                        let _ = 资源.控制器.恢复租约失权(资源.线程.clone()).await;
                    }
                },
            }
        });
        Ok(等待)
    }

    /// 不带代次的旧 WIP 接口，不应用于生产桥接。
    pub fn 发起请求带有序屏障(
        self: &std::sync::Arc<Self>,
        方法: String,
        参数: Value,
        超时: std::time::Duration,
        请求令牌: u64,
    ) -> Result<tokio::sync::oneshot::Receiver<带屏障恢复结果>, 恢复错误> {
        use super::goal_controller::恢复请求错误;
        use std::sync::atomic::{AtomicBool, Ordering};
        let 运行时 =
            tokio::runtime::Handle::try_current().map_err(|_| 恢复错误::基础设施)?;
        let 标记 = std::sync::Arc::new(AtomicBool::new(false));
        let 接收 = self
            .控制器
            .发起恢复请求带屏障(
                self.线程.clone(),
                方法,
                参数,
                超时,
                请求令牌,
                (Some(self.租约检查()), 标记.clone()),
            )
            .map_err(恢复错误::请求)?;
        let 资源 = self.clone();
        let (mut 发送, 等待) = tokio::sync::oneshot::channel();
        运行时.spawn(async move {
            let 操作 = 资源.执行(async move {
                接收.await.map_err(|_| 恢复错误::基础设施)?.map_err(恢复错误::请求)
            });
            tokio::select! {
                biased;
                _ = 发送.closed() => { let _ = 资源.控制器.恢复租约失权(资源.线程.clone()).await; },
                结果 = 操作 => {
                    let 无可靠结果 = matches!(结果, Err(恢复错误::租约失权 | 恢复错误::基础设施 | 恢复错误::请求(恢复请求错误::租约失权 | 恢复请求错误::结果未知 | 恢复请求错误::已关闭)));
                    let 顺序 = if !无可靠结果 && 标记.load(Ordering::Acquire) {
                        恢复响应顺序::已入队 { 请求令牌 }
                    } else { 恢复响应顺序::无可靠屏障 };
                    if 发送.send(带屏障恢复结果 { 结果, 顺序 }).is_err() {
                        let _ = 资源.控制器.恢复租约失权(资源.线程.clone()).await;
                    }
                },
            }
        });
        Ok(等待)
    }

    /// 请求受理和取消均绑定同一操作代次；不证明远端执行已经结束。
    #[allow(clippy::too_many_arguments)]
    pub fn 发起代次绑定请求带有序屏障(
        self: &std::sync::Arc<Self>,
        操作: String,
        代次: u64,
        方法: String,
        参数: Value,
        超时: std::time::Duration,
        请求令牌: u64,
    ) -> Result<tokio::sync::oneshot::Receiver<带屏障恢复结果>, 恢复错误> {
        use super::goal_controller::恢复请求错误;
        use std::sync::atomic::{AtomicBool, Ordering};
        let 运行时 =
            tokio::runtime::Handle::try_current().map_err(|_| 恢复错误::基础设施)?;
        let 标记 = std::sync::Arc::new(AtomicBool::new(false));
        let 接收 = self
            .控制器
            .发起恢复请求带代次屏障(
                self.线程.clone(),
                方法,
                参数,
                超时,
                请求令牌,
                (Some(self.租约检查()), 标记.clone()),
                (操作.clone(), 代次),
            )
            .map_err(恢复错误::请求)?;
        let 资源 = self.clone();
        let (mut 发送, 等待) = tokio::sync::oneshot::channel();
        运行时.spawn(async move {
            let 运行检查 = || 资源.运行锁.检查().is_ok();
            let 恢复检查 = || 资源.恢复锁.检查().is_ok();
            let mut 保护 = 双租约保护::新建(&运行检查, &恢复检查, 资源.运行锁.订阅失权(), 资源.恢复锁.订阅失权());
            let 等待响应 = 保护.执行(async move {
                接收.await.map_err(|_| 恢复错误::基础设施)?.map_err(恢复错误::请求)
            }, || async { let _ = 资源.控制器.恢复租约失权绑定(操作.clone(), 资源.线程.clone(), 代次).await; });
            tokio::select! {
                biased;
                _ = 发送.closed() => { let _ = 资源.控制器.恢复租约失权绑定(操作.clone(), 资源.线程.clone(), 代次).await; },
                结果 = 等待响应 => {
                    let 无可靠结果 = matches!(结果, Err(恢复错误::租约失权 | 恢复错误::基础设施 | 恢复错误::请求(恢复请求错误::租约失权 | 恢复请求错误::结果未知 | 恢复请求错误::已关闭)));
                    let 顺序 = if !无可靠结果 && 标记.load(Ordering::Acquire) {
                        恢复响应顺序::已入队 { 请求令牌 }
                    } else { 恢复响应顺序::无可靠屏障 };
                    if 发送.send(带屏障恢复结果 { 结果, 顺序 }).is_err() {
                        let _ = 资源.控制器.恢复租约失权绑定(操作.clone(), 资源.线程.clone(), 代次).await;
                    }
                }
            }
        });
        Ok(等待)
    }

    /// 非阻塞提交本地操作；屏障只覆盖控制器已入队事件，不覆盖未读取的上游事件。
    pub fn 发起本地操作带屏障(
        self: &std::sync::Arc<Self>,
        操作: String,
        代次: u64,
        请求令牌: u64,
        动作: super::goal_controller::恢复本地操作,
    ) -> Result<tokio::sync::oneshot::Receiver<带屏障恢复结果>, 恢复错误> {
        let 运行时 =
            tokio::runtime::Handle::try_current().map_err(|_| 恢复错误::基础设施)?;
        let 接收 = self
            .控制器
            .发起带屏障恢复本地操作(
                操作.clone(),
                self.线程.clone(),
                代次,
                请求令牌,
                动作,
                self.租约检查(),
            )
            .map_err(|_| 恢复错误::基础设施)?;
        let 资源 = self.clone();
        let (mut 发送, 等待) = tokio::sync::oneshot::channel();
        运行时.spawn(async move {
            let 运行检查 = || 资源.运行锁.检查().is_ok();
            let 恢复检查 = || 资源.恢复锁.检查().is_ok();
            let mut 保护 = 双租约保护::新建(&运行检查, &恢复检查, 资源.运行锁.订阅失权(), 资源.恢复锁.订阅失权());
            let 执行 = 保护.执行(async move {
                接收
                    .await
                    .map_err(|_| 恢复错误::基础设施)?
                    .map_err(|_| 恢复错误::基础设施)
            }, || async {
                let _ = 资源.控制器.恢复租约失权绑定(操作.clone(), 资源.线程.clone(), 代次).await;
            });
            tokio::select! {
                biased;
                _ = 发送.closed() => { let _ = 资源.控制器.恢复租约失权绑定(操作.clone(), 资源.线程.clone(), 代次).await; },
                结果 = 执行 => {
                    let 顺序 = if 结果.is_ok() { 恢复响应顺序::已入队 { 请求令牌 } }
                        else { 恢复响应顺序::无可靠屏障 };
                    if 结果.is_ok() && matches!(动作, super::goal_controller::恢复本地操作::就绪) {
                        资源.已就绪.store(true, std::sync::atomic::Ordering::Release);
                    }
                    if 发送.send(带屏障恢复结果 { 结果: 结果.map(|()| json!({})), 顺序 }).is_err() {
                        let _ = 资源.控制器.恢复租约失权绑定(操作.clone(), 资源.线程.clone(), 代次).await;
                    }
                }
            }
        });
        Ok(等待)
    }

    /// 控制器出队时再检查租约；响应按连接事件水位应用后返回。
    pub async fn 请求(
        &self,
        方法: String,
        参数: Value,
        超时: std::time::Duration,
    ) -> Result<Value, 恢复错误> {
        let 检查 = self.租约检查();
        self.执行(async {
            self.控制器
                .恢复请求带检查(self.线程.clone(), 方法, 参数, 超时, Some(检查))
                .await
                .map_err(|错误| match 错误 {
                    super::goal_controller::恢复请求错误::租约失权 => {
                        恢复错误::租约失权
                    }
                    super::goal_controller::恢复请求错误::目标缺失
                    | super::goal_controller::恢复请求错误::快照无效 => {
                        恢复错误::目标无效
                    }
                    _ => 恢复错误::基础设施,
                })
        })
        .await
    }

    /// WIP：只在明确的 JSON-RPC method-not-found 时返回 false；其他错误不视作配置已确认。
    pub async fn 更新模型设置(
        &self,
        模型: &str,
        强度: Option<&str>,
        超时: std::time::Duration,
    ) -> Result<bool, 恢复错误> {
        if 模型.is_empty() || 强度.is_some_and(str::is_empty) {
            return Err(恢复错误::参数无效);
        }
        let 检查 = self.租约检查();
        let 参数 = json!({"threadId": self.线程, "model": 模型, "effort": 强度});
        self.执行(async {
            match self
                .控制器
                .恢复请求带检查(
                    self.线程.clone(),
                    "thread/settings/update".into(),
                    参数,
                    超时,
                    Some(检查),
                )
                .await
            {
                Ok(_) => Ok(true),
                Err(super::goal_controller::恢复请求错误::不支持) => Ok(false),
                Err(super::goal_controller::恢复请求错误::租约失权) => {
                    Err(恢复错误::租约失权)
                }
                Err(_) => Err(恢复错误::设置未确认),
            }
        })
        .await
    }

    /// WIP：核验恢复响应，再更新模型与默认协作模式；调用方须在激活前调用。
    pub async fn 确认恢复配置(
        &self,
        响应: &Value,
        模型: &str,
        供应商: &str,
        强度: Option<&str>,
        超时: std::time::Duration,
    ) -> Result<(), 恢复错误> {
        if 模型.is_empty() || 供应商.is_empty() || 强度.is_some_and(str::is_empty) {
            return Err(恢复错误::参数无效);
        }
        if 响应.pointer("/thread/id").and_then(Value::as_str) != Some(self.线程.as_str())
            || 响应["modelProvider"].as_str() != Some(供应商)
        {
            return Err(恢复错误::设置不匹配);
        }
        let 已更新 = self.更新模型设置(模型, 强度, 超时).await?;
        let 强度匹配 = match 强度 {
            Some(强度) => 响应["reasoningEffort"].as_str() == Some(强度),
            None => 响应.get("reasoningEffort").is_none_or(Value::is_null),
        };
        if !已更新 && (响应["model"].as_str() != Some(模型) || !强度匹配) {
            return Err(恢复错误::设置未确认);
        }
        self.请求(
            "thread/settings/update".into(),
            json!({"threadId":self.线程,"collaborationMode":{"mode":"default","settings":{
                "model":模型,"reasoning_effort":强度,"developer_instructions":null
            }}}),
            超时,
        )
        .await
        .map_err(|错误| match 错误 {
            恢复错误::租约失权 => 恢复错误::租约失权,
            _ => 恢复错误::设置未确认,
        })?;
        Ok(())
    }

    pub async fn 开始新激活周期(&self) -> Result<(), 恢复错误> {
        self.执行(async {
            self.控制器
                .开始恢复激活周期带检查(self.线程.clone(), Some(self.租约检查()))
                .await
                .map_err(|_| 恢复错误::基础设施)
        })
        .await
    }

    pub async fn 恢复就绪(&self) -> Result<(), 恢复错误> {
        self.执行(async {
            self.控制器
                .恢复就绪带检查(self.线程.clone(), Some(self.租约检查()))
                .await
                .map_err(|_| 恢复错误::基础设施)
        })
        .await?;
        self.已就绪
            .store(true, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    /// 仅在恢复就绪且无其他资源使用者时移交运行锁。
    /// 尚未结束的写屏障继续持有其捕获的租约；此操作不证明远端执行结束。
    pub fn 就绪后保留运行锁(
        self: std::sync::Arc<Self>,
    ) -> Result<std::sync::Arc<super::goal_resume_lock::目标租约>, std::sync::Arc<Self>> {
        if !self.已就绪.load(std::sync::atomic::Ordering::Acquire)
            || self.运行锁.检查().is_err()
            || self.恢复锁.检查().is_err()
        {
            return Err(self);
        }
        match std::sync::Arc::try_unwrap(self) {
            Ok(资源) => Ok(资源.运行锁),
            Err(资源) => Err(资源),
        }
    }

    fn 租约检查(&self) -> std::sync::Arc<dyn Fn() -> bool + Send + Sync> {
        let 运行锁 = self.运行锁.clone();
        let 恢复锁 = self.恢复锁.clone();
        std::sync::Arc::new(move || {
            let 运行有效 = 运行锁.检查().is_ok();
            let 恢复有效 = 恢复锁.检查().is_ok();
            运行有效 && 恢复有效
        })
    }

    async fn 执行<T>(
        &self,
        操作: impl Future<Output = Result<T, 恢复错误>>,
    ) -> Result<T, 恢复错误> {
        struct 取消封存(
            Option<(
                super::goal_controller::目标控制器,
                String,
                std::sync::Arc<super::goal_resume_lock::目标租约>,
                std::sync::Arc<super::goal_resume_lock::目标租约>,
            )>,
        );
        impl Drop for 取消封存 {
            fn drop(&mut self) {
                if let Some((控制器, 线程, 运行锁, 恢复锁)) = self.0.take()
                    && let Ok(运行时) = tokio::runtime::Handle::try_current()
                {
                    运行时.spawn(async move {
                        let _ = 控制器.恢复租约失权(线程).await;
                        drop((运行锁, 恢复锁));
                    });
                }
            }
        }
        let mut 取消 = 取消封存(Some((
            self.控制器.clone(),
            self.线程.clone(),
            self.运行锁.clone(),
            self.恢复锁.clone(),
        )));
        let 检查运行 = || self.运行锁.检查().is_ok();
        let 检查恢复 = || self.恢复锁.检查().is_ok();
        let mut 保护 = 双租约保护::新建(
            &检查运行,
            &检查恢复,
            self.运行锁.订阅失权(),
            self.恢复锁.订阅失权(),
        );
        let 结果 = 保护
            .执行(操作, || async {
                let _ = self.控制器.恢复租约失权(self.线程.clone()).await;
            })
            .await;
        取消.0 = None;
        结果
    }
}

/// WIP：用户暂停只取得与恢复编排共享的恢复锁，不占用运行锁。
/// 此资源仅处理持久意图；有序暂停 RPC 及发送屏障尚未接入。
pub struct 用户暂停资源 {
    目录: std::path::PathBuf,
    线程: String,
    控制器: super::goal_controller::目标控制器,
    恢复锁: std::sync::Arc<super::goal_resume_lock::目标租约>,
}

impl 用户暂停资源 {
    pub fn 获取(
        目录: std::path::PathBuf,
        线程: String,
        控制器: super::goal_controller::目标控制器,
    ) -> Result<Self, 恢复错误> {
        use super::goal_resume_lock::{目标租约, 锁范围};
        let 恢复锁 = std::sync::Arc::new(
            目标租约::获取(&目录, 锁范围::恢复, &线程).map_err(|_| 恢复错误::基础设施)?,
        );
        Ok(Self {
            目录,
            线程,
            控制器,
            恢复锁,
        })
    }

    /// WIP：清除恢复意图后，通过唯一控制器有序读取并暂停活动目标。
    /// 调用方须持续消费控制器事件并回复审批；运行时关闭及旧进程隔离仍未解决。
    pub async fn 暂停(&self, 超时: std::time::Duration) -> Result<Option<Value>, 恢复错误> {
        self.清除标记().await?;
        let 快照 = self
            .请求("thread/goal/get", json!({"threadId":self.线程}), 超时)
            .await?;
        let 当前 = match 快照.get("goal") {
            Some(Value::Null) => None,
            Some(_) => Some(校验目标(&快照, &self.线程)?.clone()),
            None => return Err(恢复错误::目标无效),
        };
        if 当前.as_ref().is_none_or(|目标| 目标["status"] != "active") {
            return Ok(当前);
        }
        let 响应 = self
            .请求(
                "thread/goal/set",
                json!({"threadId":self.线程,"status":"paused"}),
                超时,
            )
            .await?;
        let 目标 = 校验目标(&响应, &self.线程)?;
        if 目标["status"] != "paused" {
            return Err(恢复错误::目标无效);
        }
        Ok(Some(目标.clone()))
    }

    async fn 请求(
        &self,
        方法: &str,
        参数: Value,
        超时: std::time::Duration,
    ) -> Result<Value, 恢复错误> {
        struct 取消封存(
            Option<(
                super::goal_controller::目标控制器,
                String,
                std::sync::Arc<super::goal_resume_lock::目标租约>,
            )>,
        );
        impl Drop for 取消封存 {
            fn drop(&mut self) {
                if let Some((控制器, 线程, 锁)) = self.0.take()
                    && let Ok(运行时) = tokio::runtime::Handle::try_current()
                {
                    运行时.spawn(async move {
                        let _ = 控制器.恢复租约失权(线程).await;
                        drop(锁);
                    });
                }
            }
        }
        let mut 取消 = 取消封存(Some((
            self.控制器.clone(),
            self.线程.clone(),
            self.恢复锁.clone(),
        )));
        let 检查 = || self.恢复锁.检查().is_ok();
        let 检查锁 = self.恢复锁.clone();
        let 控制检查 = std::sync::Arc::new(move || 检查锁.检查().is_ok());
        let mut 保护 =
            双租约保护::新建(&检查, &检查, self.恢复锁.订阅失权(), self.恢复锁.订阅失权());
        let 结果 = 保护
            .执行(
                async {
                    self.控制器
                        .用户暂停请求(self.线程.clone(), 方法.into(), 参数, 超时, 控制检查)
                        .await
                        .map_err(|错误| match 错误 {
                            super::goal_controller::恢复请求错误::租约失权 => {
                                恢复错误::租约失权
                            }
                            super::goal_controller::恢复请求错误::快照无效 => {
                                恢复错误::目标无效
                            }
                            _ => 恢复错误::基础设施,
                        })
                },
                || async {
                    let _ = self.控制器.恢复租约失权(self.线程.clone()).await;
                },
            )
            .await;
        取消.0 = None;
        结果
    }

    /// 在相同恢复锁内先清除持久恢复意图，暂停 RPC 失败也不得恢复该意图。
    pub async fn 清除标记(&self) -> Result<(), 恢复错误> {
        let 目录 = self.目录.clone();
        let 线程 = self.线程.clone();
        let 检查锁 = self.恢复锁.clone();
        持租约执行控制器状态写入(
            self.恢复锁.clone(),
            self.恢复锁.clone(),
            |锁| 锁.检查().is_ok(),
            self.恢复锁.订阅失权(),
            self.恢复锁.订阅失权(),
            async move {
                super::goal_resume_store::带租约检查更新标记(&目录, &线程, None, move || {
                    检查锁.检查().is_ok()
                })
                .await
                .map_err(|错误| match 错误 {
                    super::goal_resume_store::状态错误::租约失权 => {
                        恢复错误::租约失权
                    }
                    _ => 恢复错误::基础设施,
                })
            },
            (self.控制器.clone(), self.线程.clone()),
        )
        .await
        .map_err(|_| 恢复错误::基础设施)?
    }
}

/// 调用方必须提供与生产端兼容的跨进程锁和原子持久化实现。
/// 锁和跟踪守卫 drop 必须释放资源，包括任务取消；运行锁须保留到目标跟踪结束。
/// 所有请求和投影回调必须与唯一连接的通知保持同序。
pub trait 恢复环境: Send {
    type 锁: Send;
    type 跟踪守卫: Send;

    fn 获取运行锁(
        &mut self,
        线程: &str,
    ) -> impl Future<Output = Result<Self::锁, 恢复错误>> + Send;
    fn 获取恢复锁(
        &mut self,
        线程: &str,
    ) -> impl Future<Output = Result<Self::锁, 恢复错误>> + Send;
    fn 读取标记(
        &mut self,
        线程: &str,
    ) -> impl Future<Output = Result<Option<f64>, 恢复错误>> + Send;
    fn 写入标记(
        &mut self,
        线程: &str,
        值: f64,
    ) -> impl Future<Output = Result<(), 恢复错误>> + Send;
    fn 清除标记(
        &mut self, 线程: &str
    ) -> impl Future<Output = Result<(), 恢复错误>> + Send;
    fn 开始跟踪(
        &mut self,
        线程: &str,
    ) -> impl Future<Output = Result<Self::跟踪守卫, 恢复错误>> + Send;
    fn 确认新激活周期(
        &mut self,
        线程: &str,
    ) -> impl Future<Output = Result<(), 恢复错误>> + Send;
    /// 在恢复锁仍持有时完成有序控制器的准备阶段。
    fn 恢复就绪(
        &mut self, 线程: &str
    ) -> impl Future<Output = Result<(), 恢复错误>> + Send;
    fn 请求(
        &mut self,
        方法: &str,
        参数: Value,
    ) -> impl Future<Output = Result<Value, 恢复错误>> + Send;
    /// 返回 false 仅表示上游明确不支持该方法；其他失败必须返回错误。
    fn 更新设置(
        &mut self,
        线程: &str,
        模型: &str,
        强度: Option<&str>,
    ) -> impl Future<Output = Result<bool, 恢复错误>> + Send;
}

pub struct 恢复参数 {
    pub 线程: String,
    pub 模型: String,
    pub 供应商: String,
    pub 强度: Option<String>,
    /// 包含 cwd、配置、沙箱和 Bash 上下文；不得包含 threadId。
    pub 会话参数: Map<String, Value>,
}

/// 调用方必须持有运行锁直到该操作的事件流结束。
pub struct 恢复结果<锁, 跟踪> {
    pub 目标: Value,
    pub 运行锁: 锁,
    pub 跟踪: 跟踪,
}

/// WIP：调用方须提供与生产暂停操作共用的恢复锁及持久状态适配器。
/// 恢复意图先清除，再请求暂停；即使暂停响应丢失也不得自动复活。
pub async fn 用户暂停目标<E: 恢复环境>(
    环境: &mut E,
    线程: &str,
) -> Result<Option<Value>, 恢复错误> {
    if 线程.is_empty() {
        return Err(恢复错误::参数无效);
    }
    let _恢复锁 = 环境.获取恢复锁(线程).await?;
    环境.清除标记(线程).await?;
    let 快照 = 环境
        .请求("thread/goal/get", json!({"threadId":线程}))
        .await?;
    let 当前 = match 快照.get("goal") {
        Some(Value::Null) => None,
        Some(_) => Some(校验目标(&快照, 线程)?.clone()),
        None => return Err(恢复错误::目标无效),
    };
    if 当前.as_ref().is_none_or(|目标| 目标["status"] != "active") {
        return Ok(当前);
    }
    let 响应 = 环境
        .请求(
            "thread/goal/set",
            json!({"threadId":线程,"status":"paused"}),
        )
        .await?;
    let 目标 = 校验目标(&响应, 线程)?;
    if 目标["status"] != "paused" {
        return Err(恢复错误::目标无效);
    }
    Ok(Some(目标.clone()))
}

/// WIP：仅表达编排顺序；不能使用与现有 TS 锁不兼容的存储适配器。
pub async fn 恢复目标<E: 恢复环境>(
    环境: &mut E,
    mut 参数: 恢复参数,
) -> Result<恢复结果<E::锁, E::跟踪守卫>, 恢复错误> {
    if 参数.线程.is_empty()
        || 参数.模型.is_empty()
        || 参数.供应商.is_empty()
        || 参数.会话参数.contains_key("threadId")
    {
        return Err(恢复错误::参数无效);
    }
    if let Some(强度) = &参数.强度 {
        let 配置 = 参数.会话参数.entry("config").or_insert_with(|| json!({}));
        let 配置 = 配置.as_object_mut().ok_or(恢复错误::参数无效)?;
        if 配置
            .get("model_reasoning_effort")
            .is_some_and(|值| 值.as_str() != Some(强度))
        {
            return Err(恢复错误::设置不匹配);
        }
        配置.insert("model_reasoning_effort".into(), json!(强度));
    }
    let 运行锁 = 环境.获取运行锁(&参数.线程).await?;
    let 恢复锁 = 环境.获取恢复锁(&参数.线程).await?;
    let 跟踪 = 环境.开始跟踪(&参数.线程).await?;
    let 标记 = 环境.读取标记(&参数.线程).await?;
    let 快照 = 环境
        .请求("thread/goal/get", json!({"threadId":参数.线程}))
        .await?;
    let 目标 = 校验目标(&快照, &参数.线程)?;
    let 状态 = 目标["status"].as_str().ok_or(恢复错误::目标无效)?;
    let 临时暂停 =
        状态 == "paused" && 标记.is_some_and(|标记| 目标["updatedAt"].as_f64() == Some(标记));
    if 状态 == "paused" && !临时暂停 {
        return Err(恢复错误::用户暂停);
    }
    let 需激活 = 状态 == "active" || 临时暂停;
    if 需激活 {
        if !临时暂停 {
            环境.写入标记(&参数.线程, -1.0).await?;
        }
        let 暂停 = 环境
            .请求(
                "thread/goal/set",
                json!({"threadId":参数.线程,"status":"paused"}),
            )
            .await?;
        let 暂停目标 = 校验目标(&暂停, &参数.线程)?;
        let 暂停时间 = 暂停目标["updatedAt"]
            .as_f64()
            .filter(|值| 值.is_finite())
            .ok_or(恢复错误::目标无效)?;
        if 暂停目标["status"] != "paused" {
            return Err(恢复错误::目标无效);
        }
        环境.写入标记(&参数.线程, 暂停时间).await?;
    }
    let mut 会话参数 = 参数.会话参数;
    会话参数.insert("threadId".into(), json!(参数.线程));
    会话参数.insert("model".into(), json!(参数.模型));
    会话参数.insert("modelProvider".into(), json!(参数.供应商));
    let 响应 = 环境.请求("thread/resume", Value::Object(会话参数)).await?;
    if 响应.pointer("/thread/id").and_then(Value::as_str) != Some(&参数.线程)
        || 响应["modelProvider"].as_str() != Some(&参数.供应商)
    {
        return Err(恢复错误::设置不匹配);
    }
    let 已更新 = 环境
        .更新设置(&参数.线程, &参数.模型, 参数.强度.as_deref())
        .await?;
    let 强度匹配 = match 参数.强度.as_deref() {
        Some(强度) => 响应["reasoningEffort"].as_str() == Some(强度),
        None => 响应.get("reasoningEffort").is_none_or(Value::is_null),
    };
    if !已更新 && (响应["model"].as_str() != Some(&参数.模型) || !强度匹配) {
        return Err(恢复错误::设置未确认);
    }
    环境.请求("thread/settings/update", json!({"threadId":参数.线程,"collaborationMode":{"mode":"default","settings":{"model":参数.模型,"reasoning_effort":参数.强度,"developer_instructions":null}}})).await?;
    let 目标 = if 需激活 {
        // 状态变化时保守退出；上游若无条件更新，回读后仍需解决并发暂停竞态。
        let 标记 = 环境.读取标记(&参数.线程).await?;
        let 回读 = 环境
            .请求("thread/goal/get", json!({"threadId":参数.线程}))
            .await?;
        let 当前 = 校验目标(&回读, &参数.线程)?;
        if 当前["status"] != "paused" || 标记.is_none() || 当前["updatedAt"].as_f64() != 标记
        {
            return Err(恢复错误::用户暂停);
        }
        // 在上游写入前隔离历史轮次；写入失败时调用方必须重新核对，不得重复激活。
        环境.确认新激活周期(&参数.线程).await?;
        let 激活 = 环境
            .请求(
                "thread/goal/set",
                json!({"threadId":参数.线程,"status":"active"}),
            )
            .await?;
        let 目标 = 校验目标(&激活, &参数.线程)?.clone();
        if 目标["status"] != "active" {
            return Err(恢复错误::目标无效);
        }
        环境.清除标记(&参数.线程).await?;
        目标
    } else {
        let 回读 = 环境
            .请求("thread/goal/get", json!({"threadId":参数.线程}))
            .await?;
        校验目标(&回读, &参数.线程)?.clone()
    };
    环境.恢复就绪(&参数.线程).await?;
    drop(恢复锁);
    Ok(恢复结果 {
        目标, 运行锁, 跟踪
    })
}

fn 校验目标<'a>(响应: &'a Value, 线程: &str) -> Result<&'a Value, 恢复错误> {
    let 目标 = 响应
        .get("goal")
        .filter(|值| 值.is_object())
        .ok_or(恢复错误::目标无效)?;
    if 目标["threadId"].as_str() != Some(线程) || 目标["status"].as_str().is_none_or(str::is_empty)
    {
        return Err(恢复错误::目标无效);
    }
    Ok(目标)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[tokio::test(flavor = "current_thread")]
    async fn 恢复请求绑定代次拒绝过期与取消且当前代次可用() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::{Codex连接, 连接错误},
            goal_controller::{目标启动参数, 目标控制器, 目标操作},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
                "twinny-bound-rpc-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"$r=[Console]::In.ReadLine()|ConvertFrom-Json; if ($r.method -ne 'thread/goal/get') { exit 9 }; [Console]::Out.WriteLine((@{id=$r.id;result=@{goal=$null}}|ConvertTo-Json -Compress -Depth 10)); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if ($r.method -ne 'thread/goal/get') { exit 10 }; [Console]::Out.WriteLine((@{id=$r.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r r; case "$r" in *thread/goal/get*) ;; *) exit 9;; esac; printf '%s\n' '{"id":1,"result":{"goal":null}}'; IFS= read -r r; case "$r" in *thread/goal/get*) ;; *) exit 10;; esac; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"t","status":"active"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _本地, _恢复, _失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        let 代次 = 控制
            .开始带代次(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap());
        let 缺失 = 资源
            .发起代次绑定请求带有序屏障(
                "op".into(),
                代次,
                "thread/goal/get".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
                1,
            )
            .unwrap()
            .await
            .unwrap();
        assert_eq!(
            缺失.结果,
            Err(恢复错误::请求(
                crate::codex::goal_controller::恢复请求错误::目标缺失
            ))
        );
        let 新代次 = 控制
            .开始带代次(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        assert_ne!(代次, 新代次);
        let 过期 = 资源
            .发起代次绑定请求带有序屏障(
                "op".into(),
                代次,
                "thread/resume".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
                2,
            )
            .unwrap()
            .await
            .unwrap();
        assert_eq!(过期.顺序, 恢复响应顺序::无可靠屏障);
        assert!(过期.结果.is_err());
        let 取消 = 资源
            .发起代次绑定请求带有序屏障(
                "op".into(),
                代次,
                "thread/resume".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
                3,
            )
            .unwrap();
        drop(取消);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        let 错误操作 = 资源
            .发起代次绑定请求带有序屏障(
                "other".into(),
                新代次,
                "thread/resume".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
                4,
            )
            .unwrap();
        drop(错误操作);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        let 匹配 = 资源
            .发起代次绑定请求带有序屏障(
                "op".into(),
                新代次,
                "thread/goal/get".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
                5,
            )
            .unwrap();
        let 结果 = tokio::time::timeout(Duration::from_secs(5), 匹配)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(结果.顺序, 恢复响应顺序::已入队 { 请求令牌: 5 });
        assert_eq!(结果.结果.unwrap()["goal"]["status"], "active");
        drop(资源);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn 取消匹配代次本地操作仍封存并持有双租约() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::{Codex连接, 连接错误},
            goal_controller::{
                恢复本地操作, 目标启动参数, 目标控制器, 目标操作
            },
            goal_resume_lock::{目标租约, 锁范围, 锁错误},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
                "twinny-local-cancel-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _本地, _恢复, _失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        let 代次 = 控制
            .开始带代次(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap());
        let 请求 = 资源
            .发起本地操作带屏障("op".into(), 代次, 1, 恢复本地操作::就绪)
            .unwrap();
        drop(请求);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        assert!(
            !控制.结束跟踪("t".into()).await.unwrap(),
            "匹配代次应已被封存"
        );
        for 范围 in [锁范围::运行, 锁范围::恢复] {
            assert!(matches!(
                目标租约::获取(&目录.0, 范围, "t"),
                Err(锁错误::忙碌)
            ));
        }
        drop(资源);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn 本地恢复操作屏障在受控积压中按代次交付() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::{Codex连接, 连接错误},
            goal_controller::{
                恢复本地操作, 目标启动参数, 目标控制事件, 目标控制器, 目标操作
            },
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
                "twinny-local-fence-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"$r=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$r.id;result=@{goal=@{threadId='t';status='paused'}}}|ConvertTo-Json -Compress -Depth 10)); for($i=0;$i -lt 20;$i++){[Console]::Out.WriteLine('{"method":"fixture/pre"}')}; $r=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$r.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine('{"id":"approval","method":"fixture/approval"}'); $null=[Console]::In.ReadLine(); for($i=0;$i -lt 20;$i++){[Console]::Out.WriteLine('{"method":"fixture/post"}')}; Start-Sleep -Seconds 60"#,
            r#"IFS= read -r r; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"paused"}}}'; i=0; while [ "$i" -lt 20 ]; do printf '%s\n' '{"method":"fixture/pre"}'; i=$((i+1)); done; IFS= read -r r; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"t","status":"active"}}}'; printf '%s\n' '{"id":"approval","method":"fixture/approval"}'; IFS= read -r approval; i=0; while [ "$i" -lt 20 ]; do printf '%s\n' '{"method":"fixture/post"}'; i=$((i+1)); done; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, _本地, _恢复, _失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        let 代次 = 控制
            .开始带代次(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap());
        资源
            .请求(
                "thread/goal/get".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while 事件.len() < 10 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let 过期 = 资源
            .发起本地操作带屏障("op".into(), 代次 + 1, 100, 恢复本地操作::开始周期)
            .unwrap()
            .await
            .unwrap();
        assert_eq!(过期.顺序, 恢复响应顺序::无可靠屏障);
        assert!(过期.结果.is_err());
        let 过期取消 = 资源
            .发起本地操作带屏障("op".into(), 代次 + 1, 103, 恢复本地操作::开始周期)
            .unwrap();
        drop(过期取消);
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
        let 开始 = 资源
            .发起本地操作带屏障("op".into(), 代次, 101, 恢复本地操作::开始周期)
            .unwrap()
            .await
            .unwrap();
        assert_eq!(开始.顺序, 恢复响应顺序::已入队 { 请求令牌: 101 });
        资源
            .请求(
                "thread/goal/get".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        let 就绪 = 资源
            .发起本地操作带屏障("op".into(), 代次, 102, 恢复本地操作::就绪)
            .unwrap()
            .await
            .unwrap();
        assert_eq!(就绪.顺序, 恢复响应顺序::已入队 { 请求令牌: 102 });
        控制.回复服务端(json!("approval"), json!({})).await.unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while 事件.len() < 35 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let mut 已见 = Vec::new();
        while 已见.len() < 2 {
            if let 目标控制事件::恢复本地事件屏障 {
                操作,
                线程,
                代次: 实际,
                请求令牌,
            } = 事件.recv().await.unwrap()
            {
                assert_eq!((操作.as_str(), 线程.as_str(), 实际), ("op", "t", 代次));
                已见.push(请求令牌);
                assert!(!事件.is_empty(), "屏障交付时事件队列仍须非空");
            }
        }
        assert_eq!(已见, [101, 102]);
        drop(资源);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 恢复就绪失败不交付运行守卫且释放两个锁() {
        let mut 环境 = 环境::新建("active", None);
        环境.就绪失败 = true;
        assert!(matches!(
            恢复目标(&mut 环境, 参数()).await,
            Err(恢复错误::基础设施)
        ));
        let 日志 = 环境.操作.lock().unwrap();
        let 就绪 = 日志.iter().position(|项| 项 == "就绪").unwrap();
        for 项 in ["释放:恢复锁", "释放:运行锁", "释放:跟踪"] {
            assert!(日志.iter().position(|值| 值 == 项).unwrap() > 就绪);
        }
    }

    #[tokio::test]
    async fn 状态写入失权时真实控制器封存并拒绝排队的恢复命令() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::Codex连接,
            goal_controller::{
                恢复请求错误, 目标启动参数, 目标控制器, 目标操作
            },
        };
        use std::{
            sync::atomic::{AtomicUsize, Ordering},
            time::Duration,
        };
        struct 租约(Arc<AtomicUsize>);
        impl Drop for 租约 {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let 进程 = test_app_server(
            r#"$null=[Console]::In.ReadLine(); [Console]::Out.WriteLine('{"method":"fixture/received"}'); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r request; printf '%s\n' '{"method":"fixture/received"}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(目标启动参数 {
                操作: "recovery".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 请求控制 = 控制.clone();
        let 请求 = tokio::spawn(async move {
            请求控制
                .恢复请求(
                    "t".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"t"}),
                    Duration::from_secs(20),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            while let Some(事件) = 事件.recv().await {
                if matches!(事件, crate::codex::goal_controller::目标控制事件::上游 {
                    事件: crate::codex::app_server::AppServerEvent::Notification(ref 消息), ..
                } if 消息["method"] == "fixture/received")
                {
                    return;
                }
            }
            panic!("控制器事件流提前关闭");
        })
        .await
        .unwrap();
        let 释放数 = Arc::new(AtomicUsize::new(0));
        let (_运行, 运行通知) = tokio::sync::watch::channel(false);
        let (恢复, 恢复通知) = tokio::sync::watch::channel(false);
        let (已开始, 等开始) = tokio::sync::oneshot::channel();
        let (放行, 等放行) = std::sync::mpsc::channel();
        let 写入结果 = 持租约执行控制器状态写入(
            Arc::new(租约(释放数.clone())),
            Arc::new(租约(释放数.clone())),
            |_| true,
            运行通知,
            恢复通知,
            async move {
                tokio::task::spawn_blocking(move || {
                    let _ = 已开始.send(());
                    let _ = 等放行.recv();
                })
                .await
                .map_err(|_| 恢复错误::基础设施)
            },
            (控制.clone(), "t".into()),
        );
        等开始.await.unwrap();
        恢复.send_replace(true);
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), 请求)
                .await
                .unwrap()
                .unwrap(),
            Err(恢复请求错误::租约失权)
        ));
        assert_eq!(释放数.load(Ordering::SeqCst), 0);
        let mut 命令 = tokio::task::JoinSet::new();
        for _ in 0..32 {
            let 控制 = 控制.clone();
            命令.spawn(async move {
                控制
                    .恢复请求(
                        "t".into(),
                        "thread/goal/set".into(),
                        json!({"threadId":"t","status":"active"}),
                        Duration::from_secs(5),
                    )
                    .await
            });
        }
        while let Some(结果) = tokio::time::timeout(Duration::from_secs(2), 命令.join_next())
            .await
            .unwrap()
        {
            assert!(matches!(结果.unwrap(), Err(恢复请求错误::结果未知)));
        }
        assert!(控制.开始恢复激活周期("t".into()).await.is_err());
        assert_eq!(释放数.load(Ordering::SeqCst), 0);
        放行.send(()).unwrap();
        assert!(matches!(写入结果.await.unwrap(), Err(恢复错误::租约失权)));
        tokio::time::timeout(Duration::from_secs(2), async {
            while 释放数.load(Ordering::SeqCst) != 2 {
                tokio::task::yield_now().await;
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
    async fn 带令牌恢复调用方取消会封存线程() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::Codex连接,
            goal_controller::{目标启动参数, 目标控制器, 目标操作},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 时间戳 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
            "twinny-cancel-token-{}-{时间戳}",
            std::process::id()
        )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"while($null -ne [Console]::In.ReadLine()) {}"#,
            r#"while IFS= read -r line; do :; done"#,
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _本地, _恢复本地) =
            目标控制器::启动带恢复本地通知(连接, 上游, 0);
        控制
            .开始带代次(目标启动参数 {
                操作: "recover".into(),
                线程: "a".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "a".into(), 控制.clone()).unwrap());
        let 等待 = 资源
            .发起请求带令牌(
                "thread/goal/get".into(),
                json!({"threadId":"a"}),
                Duration::from_secs(5),
                1,
            )
            .unwrap();
        drop(等待);
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let 结果 = tokio::time::timeout(
                    Duration::from_millis(100),
                    控制.恢复请求(
                        "a".into(),
                        "thread/goal/get".into(),
                        json!({"threadId":"a"}),
                        Duration::from_secs(1),
                    ),
                )
                .await;
                if matches!(
                    结果,
                    Ok(Err(crate::codex::goal_controller::恢复请求错误::结果未知))
                ) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(
            控制
                .开始(目标启动参数 {
                    操作: "retry".into(),
                    线程: "a".into(),
                    动作: 目标操作::恢复跟踪,
                    请求超时: Duration::from_secs(1),
                    完成超时: Duration::ZERO
                })
                .await
                .is_err()
        );
        drop(资源);
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 恢复本地未知后写帧终结前保留真实双租约() {
        use crate::codex::{
            app_server::{AppServerEvent, tests::test_app_server},
            connection::Codex连接,
            goal_controller::{
                目标启动参数, 目标控制事件, 目标控制器, 目标操作
            },
            goal_resume_lock::{目标租约, 锁范围, 锁错误},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 时间戳 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let 名称 = format!("twinny-recovery-local-{}-{时间戳}", std::process::id());
        let 目录 = 临时目录(std::env::temp_dir().join(名称));
        std::fs::create_dir(&目录.0).unwrap();
        let 放行 = 目录.0.join("release");
        let 脚本 = r#"$s=[Console]::OpenStandardInput(); $b=New-Object byte[] 4096; $n=0; while($n -lt 4096){$v=$s.Read($b,$n,4096-$n); if($v -eq 0){exit 2}; $n += $v}; [Console]::Out.WriteLine('{"method":"fixture/partial"}'); while(!(Test-Path -LiteralPath 'RELEASE')){Start-Sleep -Milliseconds 10}; $r=[IO.StreamReader]::new($s); $null=$r.ReadLine(); [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"a"}}}'); Start-Sleep -Seconds 60"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"method":"fixture/partial"}'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r rest; printf '%s\n' '{"id":1,"result":{"thread":{"id":"a"}}}'; exec sleep 60"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, _目标本地, mut 恢复本地) =
            目标控制器::启动带恢复本地通知(连接, 上游, 0);
        let 代次 = 控制
            .开始带代次(目标启动参数 {
                操作: "recover".into(),
                线程: "a".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "a".into(), 控制.clone()).unwrap());
        let 请求 = 资源
            .发起代次绑定请求带有序屏障(
                "recover".into(),
                代次,
                "thread/resume".into(),
                json!({"threadId":"a","padding":"x".repeat(2*1024*1024)}),
                Duration::from_secs(2),
                73,
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(目标控制事件::上游 {
                    事件: AppServerEvent::Notification(值),
                    ..
                }) = 事件.recv().await
                    && 值["method"] == "fixture/partial"
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
        let 通知 = tokio::time::timeout(Duration::from_secs(5), 恢复本地.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((通知.代次, 通知.请求令牌), (代次, 73));
        assert!(控制.恢复就绪("a".into()).await.is_err());
        assert!(控制.结束跟踪("a".into()).await.unwrap());
        let 请求结果 = 请求.await.unwrap();
        assert!(请求结果.结果.is_err());
        assert_eq!(请求结果.顺序, 恢复响应顺序::无可靠屏障);
        drop(资源);
        for 范围 in [锁范围::运行, 锁范围::恢复] {
            assert!(matches!(
                目标租约::获取(&目录.0, 范围, "a"),
                Err(锁错误::忙碌)
            ));
        }
        std::fs::write(&放行, "release").unwrap();
        for 范围 in [锁范围::运行, 锁范围::恢复] {
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    match 目标租约::获取(&目录.0, 范围, "a") {
                        Ok(锁) => {
                            drop(锁);
                            break;
                        }
                        Err(锁错误::忙碌) => {
                            tokio::time::sleep(Duration::from_millis(10)).await
                        }
                        Err(错误) => panic!("锁检查失败: {错误}"),
                    }
                }
            })
            .await
            .unwrap();
        }
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 恢复请求写中取消持双锁到真实帧结束且另一线程可用() {
        use crate::codex::{
            app_server::{AppServerEvent, tests::test_app_server},
            connection::Codex连接,
            goal_controller::{
                目标启动参数, 目标控制事件, 目标控制器, 目标操作
            },
            goal_resume_lock::{目标租约, 锁范围, 锁错误},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(
            format!("twinny-resume-frame-{}-{}",std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
        ));
        std::fs::create_dir(&目录.0).unwrap();
        let 放行 = 目录.0.join("release");
        let 脚本 = r#"$s=[Console]::OpenStandardInput(); $b=New-Object byte[] 4096; $n=0; while($n -lt 4096){$v=$s.Read($b,$n,4096-$n); if($v -eq 0){exit 2}; $n += $v}; [Console]::Out.WriteLine('{"method":"fixture/partial"}'); while(!(Test-Path -LiteralPath 'RELEASE')){Start-Sleep -Milliseconds 10}; $r=[IO.StreamReader]::new($s); $null=$r.ReadLine(); [Console]::Out.WriteLine('{"id":1,"result":{"thread":{"id":"a"}}}'); $next=$r.ReadLine()|ConvertFrom-Json; if($next.params.threadId -ne 'b'){exit 3}; [Console]::Out.WriteLine((@{id=$next.id;result=@{goal=@{threadId='b';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "''"));
        let 脚本_unix = r#"dd bs=4096 count=1 of=/dev/null 2>/dev/null; printf '%s\n' '{"method":"fixture/partial"}'; while [ ! -f 'RELEASE' ]; do sleep 0.01; done; IFS= read -r rest; printf '%s\n' '{"id":1,"result":{"thread":{"id":"a"}}}'; IFS= read -r next; case "$next" in *'"threadId":"b"'*) ;; *) exit 3;; esac; printf '%s\n' '{"id":2,"result":{"goal":{"threadId":"b","status":"active"}}}'; exec sleep 60"#.replace("RELEASE", &放行.to_string_lossy().replace("'", "'\\''"));
        let 进程 = test_app_server(&脚本, &脚本_unix).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        for 线程 in ["a", "b"] {
            控制
                .开始(目标启动参数 {
                    操作: format!("op-{线程}"),
                    线程: 线程.into(),
                    动作: 目标操作::恢复跟踪,
                    请求超时: Duration::from_secs(10),
                    完成超时: Duration::ZERO,
                })
                .await
                .unwrap();
        }
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "a".into(), 控制.clone()).unwrap());
        let 副本 = 资源.clone();
        let 请求 = tokio::spawn(async move {
            副本
                .请求(
                    "thread/resume".into(),
                    json!({"threadId":"a","padding":"x".repeat(2*1024*1024)}),
                    Duration::from_secs(10),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(目标控制事件::上游 {
                    事件: AppServerEvent::Notification(值),
                    ..
                }) = 事件.recv().await
                    && 值["method"] == "fixture/partial"
                {
                    break;
                }
            }
        })
        .await
        .unwrap();
        请求.abort();
        let _ = 请求.await;
        drop(资源);
        tokio::time::sleep(Duration::from_millis(100)).await;
        for 范围 in [锁范围::运行, 锁范围::恢复] {
            assert!(matches!(
                目标租约::获取(&目录.0, 范围, "a"),
                Err(锁错误::忙碌)
            ));
        }
        assert!(控制.开始恢复激活周期("a".into()).await.is_err());
        std::fs::write(&放行, "release").unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 目标租约::获取(&目录.0, 锁范围::运行, "a") {
                    Ok(锁) => {
                        drop(锁);
                        break;
                    }
                    Err(锁错误::忙碌) => tokio::time::sleep(Duration::from_millis(10)).await,
                    Err(错误) => panic!("锁检查失败: {错误}"),
                }
            }
        })
        .await
        .unwrap();
        let b = 恢复资源::获取(目录.0.clone(), "b".into(), 控制.clone()).unwrap();
        assert_eq!(
            b.请求(
                "thread/goal/get".into(),
                json!({"threadId":"b"}),
                Duration::from_secs(5)
            )
            .await
            .unwrap()["goal"]["status"],
            "active"
        );
        drop(b);
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 用户暂停与活动跟踪并存并按水位透传审批和另一线程() {
        use crate::codex::{
            app_server::{AppServerEvent, tests::test_app_server},
            connection::Codex连接,
            goal_controller::{
                目标启动参数, 目标控制事件, 目标控制器, 目标操作
            },
            goal_resume_store::{更新标记, 读取状态},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(
            format!("twinny-pause-rpc-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()),
        ));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"$a=[Console]::In.ReadLine()|ConvertFrom-Json; if($a.params.threadId -ne 'a'){exit 2}; [Console]::Out.WriteLine('{"method":"fixture/before","params":{"threadId":"a"}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approve","params":{"threadId":"a"}}'); $b=[Console]::In.ReadLine()|ConvertFrom-Json; if($b.params.threadId -ne 'b'){exit 3}; [Console]::Out.WriteLine('{"method":"fixture/b-received"}'); $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.id -ne 'approval' -or $r.result.ok -ne $true){exit 4}; [Console]::Out.WriteLine((@{id=$a.id;result=@{goal=@{threadId='a';status='active';updatedAt=42}}}|ConvertTo-Json -Compress -Depth 10)); [Console]::Out.WriteLine((@{id=$b.id;result=@{goal=@{threadId='b';status='active';updatedAt=9}}}|ConvertTo-Json -Compress -Depth 10)); $p=[Console]::In.ReadLine()|ConvertFrom-Json; if($p.method -ne 'thread/goal/set' -or $p.params.status -ne 'paused' -or $p.params.threadId -ne 'a'){exit 5}; [Console]::Out.WriteLine((@{id=$p.id;result=@{goal=@{threadId='a';status='paused';updatedAt=43}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r a; case "$a" in *'"threadId":"a"'*) ;; *) exit 2;; esac; printf '%s\n' '{"method":"fixture/before","params":{"threadId":"a"}}' '{"id":"approval","method":"approve","params":{"threadId":"a"}}'; IFS= read -r b; case "$b" in *'"threadId":"b"'*) ;; *) exit 3;; esac; printf '%s\n' '{"method":"fixture/b-received"}'; IFS= read -r r; case "$r" in *approval*true*) ;; *) exit 4;; esac; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"a","status":"active","updatedAt":42}}}' '{"id":2,"result":{"goal":{"threadId":"b","status":"active","updatedAt":9}}}'; IFS= read -r p; case "$p" in *thread/goal/set*paused*) ;; *) exit 5;; esac; printf '%s\n' '{"id":3,"result":{"goal":{"threadId":"a","status":"paused","updatedAt":43}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        for 线程 in ["a", "b"] {
            控制
                .开始(目标启动参数 {
                    操作: format!("op-{线程}"),
                    线程: 线程.into(),
                    动作: 目标操作::恢复跟踪,
                    请求超时: Duration::from_secs(5),
                    完成超时: Duration::ZERO,
                })
                .await
                .unwrap();
        }
        更新标记(&目录.0, "a", Some(42.0)).await.unwrap();
        let 暂停 = 用户暂停资源::获取(目录.0.clone(), "a".into(), 控制.clone()).unwrap();
        let a = tokio::spawn(async move { 暂停.暂停(Duration::from_secs(5)).await });
        let mut 最近序号 = 0;
        let 审批 = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.unwrap() {
                    目标控制事件::上游 {
                        序号,
                        事件: AppServerEvent::Notification(值),
                        ..
                    } => {
                        assert_eq!(序号, 最近序号 + 1);
                        最近序号 = 序号;
                        assert_eq!(值["method"], "fixture/before");
                    }
                    目标控制事件::服务端请求 {
                        序号, 请求, 线程,
                    ..
                    } => {
                        assert_eq!(序号, 最近序号 + 1);
                        最近序号 = 序号;
                        assert_eq!(线程.as_deref(), Some("a"));
                        break 请求;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        assert!(!a.is_finished());
        assert_eq!(读取状态(&目录.0).unwrap().标记("a").unwrap(), None);
        let 另控制 = 控制.clone();
        let b = tokio::spawn(async move {
            另控制
                .用户暂停请求(
                    "b".into(),
                    "thread/goal/get".into(),
                    json!({"threadId":"b"}),
                    Duration::from_secs(5),
                    Arc::new(|| true),
                )
                .await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(目标控制事件::上游 {
                    序号,
                    事件: AppServerEvent::Notification(值),
                    ..
                }) = 事件.recv().await
                {
                    assert_eq!(序号, 最近序号 + 1);
                    最近序号 = 序号;
                    assert_eq!(值["method"], "fixture/b-received");
                    break;
                }
            }
        })
        .await
        .unwrap();
        assert!(!a.is_finished());
        assert!(!b.is_finished());
        控制
            .回复服务端(审批["id"].clone(), json!({"ok":true}))
            .await
            .unwrap();
        assert_eq!(b.await.unwrap().unwrap()["goal"]["threadId"], "b");
        assert_eq!(a.await.unwrap().unwrap().unwrap()["status"], "paused");
        for 线程 in ["a", "b"] {
            assert!(
                控制
                    .开始(目标启动参数 {
                        操作: "duplicate".into(),
                        线程: 线程.into(),
                        动作: 目标操作::恢复跟踪,
                        请求超时: Duration::from_secs(5),
                        完成超时: Duration::ZERO
                    })
                    .await
                    .is_err()
            );
        }
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 真实恢复配置校验供应商并在不支持时核验模型强度() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::Codex连接,
            goal_controller::{目标启动参数, 目标控制器, 目标操作},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
            "twinny-resume-confirm-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"for($i=1;$i -le 5;$i++){ $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.method -ne 'thread/settings/update' -or $r.params.threadId -ne 't'){exit 2}; if($i -eq 3 -or $i -eq 5){if($r.params.collaborationMode.mode -ne 'default' -or $r.params.collaborationMode.settings.model -ne 'm' -or $r.params.collaborationMode.settings.reasoning_effort -ne 'high'){exit 3}} else {if($r.params.model -ne 'm' -or $r.params.effort -ne 'high'){exit 4}}; if($i -le 2){$o=@{id=$r.id;error=@{code=-32601;message='unsupported'}}} elseif($i -eq 5){$o=@{id=$r.id;error=@{code=-32000;message='secret-value'}}} else {$o=@{id=$r.id;result=@{}}}; [Console]::Out.WriteLine(($o|ConvertTo-Json -Compress -Depth 10)) }; Start-Sleep -Seconds 60"#,
            r#"i=1; while [ "$i" -le 5 ]; do IFS= read -r r; case "$r" in *thread/settings/update*'"threadId":"t"'*) ;; *) exit 2;; esac; case "$i" in 3|5) case "$r" in *collaborationMode*reasoning_effort*high*) ;; *) exit 3;; esac;; *) case "$r" in *'"model":"m"'*'"effort":"high"'*|*'"effort":"high"'*'"model":"m"'*) ;; *) exit 4;; esac;; esac; case "$i" in 1|2) printf '{"id":%s,"error":{"code":-32601,"message":"unsupported"}}\n' "$i";; 5) printf '{"id":5,"error":{"code":-32000,"message":"secret-value"}}\n';; *) printf '{"id":%s,"result":{}}\n' "$i";; esac; i=$((i+1)); done; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = 恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap();
        let 超时 = Duration::from_secs(5);
        let 正确 =
            json!({"thread":{"id":"t"},"modelProvider":"p","model":"m","reasoningEffort":"high"});
        let 错供应商 = json!({"thread":{"id":"t"},"modelProvider":"other","model":"m","reasoningEffort":"high"});
        assert_eq!(
            资源
                .确认恢复配置(&错供应商, "m", "p", Some("high"), 超时)
                .await,
            Err(恢复错误::设置不匹配)
        );
        let 错强度 =
            json!({"thread":{"id":"t"},"modelProvider":"p","model":"m","reasoningEffort":"low"});
        assert_eq!(
            资源
                .确认恢复配置(&错强度, "m", "p", Some("high"), 超时)
                .await,
            Err(恢复错误::设置未确认)
        );
        assert_eq!(
            资源.确认恢复配置(&正确, "m", "p", Some("high"), 超时).await,
            Ok(())
        );
        let 错误 = 资源
            .确认恢复配置(&正确, "m", "p", Some("high"), 超时)
            .await
            .unwrap_err();
        assert_eq!(错误, 恢复错误::设置未确认);
        assert!(!错误.to_string().contains("secret-value"));
        drop(资源);
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 真实恢复配置更新只对明确不支持回退读取确认() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::Codex连接,
            goal_controller::{目标启动参数, 目标控制器, 目标操作},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
            "twinny-resume-settings-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"for($i=0;$i -lt 3;$i++){ $r=[Console]::In.ReadLine()|ConvertFrom-Json; if($r.method -ne 'thread/settings/update' -or $r.params.threadId -ne 't' -or $r.params.model -ne 'm' -or $r.params.effort -ne 'high'){exit 2}; if($i -eq 0){$o=@{id=$r.id;result=@{}}} elseif($i -eq 1){$o=@{id=$r.id;error=@{code=-32601;message='unknown'}}} else {$o=@{id=$r.id;error=@{code=-32000;message='secret-value'}}}; [Console]::Out.WriteLine(($o|ConvertTo-Json -Compress -Depth 10)) }; Start-Sleep -Seconds 60"#,
            r#"i=1; while [ "$i" -le 3 ]; do IFS= read -r r; case "$r" in *thread/settings/update*'"model":"m"'*'"effort":"high"'*|*thread/settings/update*'"effort":"high"'*'"model":"m"'*) ;; *) exit 2;; esac; case "$i" in 1) printf '%s\n' '{"id":1,"result":{}}';; 2) printf '%s\n' '{"id":2,"error":{"code":-32601,"message":"unknown"}}';; 3) printf '%s\n' '{"id":3,"error":{"code":-32000,"message":"secret-value"}}';; esac; i=$((i+1)); done; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = 恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap();
        assert_eq!(
            资源
                .更新模型设置("m", Some("high"), Duration::from_secs(5))
                .await,
            Ok(true)
        );
        assert_eq!(
            资源
                .更新模型设置("m", Some("high"), Duration::from_secs(5))
                .await,
            Ok(false)
        );
        let 错误 = 资源
            .更新模型设置("m", Some("high"), Duration::from_secs(5))
            .await
            .unwrap_err();
        assert_eq!(错误, 恢复错误::设置未确认);
        assert!(!错误.to_string().contains("secret-value"));
        drop(资源);
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 真实管道持续通知下恢复响应屏障不等队列排空() {
        use crate::codex::{
            app_server::{AppServerEvent, tests::test_app_server},
            connection::{Codex连接, 连接错误},
            goal_controller::{
                目标启动参数, 目标控制事件, 目标控制器, 目标操作
            },
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
                "twinny-rpc-barrier-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"$r=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/before","params":{"threadId":"t"}}'); [Console]::Out.WriteLine('{"id":"approve","method":"item/commandExecution/requestApproval","params":{"threadId":"t"}}'); $a=[Console]::In.ReadLine()|ConvertFrom-Json; if ($a.id -ne 'approve') { exit 9 }; [Console]::Out.WriteLine((@{id=$r.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); for($i=0;$i -lt 60;$i++) { [Console]::Out.WriteLine('{"method":"fixture/after","params":{"threadId":"t","i":'+$i+'}}'); Start-Sleep -Milliseconds 5 }; Start-Sleep -Seconds 60"#,
            r#"IFS= read -r r; printf '%s\n' '{"method":"fixture/before","params":{"threadId":"t"}}' '{"id":"approve","method":"item/commandExecution/requestApproval","params":{"threadId":"t"}}'; IFS= read -r a; case "$a" in *approve*) ;; *) exit 9;; esac; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"active"}}}'; i=0; while [ "$i" -lt 60 ]; do printf '{"method":"fixture/after","params":{"threadId":"t","i":%s}}\n' "$i"; i=$((i+1)); sleep 0.005; done; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, mut 事件, _本地, _恢复, _失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        let 代次 = 控制
            .开始带代次(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap());
        let 回复 = 资源
            .发起请求带有序屏障(
                "thread/goal/get".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
                17,
            )
            .unwrap();
        let mut 之前 = false;
        loop {
            match tokio::time::timeout(Duration::from_secs(5), 事件.recv())
                .await
                .unwrap()
                .unwrap()
            {
                目标控制事件::上游 {
                    事件: AppServerEvent::Notification(v),
                    ..
                } if v["method"] == "fixture/before" => 之前 = true,
                目标控制事件::服务端请求 { 请求, .. } => {
                    assert!(之前);
                    控制
                        .回复服务端(请求["id"].clone(), json!({"decision":"accept"}))
                        .await
                        .unwrap();
                    break;
                }
                _ => {}
            }
        }
        let 结果 = tokio::time::timeout(Duration::from_secs(5), 回复)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(结果.顺序, 恢复响应顺序::已入队 { 请求令牌: 17 });
        assert_eq!(结果.结果.unwrap()["goal"]["status"], "active");
        tokio::time::timeout(Duration::from_secs(5), async {
            while 事件.len() < 5 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("后续通知未入队");
        let mut 快照 = false;
        loop {
            match tokio::time::timeout(Duration::from_secs(5), 事件.recv())
                .await
                .unwrap()
                .unwrap()
            {
                目标控制事件::目标变化 {
                    目标: Some(_), ..
                } => 快照 = true,
                目标控制事件::恢复响应屏障 {
                    操作,
                    线程,
                    代次: 实际,
                    请求令牌,
                    上游水位,
                } => {
                    assert!(快照);
                    assert_eq!(
                        (操作.as_str(), 线程.as_str(), 实际, 请求令牌),
                        ("op", "t", 代次, 17)
                    );
                    assert!(上游水位 >= 2);
                    break;
                }
                _ => {}
            }
        }
        assert!(!事件.is_empty(), "后续事件仍在队列中时屏障应可消费");
        drop(资源);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 恢复拒绝超时和失权不伪造可靠屏障() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::{Codex连接, 连接错误},
            goal_controller::{
                恢复请求错误, 目标启动参数, 目标控制器, 目标操作
            },
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
                "twinny-rpc-no-barrier-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            "$r=[Console]::In.ReadLine(); Start-Sleep -Seconds 60",
            "IFS= read -r r; exec sleep 60",
        )
        .await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _本地, mut 恢复本地, _失权) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        控制
            .开始(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap());
        let 拒绝 = 资源
            .发起请求带有序屏障(
                "not/allowed".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(2),
                1,
            )
            .unwrap()
            .await
            .unwrap();
        assert_eq!(拒绝.顺序, 恢复响应顺序::无可靠屏障);
        assert_eq!(拒绝.结果, Err(恢复错误::请求(恢复请求错误::不可用)));
        let 等待 = 资源
            .发起请求带有序屏障(
                "thread/goal/get".into(),
                json!({"threadId":"t"}),
                Duration::from_millis(100),
                2,
            )
            .unwrap();
        let 未知 = tokio::time::timeout(Duration::from_secs(3), 恢复本地.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(未知.请求令牌, 2);
        assert!(控制.恢复租约失权("t".into()).await.unwrap());
        let 结果 = tokio::time::timeout(Duration::from_secs(3), 等待)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(结果.顺序, 恢复响应顺序::无可靠屏障);
        assert!(matches!(
            结果.结果,
            Err(恢复错误::请求(恢复请求错误::租约失权) | 恢复错误::租约失权)
        ));
        drop(资源);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 带租约恢复请求保留稳定错误且不泄露远端内容() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::{Codex连接, 连接错误},
            goal_controller::{
                恢复请求错误, 目标启动参数, 目标控制器, 目标操作
            },
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
            "twinny-recovery-error-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"$r=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$r.id;error=@{code=-32601;message='secret-value'}}|ConvertTo-Json -Compress)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r r; printf '%s\n' '{"id":1,"error":{"code":-32601,"message":"secret-value"}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _本地, _恢复本地) =
            目标控制器::启动带恢复本地通知(连接, 上游, 0);
        控制
            .开始(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap());
        let 结果 = 资源
            .发起请求带令牌(
                "thread/settings/update".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
                1,
            )
            .unwrap()
            .await
            .unwrap();
        assert_eq!(结果, Err(恢复错误::请求(恢复请求错误::不支持)));
        assert!(!结果.unwrap_err().to_string().contains("secret-value"));
        drop(资源);
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 恢复就绪后移交运行锁并允许用户暂停取得恢复锁() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::{Codex连接, 连接错误},
            goal_controller::{目标启动参数, 目标控制器, 目标操作},
            goal_resume_lock::{目标租约, 锁范围, 锁错误},
            goal_send_guard::{保有租约直到发送终结, 本地写入终结, 终结未知},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
            "twinny-recovery-handoff-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"$r=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine((@{id=$r.id;result=@{goal=@{threadId='t';status='active'}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r r; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"active"}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动带空位(进程);
        let (控制, _事件, _本地, _恢复, mut 失权事件) =
            目标控制器::启动带运行租约通知(连接, 上游, 0);
        let 代次 = 控制
            .开始带代次(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap());
        let 资源 = match 资源.就绪后保留运行锁() {
            Err(资源) => 资源,
            Ok(_) => panic!("未就绪不得移交"),
        };
        资源
            .请求(
                "thread/goal/get".into(),
                json!({"threadId":"t"}),
                Duration::from_secs(5),
            )
            .await
            .unwrap();
        资源.恢复就绪().await.unwrap();
        let 副本 = 资源.clone();
        let 资源 = match 资源.就绪后保留运行锁() {
            Err(资源) => 资源,
            Ok(_) => panic!("仍有资源使用者不得移交"),
        };
        drop(副本);
        let (屏障发送, 屏障接收) = tokio::sync::oneshot::channel();
        let 终结 =
            保有租约直到发送终结(资源.运行锁.clone(), 资源.恢复锁.clone(), async move {
                屏障接收.await.map_err(|_| 终结未知)
            });
        let 运行锁 = match 资源.就绪后保留运行锁() {
            Ok(运行锁) => 运行锁,
            Err(_) => panic!("就绪后应能移交运行锁"),
        };
        assert!(matches!(
            目标租约::获取(&目录.0, 锁范围::运行, "t"),
            Err(锁错误::忙碌)
        ));
        assert!(matches!(
            用户暂停资源::获取(目录.0.clone(), "t".into(), 控制.clone()),
            Err(恢复错误::基础设施)
        ));
        let mut 失权监视 = 运行锁.订阅失权();
        let 锁目录 = std::fs::read_dir(&目录.0)
            .unwrap()
            .map(|项| 项.unwrap().path())
            .find(|路径| {
                路径
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("twinny-goal-running-")
            })
            .unwrap();
        let 原时间 = std::fs::metadata(&锁目录).unwrap().modified().unwrap();
        std::fs::remove_dir(&锁目录).unwrap();
        std::fs::create_dir(&锁目录).unwrap();
        std::fs::set_times(
            &锁目录,
            std::fs::FileTimes::new().set_modified(原时间 + Duration::from_secs(2)),
        )
        .unwrap();
        assert!(matches!(运行锁.检查(), Err(锁错误::失权)));
        失权监视.changed().await.unwrap();
        assert!(*失权监视.borrow());
        assert!(控制.运行租约失权("t".into(), 代次).await.unwrap());
        let 通知 = 失权事件.recv().await.unwrap();
        assert_eq!(
            (通知.操作.as_str(), 通知.线程.as_str(), 通知.代次),
            ("op", "t", 代次)
        );
        assert!(
            Arc::strong_count(&运行锁) >= 2,
            "失权不得释放尚未终结的写守卫"
        );
        assert!(matches!(
            用户暂停资源::获取(目录.0.clone(), "t".into(), 控制.clone()),
            Err(恢复错误::基础设施)
        ));
        屏障发送.send(本地写入终结::完整帧).unwrap();
        assert_eq!(终结.await.unwrap(), Ok(本地写入终结::完整帧));
        let 暂停 = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(暂停) =
                    用户暂停资源::获取(目录.0.clone(), "t".into(), 控制.clone())
                {
                    break 暂停;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        drop((暂停, 运行锁));
        assert!(matches!(控制.关闭().await, Err(连接错误::回收未知)));
    }

    #[tokio::test]
    async fn 真实用户暂停与恢复互斥且可在运行锁持有时撤销意图() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::Codex连接,
            goal_controller::目标控制器,
            goal_resume_lock::{目标租约, 锁范围, 锁错误},
            goal_resume_store::{更新标记, 读取状态},
        };
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
            "twinny-user-pause-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        更新标记(&目录.0, "t", Some(42.0)).await.unwrap();
        let 运行锁 = 目标租约::获取(&目录.0, 锁范围::运行, "t").unwrap();
        let 暂停 = 用户暂停资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap();
        assert!(matches!(
            目标租约::获取(&目录.0, 锁范围::恢复, "t"),
            Err(锁错误::忙碌)
        ));
        暂停.清除标记().await.unwrap();
        assert_eq!(读取状态(&目录.0).unwrap().标记("t").unwrap(), None);
        assert!(matches!(
            目标租约::获取(&目录.0, 锁范围::运行, "t"),
            Err(锁错误::忙碌)
        ));
        drop(暂停);
        let 恢复锁 = 目标租约::获取(&目录.0, 锁范围::恢复, "t").unwrap();
        drop((恢复锁, 运行锁));
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 真实恢复资源请求等待通知水位并透传审批() {
        use crate::codex::{
            app_server::{AppServerEvent, tests::test_app_server},
            connection::Codex连接,
            goal_controller::{
                目标启动参数, 目标控制事件, 目标控制器, 目标操作
            },
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
            "twinny-resume-rpc-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server(
            r#"$g=[Console]::In.ReadLine()|ConvertFrom-Json; [Console]::Out.WriteLine('{"method":"fixture/before","params":{"threadId":"t"}}'); [Console]::Out.WriteLine('{"id":"approval","method":"approve","params":{"threadId":"t"}}'); $a=[Console]::In.ReadLine()|ConvertFrom-Json; if($a.id -ne 'approval' -or $a.result.ok -ne $true){exit 2}; [Console]::Out.WriteLine((@{id=$g.id;result=@{goal=@{threadId='t';status='paused';updatedAt=42}}}|ConvertTo-Json -Compress -Depth 10)); Start-Sleep -Seconds 60"#,
            r#"IFS= read -r g; printf '%s\n' '{"method":"fixture/before","params":{"threadId":"t"}}' '{"id":"approval","method":"approve","params":{"threadId":"t"}}'; IFS= read -r a; case "$a" in *approval*true*) ;; *) exit 2 ;; esac; printf '%s\n' '{"id":1,"result":{"goal":{"threadId":"t","status":"paused","updatedAt":42}}}'; exec sleep 60"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let 代次 = 控制
            .开始带代次(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap());
        资源.写入标记("op".into(), 代次, Some(42.0)).await.unwrap();
        let 请求资源 = 资源.clone();
        let 请求 = tokio::spawn(async move {
            请求资源
                .请求(
                    "thread/goal/get".into(),
                    json!({"threadId":"t"}),
                    Duration::from_secs(5),
                )
                .await
        });
        let mut 最近序号 = 0;
        let mut 通知 = false;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match 事件.recv().await.expect("控制器提前退出") {
                    目标控制事件::上游 {
                        序号,
                        事件: AppServerEvent::Notification(事件),
                        ..
                    } => {
                        assert_eq!(序号, 最近序号 + 1);
                        最近序号 = 序号;
                        assert_eq!(事件["method"], "fixture/before");
                        通知 = true;
                    }
                    目标控制事件::服务端请求 {
                        序号, 线程, 请求,
                    ..
                    } => {
                        assert_eq!(序号, 最近序号 + 1);
                        assert!(通知);
                        assert_eq!(线程.as_deref(), Some("t"));
                        assert_eq!(请求["id"], "approval");
                        控制
                            .回复服务端(请求["id"].clone(), json!({"ok":true}))
                            .await
                            .unwrap();
                        break;
                    }
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        let 快照 = tokio::time::timeout(Duration::from_secs(5), 请求)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(快照["goal"]["status"], "paused");
        assert_eq!(资源.读取标记().await.unwrap(), Some(42.0));
        assert!(资源.恢复就绪().await.is_err());
        drop(资源);
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn 取消恢复操作后持有真实租约直到控制器完成封存() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::Codex连接,
            goal_controller::{目标启动参数, 目标控制器, 目标操作},
            goal_resume_lock::{目标租约, 锁范围, 锁错误},
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
            "twinny-resume-cancel-{}-{}", std::process::id(),
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
        )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        控制
            .开始(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = 恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap();
        let mut 操作 = Box::pin(资源.执行(std::future::pending::<Result<(), 恢复错误>>()));
        let mut 上下文 = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(操作.as_mut().poll(&mut 上下文).is_pending());
        drop(操作);
        drop(资源);
        for 范围 in [锁范围::运行, 锁范围::恢复] {
            assert!(matches!(
                目标租约::获取(&目录.0, 范围, "t"),
                Err(锁错误::忙碌)
            ));
        }
        tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match 目标租约::获取(&目录.0, 锁范围::恢复, "t") {
                    Ok(锁) => {
                        drop(锁);
                        break;
                    }
                    Err(锁错误::忙碌) => tokio::task::yield_now().await,
                    Err(错误) => panic!("获取恢复锁失败: {错误}"),
                }
            }
        })
        .await
        .unwrap();
        assert!(控制.开始恢复激活周期("t".into()).await.is_err());
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test]
    async fn 真实租约等待状态锁时失权不写入并封存控制器() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::Codex连接,
            goal_controller::{目标启动参数, 目标控制器, 目标操作},
            goal_resume_lock::{目标租约, 锁范围},
            goal_resume_store::读取状态,
        };
        use std::time::Duration;
        struct 临时目录(std::path::PathBuf);
        impl Drop for 临时目录 {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let 目录 = 临时目录(std::env::temp_dir().join(format!(
                "twinny-resume-real-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            )));
        std::fs::create_dir(&目录.0).unwrap();
        let 进程 = test_app_server("Start-Sleep -Seconds 60", "exec sleep 60").await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        let 代次 = 控制
            .开始带代次(目标启动参数 {
                操作: "op".into(),
                线程: "t".into(),
                动作: 目标操作::恢复跟踪,
                请求超时: Duration::from_secs(5),
                完成超时: Duration::ZERO,
            })
            .await
            .unwrap();
        let 资源 = Arc::new(恢复资源::获取(目录.0.clone(), "t".into(), 控制.clone()).unwrap());
        资源.写入标记("op".into(), 代次, Some(42.0)).await.unwrap();
        assert_eq!(资源.读取标记().await.unwrap(), Some(42.0));
        let 状态锁 = 目标租约::获取(&目录.0, 锁范围::状态, "").unwrap();
        let 写资源 = 资源.clone();
        let mut 写入 =
            tokio::spawn(async move { 写资源.写入标记("op".into(), 代次, Some(43.0)).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(150), &mut 写入)
                .await
                .is_err()
        );
        let 运行目录 = std::fs::read_dir(&目录.0)
            .unwrap()
            .map(|项| 项.unwrap().path())
            .find(|路径| {
                路径.is_dir()
                    && 路径
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("twinny-goal-running-")
            })
            .unwrap();
        std::fs::remove_dir(运行目录).unwrap();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(2), 写入)
                .await
                .unwrap()
                .unwrap(),
            Err(恢复错误::租约失权)
        ));
        drop(状态锁);
        assert_eq!(读取状态(&目录.0).unwrap().标记("t").unwrap(), Some(42.0));
        assert!(控制.开始恢复激活周期("t".into()).await.is_err());
        drop(资源);
        assert!(matches!(
            控制.关闭().await,
            Err(crate::codex::connection::连接错误::回收未知)
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn 状态写入首次轮询前取消不会启动写入() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        let 接收槽 = Arc::new(Mutex::new(None));
        let 检查次数 = Arc::new(AtomicUsize::new(0));
        let 已写入 = Arc::new(AtomicBool::new(false));
        let (运行, 运行通知) = tokio::sync::watch::channel(false);
        let (恢复, 恢复通知) = tokio::sync::watch::channel(false);
        let (封存, 等封存) = tokio::sync::oneshot::channel();
        let 接收 = 持租约执行状态写入(
            Arc::new(()),
            Arc::new(()),
            {
                let 接收槽 = 接收槽.clone();
                let 检查次数 = 检查次数.clone();
                move |_| {
                    if 检查次数.fetch_add(1, Ordering::SeqCst) == 1 {
                        drop(接收槽.lock().unwrap().take());
                    }
                    true
                }
            },
            运行通知,
            恢复通知,
            {
                let 已写入 = 已写入.clone();
                async move {
                    已写入.store(true, Ordering::SeqCst);
                    Ok(())
                }
            },
            || async move {
                let _ = 封存.send(());
            },
        );
        *接收槽.lock().unwrap() = Some(接收);
        等封存.await.unwrap();
        assert!(!已写入.load(Ordering::SeqCst));
        assert_eq!(检查次数.load(Ordering::SeqCst), 2);
        drop((运行, 恢复));
    }

    #[tokio::test(flavor = "current_thread")]
    async fn 状态写入完成后发送失败仍先封存再释放租约() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct 租约(Arc<AtomicUsize>);
        impl Drop for 租约 {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        let 接收槽 = Arc::new(Mutex::new(None));
        let 检查次数 = Arc::new(AtomicUsize::new(0));
        let 释放数 = Arc::new(AtomicUsize::new(0));
        let (运行, 运行通知) = tokio::sync::watch::channel(false);
        let (恢复, 恢复通知) = tokio::sync::watch::channel(false);
        let (封存, 等封存) = tokio::sync::oneshot::channel();
        let 接收 = 持租约执行状态写入(
            Arc::new(租约(释放数.clone())),
            Arc::new(租约(释放数.clone())),
            {
                let 接收槽 = 接收槽.clone();
                let 检查次数 = 检查次数.clone();
                move |_| {
                    if 检查次数.fetch_add(1, Ordering::SeqCst) == 2 {
                        drop(接收槽.lock().unwrap().take());
                    }
                    true
                }
            },
            运行通知,
            恢复通知,
            async { Ok(()) },
            {
                let 释放数 = 释放数.clone();
                || async move {
                    assert_eq!(释放数.load(Ordering::SeqCst), 0);
                    let _ = 封存.send(());
                }
            },
        );
        *接收槽.lock().unwrap() = Some(接收);
        等封存.await.unwrap();
        tokio::task::yield_now().await;
        assert_eq!(释放数.load(Ordering::SeqCst), 2);
        assert_eq!(检查次数.load(Ordering::SeqCst), 4);
        drop((运行, 恢复));
    }

    #[tokio::test]
    async fn 状态写入期间失权或调用方取消仍持有两把租约直到写入完成() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        struct 租约(Arc<AtomicUsize>);
        impl Drop for 租约 {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        for 取消等待 in [false, true] {
            let 释放数 = Arc::new(AtomicUsize::new(0));
            let (运行, 运行通知) = tokio::sync::watch::channel(false);
            let (恢复, 恢复通知) = tokio::sync::watch::channel(false);
            let (已开始, 等开始) = tokio::sync::oneshot::channel();
            let (放行, 等放行) = std::sync::mpsc::channel();
            let (已封存, 等封存) = tokio::sync::oneshot::channel();
            let 结果 = 持租约执行状态写入(
                Arc::new(租约(释放数.clone())),
                Arc::new(租约(释放数.clone())),
                |_| true,
                运行通知,
                恢复通知,
                async move {
                    tokio::task::spawn_blocking(move || {
                        let _ = 已开始.send(());
                        let _ = 等放行.recv();
                    })
                    .await
                    .map_err(|_| 恢复错误::基础设施)
                },
                || async {
                    let _ = 已封存.send(());
                },
            );
            等开始.await.unwrap();
            if 取消等待 {
                drop(结果);
                tokio::time::timeout(std::time::Duration::from_secs(1), 等封存)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(释放数.load(Ordering::SeqCst), 0);
                放行.send(()).unwrap();
            } else {
                恢复.send_replace(true);
                tokio::time::timeout(std::time::Duration::from_secs(1), 等封存)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(释放数.load(Ordering::SeqCst), 0);
                放行.send(()).unwrap();
                assert!(matches!(结果.await.unwrap(), Err(恢复错误::租约失权)));
            }
            tokio::time::timeout(std::time::Duration::from_secs(1), async {
                while 释放数.load(Ordering::SeqCst) != 2 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            drop((运行, 恢复));
        }
    }

    #[tokio::test]
    async fn 双租约任一失权中断等待并执行封存() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        for 失权运行锁 in [true, false] {
            let (运行, 运行通知) = tokio::sync::watch::channel(false);
            let (恢复, 恢复通知) = tokio::sync::watch::channel(false);
            let 已封存 = AtomicUsize::new(0);
            let mut 保护 = 双租约保护::新建(&|| true, &|| true, 运行通知, 恢复通知);
            let 操作 = async {
                if 失权运行锁 {
                    运行.send_replace(true);
                } else {
                    恢复.send_replace(true);
                }
                std::future::pending::<Result<(), 恢复错误>>().await
            };
            let 结果 = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                保护.执行(操作, || async {
                    已封存.fetch_add(1, Ordering::SeqCst);
                }),
            )
            .await
            .unwrap();
            assert!(matches!(结果, Err(恢复错误::租约失权)));
            assert_eq!(已封存.load(Ordering::SeqCst), 1);
        }
    }

    #[tokio::test]
    async fn 租约通知通道关闭视为失权() {
        let (运行, 运行通知) = tokio::sync::watch::channel(false);
        let (恢复, 恢复通知) = tokio::sync::watch::channel(false);
        let mut 保护 = 双租约保护::新建(&|| true, &|| true, 运行通知, 恢复通知);
        let 结果 = 保护
            .执行(
                async {
                    drop(运行);
                    Ok(())
                },
                || async {},
            )
            .await;
        assert!(matches!(结果, Err(恢复错误::租约失权)));
        drop(恢复);
    }

    #[tokio::test]
    async fn 操作前后均检查两锁且失权后不启动下一操作() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        for 失权运行锁 in [true, false] {
            let (运行, 运行通知) = tokio::sync::watch::channel(false);
            let (恢复, 恢复通知) = tokio::sync::watch::channel(false);
            let 运行有效 = AtomicBool::new(true);
            let 恢复有效 = AtomicBool::new(true);
            let 运行检查次数 = AtomicUsize::new(0);
            let 恢复检查次数 = AtomicUsize::new(0);
            let 封存次数 = AtomicUsize::new(0);
            let 已执行 = AtomicUsize::new(0);
            let 检查运行 = || {
                运行检查次数.fetch_add(1, Ordering::SeqCst);
                运行有效.load(Ordering::SeqCst)
            };
            let 检查恢复 = || {
                恢复检查次数.fetch_add(1, Ordering::SeqCst);
                恢复有效.load(Ordering::SeqCst)
            };
            let mut 保护 = 双租约保护::新建(&检查运行, &检查恢复, 运行通知, 恢复通知);
            // 模拟响应或状态写入已经发生、但事后检查发现失权。
            let 结果 = 保护
                .执行(
                    async {
                        已执行.fetch_add(1, Ordering::SeqCst);
                        if 失权运行锁 {
                            运行有效.store(false, Ordering::SeqCst);
                        } else {
                            恢复有效.store(false, Ordering::SeqCst);
                        }
                        Ok(())
                    },
                    || async {
                        封存次数.fetch_add(1, Ordering::SeqCst);
                    },
                )
                .await;
            assert!(matches!(结果, Err(恢复错误::租约失权)));
            assert_eq!(已执行.load(Ordering::SeqCst), 1);
            assert_eq!(运行检查次数.load(Ordering::SeqCst), 2);
            assert_eq!(恢复检查次数.load(Ordering::SeqCst), 2);
            let 结果 = 保护
                .执行(
                    async {
                        已执行.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    },
                    || async {
                        封存次数.fetch_add(1, Ordering::SeqCst);
                    },
                )
                .await;
            assert!(matches!(结果, Err(恢复错误::租约失权)));
            assert_eq!(已执行.load(Ordering::SeqCst), 1);
            assert_eq!(封存次数.load(Ordering::SeqCst), 2);
            drop((运行, 恢复));
        }
    }

    struct 守卫(&'static str, Arc<Mutex<Vec<String>>>);
    impl Drop for 守卫 {
        fn drop(&mut self) {
            self.1.lock().unwrap().push(format!("释放:{}", self.0));
        }
    }

    struct 环境 {
        操作: Arc<Mutex<Vec<String>>>,
        标记: Option<f64>,
        状态: String,
        供应商: String,
        模型: String,
        强度: Option<String>,
        设置可用: bool,
        暂停请求: bool,
        修改暂停时间: bool,
        暂停失败: bool,
        就绪失败: bool,
        恢复配置: Option<Value>,
        暂停时间: i64,
    }
    impl 环境 {
        fn 新建(状态: &str, 标记: Option<f64>) -> Self {
            Self {
                操作: Arc::new(Mutex::new(Vec::new())),
                标记,
                状态: 状态.into(),
                供应商: "provider".into(),
                模型: "model".into(),
                强度: Some("high".into()),
                设置可用: true,
                暂停请求: false,
                修改暂停时间: false,
                暂停失败: false,
                就绪失败: false,
                恢复配置: None,
                暂停时间: 42,
            }
        }
        fn 记录(&self, 名称: &str) {
            self.操作.lock().unwrap().push(名称.into());
        }
    }
    impl 恢复环境 for 环境 {
        type 锁 = 守卫;
        type 跟踪守卫 = 守卫;
        async fn 获取运行锁(&mut self, _: &str) -> Result<守卫, 恢复错误> {
            self.记录("运行锁");
            Ok(守卫("运行锁", self.操作.clone()))
        }
        async fn 获取恢复锁(&mut self, _: &str) -> Result<守卫, 恢复错误> {
            self.记录("恢复锁");
            Ok(守卫("恢复锁", self.操作.clone()))
        }
        async fn 读取标记(&mut self, _: &str) -> Result<Option<f64>, 恢复错误> {
            self.记录("读取标记");
            Ok(self.标记)
        }
        async fn 写入标记(&mut self, _: &str, 值: f64) -> Result<(), 恢复错误> {
            self.记录(&format!("标记:{值}"));
            self.标记 = Some(值);
            Ok(())
        }
        async fn 清除标记(&mut self, _: &str) -> Result<(), 恢复错误> {
            self.记录("清除标记");
            self.标记 = None;
            Ok(())
        }
        async fn 开始跟踪(&mut self, _: &str) -> Result<守卫, 恢复错误> {
            self.记录("跟踪");
            Ok(守卫("跟踪", self.操作.clone()))
        }
        async fn 确认新激活周期(&mut self, _: &str) -> Result<(), 恢复错误> {
            self.记录("新周期");
            Ok(())
        }
        async fn 恢复就绪(&mut self, _: &str) -> Result<(), 恢复错误> {
            self.记录("就绪");
            if self.就绪失败 {
                Err(恢复错误::基础设施)
            } else {
                Ok(())
            }
        }
        async fn 更新设置(
            &mut self,
            _: &str,
            _: &str,
            _: Option<&str>,
        ) -> Result<bool, 恢复错误> {
            self.记录("确认设置");
            Ok(self.设置可用)
        }
        async fn 请求(&mut self, 方法: &str, 参数: Value) -> Result<Value, 恢复错误> {
            self.记录(&format!("{方法}:{}", 参数["status"].as_str().unwrap_or("")));
            if self.暂停请求 && 方法 == "thread/goal/get" {
                std::future::pending::<()>().await;
            }
            if self.修改暂停时间 && 方法 == "thread/settings/update" {
                self.暂停时间 = 43;
            }
            match 方法 {
                "thread/goal/get" => Ok(
                    json!({"goal":{"threadId":"t","status":self.状态,"updatedAt":self.暂停时间}}),
                ),
                "thread/goal/set" => {
                    if self.暂停失败 && 参数["status"] == "paused" {
                        return Err(恢复错误::基础设施);
                    }
                    self.状态 = 参数["status"].as_str().unwrap().into();
                    Ok(
                        json!({"goal":{"threadId":"t","status":self.状态,"updatedAt":self.暂停时间}}),
                    )
                }
                "thread/resume" => {
                    self.恢复配置 = 参数.get("config").cloned();
                    Ok(
                        json!({"thread":{"id":"t"},"model":self.模型,"modelProvider":self.供应商,"reasoningEffort":self.强度}),
                    )
                }
                "thread/settings/update" => Ok(json!({})),
                _ => Err(恢复错误::基础设施),
            }
        }
    }
    fn 参数() -> 恢复参数 {
        恢复参数 {
            线程: "t".into(),
            模型: "model".into(),
            供应商: "provider".into(),
            强度: Some("high".into()),
            会话参数: Map::new(),
        }
    }

    #[tokio::test]
    async fn 活动目标先持久暂停再确认设置和激活并保留运行锁() {
        let mut 环境 = 环境::新建("active", None);
        let 结果 = 恢复目标(&mut 环境, 参数()).await.unwrap();
        assert_eq!(结果.目标["status"], "active");
        assert_eq!(环境.标记, None);
        assert_eq!(
            环境.恢复配置.as_ref().unwrap()["model_reasoning_effort"],
            "high"
        );
        assert_eq!(
            *环境.操作.lock().unwrap(),
            [
                "运行锁",
                "恢复锁",
                "跟踪",
                "读取标记",
                "thread/goal/get:",
                "标记:-1",
                "thread/goal/set:paused",
                "标记:42",
                "thread/resume:",
                "确认设置",
                "thread/settings/update:",
                "读取标记",
                "thread/goal/get:",
                "新周期",
                "thread/goal/set:active",
                "清除标记",
                "就绪",
                "释放:恢复锁"
            ]
        );
        drop(结果);
        let 日志 = 环境.操作.lock().unwrap();
        assert!(日志.contains(&"释放:运行锁".to_string()));
        assert!(日志.contains(&"释放:跟踪".to_string()));
    }

    #[tokio::test]
    async fn 用户暂停先持锁清除意图即使暂停响应失败也不保留恢复标记() {
        let mut 环境 = 环境::新建("active", Some(42.0));
        环境.暂停失败 = true;
        assert_eq!(用户暂停目标(&mut 环境, "t").await, Err(恢复错误::基础设施));
        assert_eq!(环境.标记, None);
        assert_eq!(
            *环境.操作.lock().unwrap(),
            [
                "恢复锁",
                "清除标记",
                "thread/goal/get:",
                "thread/goal/set:paused",
                "释放:恢复锁"
            ]
        );
    }

    #[tokio::test]
    async fn 用户暂停查询超时也先撤销持久恢复意图() {
        let mut 环境 = 环境::新建("paused", Some(42.0));
        环境.暂停请求 = true;
        assert!(
            tokio::time::timeout(
                std::time::Duration::from_millis(20),
                用户暂停目标(&mut 环境, "t")
            )
            .await
            .is_err()
        );
        assert_eq!(环境.标记, None);
        assert_eq!(
            *环境.操作.lock().unwrap(),
            ["恢复锁", "清除标记", "thread/goal/get:", "释放:恢复锁"]
        );
    }

    #[tokio::test]
    async fn 冲突推理强度在任何上游操作之前拒绝() {
        let mut 环境 = 环境::新建("active", None);
        let mut 参数 = 参数();
        参数
            .会话参数
            .insert("config".into(), json!({"model_reasoning_effort":"low"}));
        assert!(matches!(
            恢复目标(&mut 环境, 参数).await,
            Err(恢复错误::设置不匹配)
        ));
        assert!(环境.操作.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn 用户暂停或失配标记绝不激活() {
        for 标记 in [None, Some(41.0), Some(-1.0)] {
            let mut 环境 = 环境::新建("paused", 标记);
            assert!(matches!(
                恢复目标(&mut 环境, 参数()).await,
                Err(恢复错误::用户暂停)
            ));
            assert_eq!(环境.状态, "paused");
            assert_eq!(环境.标记, 标记);
            let 操作 = 环境.操作.lock().unwrap();
            assert!(!操作.iter().any(|项| 项.starts_with("thread/goal/set")));
            assert!(操作.contains(&"释放:跟踪".to_string()));
            assert!(操作.contains(&"释放:运行锁".to_string()));
        }
    }

    #[tokio::test]
    async fn 已确认的临时暂停可在检查设置后恢复() {
        let mut 环境 = 环境::新建("paused", Some(42.0));
        let 结果 = 恢复目标(&mut 环境, 参数()).await.unwrap();
        assert_eq!(结果.目标["status"], "active");
        assert!(!环境.操作.lock().unwrap().contains(&"标记:-1".to_string()));
    }

    #[tokio::test]
    async fn 设置不匹配时保留暂停标记且不激活() {
        for 修改 in ["provider", "model", "effort"] {
            let mut 环境 = 环境::新建("active", None);
            match 修改 {
                "provider" => 环境.供应商 = "other".into(),
                "model" => {
                    环境.模型 = "other".into();
                    环境.设置可用 = false;
                }
                _ => {
                    环境.强度 = Some("low".into());
                    环境.设置可用 = false;
                }
            }
            assert!(恢复目标(&mut 环境, 参数()).await.is_err());
            assert_eq!(环境.状态, "paused");
            assert_eq!(环境.标记, Some(42.0));
            assert!(
                !环境
                    .操作
                    .lock()
                    .unwrap()
                    .contains(&"thread/goal/set:active".into())
            );
        }
    }
    #[tokio::test]
    async fn 激活前发现暂停变化则拒绝恢复() {
        let mut 环境 = 环境::新建("active", None);
        环境.修改暂停时间 = true;
        assert!(matches!(
            恢复目标(&mut 环境, 参数()).await,
            Err(恢复错误::用户暂停)
        ));
        assert_eq!(环境.状态, "paused");
        assert_eq!(环境.标记, Some(42.0));
        assert!(
            !环境
                .操作
                .lock()
                .unwrap()
                .contains(&"thread/goal/set:active".into())
        );
    }

    #[tokio::test]
    async fn 取消等待时释放跟踪和两个锁() {
        let mut 环境 = 环境::新建("active", None);
        环境.暂停请求 = true;
        let 操作 = 环境.操作.clone();
        let 任务 = tokio::spawn(async move { 恢复目标(&mut 环境, 参数()).await });
        loop {
            if 操作.lock().unwrap().contains(&"thread/goal/get:".into()) {
                break;
            }
            tokio::task::yield_now().await;
        }
        任务.abort();
        assert!(matches!(任务.await, Err(错误) if 错误.is_cancelled()));
        let 操作 = 操作.lock().unwrap();
        for 名称 in ["释放:跟踪", "释放:恢复锁", "释放:运行锁"] {
            assert!(操作.contains(&名称.to_string()));
        }
    }
}
