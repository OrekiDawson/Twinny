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
    #[error("Goal coordination is sealed; reconcile the outcome before retrying")]
    协调已封存,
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

/// 单线程的恢复和用户暂停事务共享同一组真实租约与持久状态。
/// 仅供尚未接入生产的适配器使用；所有上游写入者必须遵守同一协议。
/// 共享恢复入口复用此服务持有的租约；旧入口仍自行获取租约。
#[derive(Clone)]
pub struct 目标协调服务 {
    内部: std::sync::Arc<协调内部>,
}

struct 协调内部 {
    目录: std::path::PathBuf,
    线程: String,
    运行锁: std::sync::Arc<super::goal_resume_lock::目标租约>,
    恢复锁: std::sync::Arc<super::goal_resume_lock::目标租约>,
    _运行守卫: Option<共享运行守卫>,
    封存: tokio::sync::Mutex<bool>,
    绑定: std::sync::Mutex<
        Option<(
            super::goal_controller::目标控制器,
            String,
            u64,
            std::time::Duration,
        )>,
    >,
}

struct 共享运行守卫 {
    守卫: Option<std::sync::Arc<super::goal_unknown_store::RunningGuard>>,
    已释放: std::sync::Arc<tokio::sync::Notify>,
}

impl Drop for 共享运行守卫 {
    fn drop(&mut self) {
        drop(self.守卫.take());
        self.已释放.notify_one();
    }
}

/// 仅在服务事务闭包内借用；不得将未完成的上游操作分离出去。
pub struct 目标协调会话<'a> {
    内部: &'a 协调内部,
}

impl 目标协调服务 {
    pub fn 持守卫获取(
        目录: std::path::PathBuf,
        线程: String,
        守卫: std::sync::Arc<super::goal_unknown_store::RunningGuard>,
        已释放: std::sync::Arc<tokio::sync::Notify>,
    ) -> Result<Self, 恢复错误> {
        use super::goal_resume_lock::{目标租约, 锁范围};
        let 运行锁 = 守卫.lease_for(&目录, &线程).ok_or(恢复错误::参数无效)?;
        守卫.check().map_err(|_| 恢复错误::租约失权)?;
        let 恢复锁 = std::sync::Arc::new(
            目标租约::接替过期(&目录, 锁范围::恢复, &线程)
                .map_err(|_| 恢复错误::基础设施)?,
        );
        Ok(Self {
            内部: std::sync::Arc::new(协调内部 {
                目录,
                线程,
                运行锁,
                恢复锁,
                _运行守卫: Some(共享运行守卫 {
                    守卫: Some(守卫),
                    已释放,
                }),
                封存: tokio::sync::Mutex::new(false),
                绑定: std::sync::Mutex::new(None),
            }),
        })
    }

    pub async fn 绑定运行(
        &self,
        控制器: super::goal_controller::目标控制器,
        操作: String,
        代次: u64,
        超时: std::time::Duration,
    ) -> Result<(), 恢复错误> {
        let 服务 = self.clone();
        tokio::task::spawn_blocking(move || 服务.同步绑定运行(控制器, 操作, 代次, 超时))
            .await
            .map_err(|_| 恢复错误::基础设施)?
    }

    fn 同步绑定运行(
        &self,
        控制器: super::goal_controller::目标控制器,
        操作: String,
        代次: u64,
        超时: std::time::Duration,
    ) -> Result<(), 恢复错误> {
        if 操作.is_empty()
            || 代次 == 0
            || 超时.is_zero()
            || self.内部.运行锁.检查().is_err()
            || self.内部.恢复锁.检查().is_err()
        {
            return Err(恢复错误::参数无效);
        }
        let mut 绑定 = self.内部.绑定.lock().map_err(|_| 恢复错误::基础设施)?;
        if 绑定.is_some() {
            return Err(恢复错误::参数无效);
        }
        *绑定 = Some((控制器, 操作, 代次, 超时));
        Ok(())
    }
    pub fn 获取(目录: std::path::PathBuf, 线程: String) -> Result<Self, 恢复错误> {
        use super::goal_resume_lock::{目标租约, 锁范围};
        if 线程.is_empty() {
            return Err(恢复错误::参数无效);
        }
        let 运行锁 = std::sync::Arc::new(
            目标租约::获取(&目录, 锁范围::运行, &线程).map_err(|_| 恢复错误::基础设施)?,
        );
        let 恢复锁 = std::sync::Arc::new(
            目标租约::接替过期(&目录, 锁范围::恢复, &线程)
                .map_err(|_| 恢复错误::基础设施)?,
        );
        Ok(Self {
            内部: std::sync::Arc::new(协调内部 {
                目录,
                线程,
                运行锁,
                恢复锁,
                _运行守卫: None,
                封存: tokio::sync::Mutex::new(false),
                绑定: std::sync::Mutex::new(None),
            }),
        })
    }

    /// 恢复和暂停均须通过此入口。接收方取消后，已开始的事务仍持锁运行至结束。
    /// 错误、失权、panic 或发送结果时接收方已关闭均封存服务，须重新核对状态。
    /// 调用方不得取消闭包内正在执行的状态写入或分离上游操作；运行时关闭不受保护。
    pub fn 执行<T, F>(&self, 操作: F) -> tokio::sync::oneshot::Receiver<Result<T, 恢复错误>>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(
                &'a 目标协调会话<'a>,
            ) -> std::pin::Pin<
                Box<dyn Future<Output = Result<T, 恢复错误>> + Send + 'a>,
            > + Send
            + 'static,
    {
        self.执行内部(操作, false)
    }

    fn 执行内部<T, F>(
        &self,
        操作: F,
        允许未派发: bool,
    ) -> tokio::sync::oneshot::Receiver<Result<T, 恢复错误>>
    where
        T: Send + 'static,
        F: for<'a> FnOnce(
                &'a 目标协调会话<'a>,
            ) -> std::pin::Pin<
                Box<dyn Future<Output = Result<T, 恢复错误>> + Send + 'a>,
            > + Send
            + 'static,
    {
        let 内部 = self.内部.clone();
        let (发送, 接收) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let mut 封存 = 内部.封存.lock().await;
            if 发送.is_closed() {
                return;
            }
            if *封存 {
                let _ = 发送.send(Err(恢复错误::协调已封存));
                return;
            }
            *封存 = true;
            let 会话 = 目标协调会话 { 内部: &内部 };
            let 结果 = match 会话.检查租约().await {
                Ok(()) => 操作(&会话).await,
                Err(错误) => Err(错误),
            };
            let 结果 = match 会话.检查租约().await {
                Ok(()) => 结果,
                Err(错误) => Err(错误),
            };
            let 可继续 = 结果.is_ok()
                || (允许未派发
                    && matches!(
                        结果,
                        Err(恢复错误::请求(
                            super::goal_controller::恢复请求错误::不可用
                        ))
                    ));
            if !可继续 {
                let 绑定 = 内部.绑定.lock().ok().and_then(|绑定| 绑定.clone());
                if let Some((控制器, 操作, 代次, _)) = 绑定 {
                    let _ = 控制器.恢复租约失权绑定(操作, 内部.线程.clone(), 代次).await;
                }
            }
            let 已交付 = 发送.send(结果).is_ok();
            if 已交付 && 可继续 {
                *封存 = false;
            } else if 可继续 {
                let 绑定 = 内部.绑定.lock().ok().and_then(|绑定| 绑定.clone());
                if let Some((控制器, 操作, 代次, _)) = 绑定 {
                    let _ = 控制器.恢复租约失权绑定(操作, 内部.线程.clone(), 代次).await;
                }
            }
        });
        接收
    }

    /// 必须持续消费控制器事件；返回的跟踪守卫须保留至目标事件流结束。
    pub fn 恢复(
        &self,
        mut 环境: 真实恢复环境,
        参数: 恢复参数,
    ) -> tokio::sync::oneshot::Receiver<
        Result<恢复结果<std::sync::Arc<super::goal_resume_lock::目标租约>, 真实跟踪守卫>, 恢复错误>,
    > {
        self.执行(move |会话| {
            Box::pin(async move {
                if 参数.线程 != 会话.内部.线程
                    || 环境.目录 != 会话.内部.目录
                    || 环境.运行锁.is_some()
                    || 环境.恢复锁.is_some()
                    || 环境.资源.is_some()
                    || 环境.共享租约.is_some()
                {
                    return Err(恢复错误::参数无效);
                }
                环境.共享租约 = Some((
                    会话.内部.线程.clone(),
                    会话.内部.运行锁.clone(),
                    会话.内部.恢复锁.clone(),
                ));
                let 结果 = 恢复目标(&mut 环境, 参数).await?;
                *会话.内部.绑定.lock().map_err(|_| 恢复错误::基础设施)? = Some((
                    环境.控制器.clone(),
                    结果.跟踪.操作.clone(),
                    结果.跟踪.代次,
                    环境.请求超时,
                ));
                Ok(结果)
            })
        })
    }

    /// 暂停与恢复串行；调用方必须保留恢复结果中的跟踪守卫并消费控制器事件。
    pub fn 暂停(&self) -> tokio::sync::oneshot::Receiver<Result<Option<Value>, 恢复错误>> {
        self.执行(move |会话| {
            Box::pin(async move {
                let (控制器, 操作, 代次, 超时) = 会话
                    .内部
                    .绑定
                    .lock()
                    .map_err(|_| 恢复错误::基础设施)?
                    .clone()
                    .ok_or(恢复错误::基础设施)?;
                let 资源 = std::sync::Arc::new(恢复资源 {
                    目录: 会话.内部.目录.clone(),
                    线程: 会话.内部.线程.clone(),
                    操作,
                    代次,
                    控制器,
                    运行锁: 会话.内部.运行锁.clone(),
                    恢复锁: 会话.内部.恢复锁.clone(),
                });
                会话.写入标记(None).await?;
                let 线程 = 会话.线程();
                let 快照 = 资源
                    .发起运行暂停请求(
                        "thread/goal/get".into(),
                        json!({"threadId":线程}),
                        超时,
                    )
                    .await
                    .map_err(|_| 恢复错误::基础设施)??;
                let Some(当前) = 校验可选目标(&快照, 线程)? else {
                    return Ok(None);
                };
                if 当前["status"] != "active" {
                    return Ok(Some(当前.clone()));
                }
                let 响应 = 资源
                    .发起运行暂停请求(
                        "thread/goal/set".into(),
                        json!({"threadId":线程,"status":"paused","origin":"user"}),
                        超时,
                    )
                    .await
                    .map_err(|_| 恢复错误::基础设施)??;
                let 目标 = 校验目标(&响应, 线程)?;
                if 目标["status"] != "paused" {
                    return Err(恢复错误::目标无效);
                }
                Ok(Some(目标.clone()))
            })
        })
    }

    /// 先保存旧目标及用量，再通过原生协议替换当前线程的目标。
    pub fn 更新目标(
        &self,
        objective: String,
    ) -> tokio::sync::oneshot::Receiver<Result<Value, 恢复错误>> {
        let 未派发 = || 恢复错误::请求(super::goal_controller::恢复请求错误::不可用);
        if objective.trim().is_empty() || objective.chars().count() > 4000 {
            let (发送, 接收) = tokio::sync::oneshot::channel();
            let _ = 发送.send(Err(未派发()));
            return 接收;
        }
        self.执行内部(
            move |会话| {
                Box::pin(async move {
                    let (控制器, 操作, 代次, 超时) = 会话
                        .内部
                        .绑定
                        .lock()
                        .map_err(|_| 恢复错误::基础设施)?
                        .clone()
                        .ok_or(恢复错误::基础设施)?;
                    let 资源 = std::sync::Arc::new(恢复资源 {
                        目录: 会话.内部.目录.clone(),
                        线程: 会话.内部.线程.clone(),
                        操作,
                        代次,
                        控制器,
                        运行锁: 会话.内部.运行锁.clone(),
                        恢复锁: 会话.内部.恢复锁.clone(),
                    });
                    let 线程 = 会话.线程();
                    let 快照 = 资源
                        .发起运行暂停请求(
                            "thread/goal/get".into(),
                            json!({"threadId":线程}),
                            超时,
                        )
                        .await
                        .map_err(|_| 恢复错误::基础设施)??;
                    let 当前 = 校验目标(&快照, 线程)?;
                    if 当前["status"] != "active" {
                        return Err(未派发());
                    }
                    核验替换目标(当前)?;
                    if 当前["objective"] == objective {
                        return Ok(当前.clone());
                    }
                    let 目录 = 会话.内部.目录.clone();
                    let 运行锁 = 会话.内部.运行锁.clone();
                    let 恢复锁 = 会话.内部.恢复锁.clone();
                    let 待归档 = 当前.clone();
                    tokio::task::spawn_blocking(move || {
                        super::goal_resume_store::保存替换前目标(&目录, &待归档, || {
                            运行锁.检查().is_ok() && 恢复锁.检查().is_ok()
                        })
                    })
                    .await
                    .map_err(|_| 未派发())?
                    .map_err(|错误| match 错误 {
                        super::goal_resume_store::状态错误::租约失权 => {
                            恢复错误::租约失权
                        }
                        _ => 未派发(),
                    })?;
                    let 响应 = 资源
                        .发起请求内部(
                            "thread/goal/set".into(),
                            json!({"threadId":线程,"objective":objective}),
                            超时,
                            false,
                            true,
                            false,
                        )
                        .await
                        .map_err(|_| 恢复错误::基础设施)??;
                    let 新目标 = 校验目标(&响应, 线程)?;
                    核验替换目标(新目标)?;
                    if 新目标["objective"] != objective {
                        return Err(恢复错误::目标无效);
                    }
                    Ok(新目标.clone())
                })
            },
            true,
        )
    }

    /// 清除运行中的 Goal；先撤销恢复意图，再通过同一双租约和事件屏障执行。
    pub fn 清除(&self) -> tokio::sync::oneshot::Receiver<Result<(), 恢复错误>> {
        self.执行(move |会话| {
            Box::pin(async move {
                let (控制器, 操作, 代次, 超时) = 会话
                    .内部
                    .绑定
                    .lock()
                    .map_err(|_| 恢复错误::基础设施)?
                    .clone()
                    .ok_or(恢复错误::基础设施)?;
                会话.写入标记(None).await?;
                let 资源 = std::sync::Arc::new(恢复资源 {
                    目录: 会话.内部.目录.clone(),
                    线程: 会话.内部.线程.clone(),
                    操作,
                    代次,
                    控制器,
                    运行锁: 会话.内部.运行锁.clone(),
                    恢复锁: 会话.内部.恢复锁.clone(),
                });
                资源
                    .发起运行清除请求(超时)
                    .await
                    .map_err(|_| 恢复错误::基础设施)??;
                Ok(())
            })
        })
    }
}

impl 目标协调会话<'_> {
    pub fn 线程(&self) -> &str {
        &self.内部.线程
    }

    pub async fn 检查租约(&self) -> Result<(), 恢复错误> {
        let 运行 = self.内部.运行锁.clone();
        let 恢复 = self.内部.恢复锁.clone();
        tokio::task::spawn_blocking(move || {
            if 运行.检查().is_err() || 恢复.检查().is_err() {
                return Err(恢复错误::租约失权);
            }
            Ok(())
        })
        .await
        .map_err(|_| 恢复错误::基础设施)?
    }

    pub async fn 读取标记(&self) -> Result<Option<f64>, 恢复错误> {
        self.检查租约().await?;
        let 目录 = self.内部.目录.clone();
        let 线程 = self.内部.线程.clone();
        let 结果 = tokio::task::spawn_blocking(move || {
            super::goal_resume_store::读取状态(&目录).and_then(|状态| 状态.标记(&线程))
        })
        .await
        .map_err(|_| 恢复错误::基础设施)?;
        self.检查租约().await?;
        结果.map_err(|_| 恢复错误::基础设施)
    }

    pub async fn 写入标记(&self, 标记: Option<f64>) -> Result<(), 恢复错误> {
        self.检查租约().await?;
        let 运行 = self.内部.运行锁.clone();
        let 恢复 = self.内部.恢复锁.clone();
        let 结果 = super::goal_resume_store::带租约检查更新标记(
            &self.内部.目录,
            &self.内部.线程,
            标记,
            move || 运行.检查().is_ok() && 恢复.检查().is_ok(),
        )
        .await;
        self.检查租约().await?;
        结果.map_err(|错误| match 错误 {
            super::goal_resume_store::状态错误::租约失权 => 恢复错误::租约失权,
            _ => 恢复错误::基础设施,
        })
    }
}

/// 真实租约和状态存储的 WIP 适配器；调用方仍须接入完整恢复编排。
pub struct 恢复资源 {
    目录: std::path::PathBuf,
    线程: String,
    操作: String,
    代次: u64,
    控制器: super::goal_controller::目标控制器,
    运行锁: std::sync::Arc<super::goal_resume_lock::目标租约>,
    恢复锁: std::sync::Arc<super::goal_resume_lock::目标租约>,
}

impl 恢复资源 {
    fn 检查租约(&self) -> std::sync::Arc<dyn Fn() -> bool + Send + Sync> {
        let 运行 = self.运行锁.clone();
        let 恢复 = self.恢复锁.clone();
        std::sync::Arc::new(move || 运行.检查().is_ok() && 恢复.检查().is_ok())
    }

    async fn 本地操作(self: &std::sync::Arc<Self>, 就绪: bool) -> Result<(), 恢复错误> {
        let 资源 = self.clone();
        let (mut 发送, 接收) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let 检查运行 = || 资源.运行锁.检查().is_ok();
            let 检查恢复 = || 资源.恢复锁.检查().is_ok();
            let mut 保护 = 双租约保护::新建(
                &检查运行,
                &检查恢复,
                资源.运行锁.订阅失权(),
                资源.恢复锁.订阅失权(),
            );
            let 封存 = || async {
                let _ = 资源
                    .控制器
                    .恢复租约失权绑定(资源.操作.clone(), 资源.线程.clone(), 资源.代次)
                    .await;
            };
            let (屏障, 确认) = tokio::sync::oneshot::channel();
            let 等待 = 保护.执行(
                async {
                    资源
                        .控制器
                        .恢复本地绑定(
                            资源.操作.clone(),
                            资源.线程.clone(),
                            资源.代次,
                            就绪,
                            资源.检查租约(),
                            屏障,
                        )
                        .await
                        .map_err(|_| 恢复错误::基础设施)?;
                    确认.await.map_err(|_| 恢复错误::基础设施)
                },
                封存,
            );
            tokio::select! {
                biased;
                _ = 发送.closed() => 封存().await,
                结果 = 等待 => if 发送.send(结果).is_err() { 封存().await; },
            }
        });
        接收.await.map_err(|_| 恢复错误::基础设施)?
    }
    pub fn 获取(
        目录: std::path::PathBuf,
        线程: String,
        操作: String,
        代次: u64,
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
            操作,
            代次,
            控制器,
            运行锁,
            恢复锁,
        })
    }

    pub async fn 写入标记(&self, 标记: Option<f64>) -> Result<(), 恢复错误> {
        let 许可 = self
            .控制器
            .预留状态写入(self.操作.clone(), self.线程.clone(), self.代次)
            .await
            .map_err(|_| 恢复错误::基础设施)?;
        let 目录 = self.目录.clone();
        let 线程 = self.线程.clone();
        let 运行锁 = self.运行锁.clone();
        let 恢复锁 = self.恢复锁.clone();
        let 控制器 = self.控制器.clone();
        let 操作 = self.操作.clone();
        let 控制线程 = self.线程.clone();
        let 代次 = self.代次;
        持租约执行状态写入(
            self.运行锁.clone(),
            self.恢复锁.clone(),
            |锁| 锁.检查().is_ok(),
            self.运行锁.订阅失权(),
            self.恢复锁.订阅失权(),
            async move {
                super::goal_resume_store::带租约检查更新标记(&目录, &线程, 标记, move || {
                    // 阻塞写入可能在异步运行时关闭后继续，许可必须随写入闭包保留。
                    let _许可 = &许可;
                    运行锁.检查().is_ok() && 恢复锁.检查().is_ok()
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

    /// 调用方取消或失权时封存绑定的操作，已发送的 RPC 仍可能执行。
    pub fn 发起请求(
        self: &std::sync::Arc<Self>,
        方法: String,
        参数: Value,
        超时: std::time::Duration,
    ) -> tokio::sync::oneshot::Receiver<Result<Value, 恢复错误>> {
        self.发起请求内部(方法, 参数, 超时, false, false, false)
    }

    fn 发起运行暂停请求(
        self: &std::sync::Arc<Self>,
        方法: String,
        参数: Value,
        超时: std::time::Duration,
    ) -> tokio::sync::oneshot::Receiver<Result<Value, 恢复错误>> {
        self.发起请求内部(方法, 参数, 超时, true, false, false)
    }

    fn 发起运行清除请求(
        self: &std::sync::Arc<Self>,
        超时: std::time::Duration,
    ) -> tokio::sync::oneshot::Receiver<Result<Value, 恢复错误>> {
        self.发起请求内部(
            "thread/goal/clear".into(),
            json!({"threadId":self.线程,"origin":"user"}),
            超时,
            false,
            false,
            true,
        )
    }

    fn 发起请求内部(
        self: &std::sync::Arc<Self>,
        方法: String,
        参数: Value,
        超时: std::time::Duration,
        运行暂停: bool,
        运行更新: bool,
        运行清除: bool,
    ) -> tokio::sync::oneshot::Receiver<Result<Value, 恢复错误>> {
        let 资源 = self.clone();
        let (mut 发送, 接收) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let 运行检查 = || 资源.运行锁.检查().is_ok();
            let 恢复检查 = || 资源.恢复锁.检查().is_ok();
            let 运行锁 = 资源.运行锁.clone();
            let 恢复锁 = 资源.恢复锁.clone();
            let 检查 = std::sync::Arc::new(move || 运行锁.检查().is_ok() && 恢复锁.检查().is_ok());
            let (屏障发送, 屏障接收) = tokio::sync::oneshot::channel();
            let mut 保护 = 双租约保护::新建(
                &运行检查,
                &恢复检查,
                资源.运行锁.订阅失权(),
                资源.恢复锁.订阅失权(),
            );
            let 封存 = || async {
                let _ = 资源
                    .控制器
                    .恢复租约失权绑定(资源.操作.clone(), 资源.线程.clone(), 资源.代次)
                    .await;
            };
            let 等待 = 保护.执行(
                async {
                    let 结果 = if 运行清除 {
                        资源
                            .控制器
                            .运行清除请求绑定(
                                super::goal_controller::目标身份 {
                                    操作: 资源.操作.clone(),
                                    线程: 资源.线程.clone(),
                                    代次: 资源.代次,
                                },
                                超时,
                                检查,
                                屏障发送,
                            )
                            .await
                    } else if 运行更新 {
                        资源
                            .控制器
                            .运行目标更新绑定(
                                super::goal_controller::目标身份 {
                                    操作: 资源.操作.clone(),
                                    线程: 资源.线程.clone(),
                                    代次: 资源.代次,
                                },
                                参数["objective"].as_str().unwrap_or_default().to_owned(),
                                超时,
                                检查,
                                屏障发送,
                            )
                            .await
                    } else if 运行暂停 {
                        资源
                            .控制器
                            .运行暂停请求绑定(
                                super::goal_controller::目标身份 {
                                    操作: 资源.操作.clone(),
                                    线程: 资源.线程.clone(),
                                    代次: 资源.代次,
                                },
                                方法,
                                参数,
                                超时,
                                检查,
                                屏障发送,
                            )
                            .await
                    } else {
                        资源
                            .控制器
                            .恢复请求绑定(
                                super::goal_controller::目标身份 {
                                    操作: 资源.操作.clone(),
                                    线程: 资源.线程.clone(),
                                    代次: 资源.代次,
                                },
                                方法,
                                参数,
                                超时,
                                检查,
                                屏障发送,
                            )
                            .await
                    };
                    let 结果 = match 结果 {
                        Err(super::goal_controller::恢复请求错误::目标缺失) if 运行暂停 => {
                            Ok(json!({"goal": null}))
                        }
                        其他 => 其他,
                    }
                    .map_err(恢复错误::请求);
                    let 屏障结果 = 屏障接收.await;
                    match (结果, 屏障结果) {
                        (Ok(值), Ok(())) => Ok(值),
                        (Ok(_), Err(_)) => Err(恢复错误::基础设施),
                        (Err(错误), _) => Err(错误),
                    }
                },
                封存,
            );
            tokio::select! {
                biased;
                _ = 发送.closed() => { 封存().await; },
                结果 = 等待 => {
                    if matches!(结果, Err(恢复错误::请求(super::goal_controller::恢复请求错误::租约失权))) { 封存().await; }
                    if 发送.send(结果).is_err() { 封存().await; }
                }
            }
        });
        接收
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
            Some(结果)
                if !发送.is_closed()
                    && 有效(&运行通知, &恢复通知)
                    && !matches!(结果, Err(恢复错误::租约失权)) =>
            {
                结果
            }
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

    fn 恢复就绪(
        &mut self,
        _线程: &str,
    ) -> impl Future<Output = Result<(), 恢复错误>> + Send {
        async { Ok(()) }
    }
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

/// 与单一控制器及真实目录租约绑定的恢复编排环境。
pub struct 真实恢复环境 {
    登记: Option<tokio::sync::oneshot::Sender<(u64, tokio::sync::oneshot::Sender<()>)>>,
    目录: std::path::PathBuf,
    操作: String,
    控制器: super::goal_controller::目标控制器,
    请求超时: std::time::Duration,
    完成超时: std::time::Duration,
    运行锁: Option<std::sync::Arc<super::goal_resume_lock::目标租约>>,
    恢复锁: Option<std::sync::Arc<super::goal_resume_lock::目标租约>>,
    资源: Option<std::sync::Arc<恢复资源>>,
    共享租约: Option<(
        String,
        std::sync::Arc<super::goal_resume_lock::目标租约>,
        std::sync::Arc<super::goal_resume_lock::目标租约>,
    )>,
    跟踪恢复锁:
        std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<super::goal_resume_lock::目标租约>>>>,
}

pub struct 真实跟踪守卫 {
    已终结: bool,
    控制器: super::goal_controller::目标控制器,
    操作: String,
    线程: String,
    代次: u64,
    运行锁: std::sync::Arc<super::goal_resume_lock::目标租约>,
    恢复锁:
        std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<super::goal_resume_lock::目标租约>>>>,
}

impl 真实跟踪守卫 {
    pub fn 确认终结(mut self) {
        self.已终结 = true;
    }
}

impl Drop for 真实跟踪守卫 {
    fn drop(&mut self) {
        if self.已终结 {
            return;
        }
        let 控制器 = self.控制器.clone();
        let 操作 = self.操作.clone();
        let 线程 = self.线程.clone();
        let 代次 = self.代次;
        let 运行锁 = self.运行锁.clone();
        let 恢复锁 = self
            .恢复锁
            .lock()
            .unwrap_or_else(|错误| 错误.into_inner())
            .take();
        if let Ok(运行时) = tokio::runtime::Handle::try_current() {
            运行时.spawn(async move {
                let _ = 控制器.恢复租约失权绑定(操作, 线程, 代次).await;
                drop((运行锁, 恢复锁));
            });
        }
    }
}

impl 真实恢复环境 {
    pub fn 设置登记(
        &mut self,
        登记: tokio::sync::oneshot::Sender<(u64, tokio::sync::oneshot::Sender<()>)>,
    ) {
        self.登记 = Some(登记);
    }
    pub fn 新建(
        目录: std::path::PathBuf,
        操作: String,
        控制器: super::goal_controller::目标控制器,
        请求超时: std::time::Duration,
        完成超时: std::time::Duration,
    ) -> Self {
        Self {
            登记: None,
            目录,
            操作,
            控制器,
            请求超时,
            完成超时,
            运行锁: None,
            恢复锁: None,
            资源: None,
            共享租约: None,
            跟踪恢复锁: std::sync::Arc::new(std::sync::Mutex::new(None)),
        }
    }

    fn 资源(&self, 线程: &str) -> Result<std::sync::Arc<恢复资源>, 恢复错误> {
        self.资源
            .as_ref()
            .filter(|资源| 资源.线程 == 线程)
            .cloned()
            .ok_or(恢复错误::基础设施)
    }
}

impl 恢复环境 for 真实恢复环境 {
    type 锁 = std::sync::Arc<super::goal_resume_lock::目标租约>;
    type 跟踪守卫 = 真实跟踪守卫;

    async fn 获取运行锁(&mut self, 线程: &str) -> Result<Self::锁, 恢复错误> {
        if let Some((绑定线程, 运行, 恢复)) = &self.共享租约 {
            if 绑定线程 != 线程 {
                return Err(恢复错误::参数无效);
            }
            let 锁 = 运行.clone();
            let 恢复 = 恢复.clone();
            let 检查锁 = 锁.clone();
            tokio::task::spawn_blocking(move || {
                检查锁.检查().map_err(|_| 恢复错误::租约失权)?;
                恢复.检查().map_err(|_| 恢复错误::租约失权)
            })
            .await
            .map_err(|_| 恢复错误::基础设施)??;
            self.运行锁 = Some(锁.clone());
            return Ok(锁);
        }
        let 目录 = self.目录.clone();
        let 线程 = 线程.to_owned();
        let 锁 = tokio::task::spawn_blocking(move || {
            super::goal_resume_lock::目标租约::获取(
                &目录,
                super::goal_resume_lock::锁范围::运行,
                &线程,
            )
            .map(std::sync::Arc::new)
            .map_err(|_| 恢复错误::基础设施)
        })
        .await
        .map_err(|_| 恢复错误::基础设施)??;
        self.运行锁 = Some(锁.clone());
        Ok(锁)
    }
    async fn 获取恢复锁(&mut self, 线程: &str) -> Result<Self::锁, 恢复错误> {
        if let Some((绑定线程, 运行, 恢复)) = &self.共享租约 {
            if 绑定线程 != 线程 {
                return Err(恢复错误::参数无效);
            }
            let 锁 = 恢复.clone();
            let 运行 = 运行.clone();
            let 检查锁 = 锁.clone();
            tokio::task::spawn_blocking(move || {
                运行.检查().map_err(|_| 恢复错误::租约失权)?;
                检查锁.检查().map_err(|_| 恢复错误::租约失权)
            })
            .await
            .map_err(|_| 恢复错误::基础设施)??;
            self.恢复锁 = Some(锁.clone());
            return Ok(锁);
        }
        let 目录 = self.目录.clone();
        let 线程 = 线程.to_owned();
        let 锁 = tokio::task::spawn_blocking(move || {
            super::goal_resume_lock::目标租约::获取(
                &目录,
                super::goal_resume_lock::锁范围::恢复,
                &线程,
            )
            .map(std::sync::Arc::new)
            .map_err(|_| 恢复错误::基础设施)
        })
        .await
        .map_err(|_| 恢复错误::基础设施)??;
        self.恢复锁 = Some(锁.clone());
        Ok(锁)
    }
    async fn 开始跟踪(&mut self, 线程: &str) -> Result<Self::跟踪守卫, 恢复错误> {
        let 运行锁 = self.运行锁.take().ok_or(恢复错误::基础设施)?;
        let 恢复锁 = self.恢复锁.take().ok_or(恢复错误::基础设施)?;
        let 代次 = self
            .控制器
            .开始带代次(super::goal_controller::目标启动参数 {
                操作: self.操作.clone(),
                线程: 线程.into(),
                动作: super::goal_controller::目标操作::恢复跟踪,
                请求超时: self.请求超时,
                完成超时: self.完成超时,
            })
            .await
            .map_err(|_| 恢复错误::基础设施)?;
        if let Some(登记) = self.登记.take() {
            let (确认, 等待) = tokio::sync::oneshot::channel();
            if 登记.send((代次, 确认)).is_err() || 等待.await.is_err() {
                let _ = self
                    .控制器
                    .恢复租约失权绑定(self.操作.clone(), 线程.into(), 代次)
                    .await;
                return Err(恢复错误::基础设施);
            }
        }
        *self
            .跟踪恢复锁
            .lock()
            .unwrap_or_else(|错误| 错误.into_inner()) = Some(恢复锁.clone());
        self.资源 = Some(std::sync::Arc::new(恢复资源 {
            目录: self.目录.clone(),
            线程: 线程.into(),
            操作: self.操作.clone(),
            代次,
            控制器: self.控制器.clone(),
            运行锁: 运行锁.clone(),
            恢复锁,
        }));
        Ok(真实跟踪守卫 {
            已终结: false,
            控制器: self.控制器.clone(),
            操作: self.操作.clone(),
            线程: 线程.into(),
            代次,
            运行锁,
            恢复锁: self.跟踪恢复锁.clone(),
        })
    }
    async fn 读取标记(&mut self, 线程: &str) -> Result<Option<f64>, 恢复错误> {
        let 资源 = self.资源(线程)?;
        let 目录 = 资源.目录.clone();
        let 线程 = 线程.to_owned();
        let 检查运行 = || 资源.运行锁.检查().is_ok();
        let 检查恢复 = || 资源.恢复锁.检查().is_ok();
        let mut 保护 = 双租约保护::新建(
            &检查运行,
            &检查恢复,
            资源.运行锁.订阅失权(),
            资源.恢复锁.订阅失权(),
        );
        保护
            .执行(
                async move {
                    tokio::task::spawn_blocking(move || {
                        super::goal_resume_store::读取状态(&目录)
                            .and_then(|状态| 状态.标记(&线程))
                    })
                    .await
                    .map_err(|_| 恢复错误::基础设施)?
                    .map_err(|_| 恢复错误::基础设施)
                },
                || async {
                    let _ = 资源
                        .控制器
                        .恢复租约失权绑定(资源.操作.clone(), 资源.线程.clone(), 资源.代次)
                        .await;
                },
            )
            .await
    }
    async fn 写入标记(&mut self, 线程: &str, 值: f64) -> Result<(), 恢复错误> {
        self.资源(线程)?.写入标记(Some(值)).await
    }
    async fn 清除标记(&mut self, 线程: &str) -> Result<(), 恢复错误> {
        self.资源(线程)?.写入标记(None).await
    }
    async fn 确认新激活周期(&mut self, 线程: &str) -> Result<(), 恢复错误> {
        self.资源(线程)?.本地操作(false).await
    }
    async fn 请求(&mut self, 方法: &str, 参数: Value) -> Result<Value, 恢复错误> {
        let 线程 = 参数
            .get("threadId")
            .and_then(Value::as_str)
            .ok_or(恢复错误::参数无效)?;
        self.资源(线程)?
            .发起请求(方法.into(), 参数.clone(), self.请求超时)
            .await
            .map_err(|_| 恢复错误::基础设施)?
    }
    async fn 更新设置(
        &mut self,
        线程: &str,
        模型: &str,
        强度: Option<&str>,
    ) -> Result<bool, 恢复错误> {
        match self
            .请求(
                "thread/settings/update",
                json!({"threadId":线程,"model":模型,"effort":强度}),
            )
            .await
        {
            Ok(_) => Ok(true),
            Err(恢复错误::请求(super::goal_controller::恢复请求错误::不支持)) => {
                Ok(false)
            }
            Err(错误) => Err(错误),
        }
    }
    async fn 恢复就绪(&mut self, 线程: &str) -> Result<(), 恢复错误> {
        self.资源(线程)?.本地操作(true).await?;
        self.资源 = None;
        self.跟踪恢复锁
            .lock()
            .unwrap_or_else(|错误| 错误.into_inner())
            .take();
        Ok(())
    }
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
    let 当前 = 校验可选目标(&快照, 线程)?.cloned();
    if 当前.as_ref().is_none_or(|目标| 目标["status"] != "active") {
        return Ok(当前);
    }
    let 响应 = 环境
        .请求(
            "thread/goal/set",
            json!({"threadId":线程,"status":"paused","origin":"user"}),
        )
        .await?;
    let 目标 = 校验目标(&响应, 线程)?;
    if 目标["status"] != "paused" {
        return Err(恢复错误::目标无效);
    }
    Ok(Some(目标.clone()))
}

/// 消费环境以确保失败或取消时释放环境持有的租约。
pub async fn 恢复真实目标(
    mut 环境: 真实恢复环境,
    参数: 恢复参数,
) -> Result<恢复结果<std::sync::Arc<super::goal_resume_lock::目标租约>, 真实跟踪守卫>, 恢复错误> {
    恢复目标(&mut 环境, 参数).await
}

/// 恢复编排；调用方必须持续处理控制器事件。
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
                json!({"threadId":参数.线程,"status":"paused","origin":"automatic"}),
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
                json!({"threadId":参数.线程,"status":"active","origin":"automatic"}),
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

pub(super) fn 校验可选目标<'a>(
    响应: &'a Value,
    线程: &str,
) -> Result<Option<&'a Value>, 恢复错误> {
    match 响应.get("goal") {
        Some(Value::Null) => Ok(None),
        Some(_) => 校验目标(响应, 线程).map(Some),
        None => Err(恢复错误::目标无效),
    }
}

pub(super) fn 核验替换目标(目标: &Value) -> Result<(), 恢复错误> {
    if 目标["objective"].as_str().is_none_or(str::is_empty)
        || 目标["tokensUsed"].as_u64().is_none()
        || 目标["timeUsedSeconds"].as_u64().is_none()
        || 目标["createdAt"].as_i64().is_none()
        || 目标["updatedAt"].as_i64().is_none()
    {
        return Err(恢复错误::目标无效);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn 暂停快照区分空目标与无效响应() {
        assert_eq!(校验可选目标(&json!({"goal": null}), "t"), Ok(None));
        assert_eq!(校验可选目标(&json!({}), "t"), Err(恢复错误::目标无效));
        assert_eq!(
            校验可选目标(
                &json!({"goal": {"threadId": "other", "status": "active"}}),
                "t"
            ),
            Err(恢复错误::目标无效)
        );
    }

    struct 协调测试目录(std::path::PathBuf);
    impl 协调测试目录 {
        fn 新建() -> Self {
            static 序号: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let 路径 = std::env::temp_dir().join(format!(
                "twinny-coordinate-{}-{}",
                std::process::id(),
                序号.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            std::fs::create_dir(&路径).unwrap();
            Self(路径)
        }
    }
    impl Drop for 协调测试目录 {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn 运行绑定等待锁时不阻塞运行时() {
        use crate::codex::{
            app_server::tests::test_app_server, connection::Codex连接, goal_controller::目标控制器,
        };
        use std::time::Duration;

        let 目录 = 协调测试目录::新建();
        let 服务 = 目标协调服务::获取(目录.0.clone(), "t".into()).unwrap();
        let 进程 = test_app_server("Start-Sleep -Seconds 30", "sleep 30").await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, _事件) = 目标控制器::启动(连接, 上游);
        let 内部 = 服务.内部.clone();
        let (已锁定, 等待锁定) = tokio::sync::oneshot::channel();
        let (放行, 等待放行) = std::sync::mpsc::channel();
        let 持锁线程 = std::thread::spawn(move || {
            let _守卫 = 内部.绑定.lock().unwrap();
            let _ = 已锁定.send(());
            等待放行.recv_timeout(Duration::from_secs(5)).is_ok()
        });
        等待锁定.await.unwrap();
        let 绑定服务 = 服务.clone();
        let 绑定控制 = 控制.clone();
        let mut 绑定 = tokio::spawn(async move {
            绑定服务
                .绑定运行(绑定控制, "op".into(), 1, Duration::from_secs(1))
                .await
        });
        let 运行时可推进 = tokio::time::timeout(Duration::from_millis(100), &mut 绑定)
            .await
            .is_err();
        let _ = 放行.send(());
        assert!(持锁线程.join().unwrap(), "绑定阻塞了运行时");
        assert!(运行时可推进, "绑定在持锁期间意外完成");
        assert_eq!(绑定.await.unwrap(), Ok(()));
        let _ = 控制.关闭().await;
    }

    #[tokio::test]
    async fn 协调服务只接受匹配线程和目录的运行守卫() {
        use super::super::goal_unknown_store::{RunningGuard, is_blocked};
        let 目录 = 协调测试目录::新建();
        let 另一目录 = 协调测试目录::新建();
        let 运行守卫 = Arc::new(RunningGuard::acquire(&目录.0, "t").unwrap());
        let 通知 = Arc::new(tokio::sync::Notify::new());
        assert!(matches!(
            目标协调服务::持守卫获取(
                目录.0.clone(),
                "other".into(),
                运行守卫.clone(),
                通知.clone()
            ),
            Err(恢复错误::参数无效)
        ));
        assert!(matches!(
            目标协调服务::持守卫获取(
                另一目录.0.clone(),
                "t".into(),
                运行守卫.clone(),
                通知.clone()
            ),
            Err(恢复错误::参数无效)
        ));
        let 服务 = 目标协调服务::持守卫获取(
            目录.0.clone(),
            "t".into(),
            运行守卫.clone(),
            通知.clone(),
        )
        .unwrap();
        assert!(is_blocked(&目录.0, "t").unwrap());
        drop(服务);
        tokio::time::timeout(std::time::Duration::from_secs(1), 通知.notified())
            .await
            .unwrap();
        Arc::try_unwrap(运行守卫).ok().unwrap().resolve().unwrap();
        assert!(!is_blocked(&目录.0, "t").unwrap());
    }

    #[tokio::test]
    async fn 共享恢复复用真实租约并串行暂停状态写入() {
        use crate::codex::{
            app_server::tests::test_app_server, connection::Codex连接, goal_controller::目标控制器,
        };
        let 目录 = 协调测试目录::新建();
        let 进程 = test_app_server(
            r#"$status='active'; while($line=[Console]::In.ReadLine()) { $q=$line|ConvertFrom-Json; $r=@{}; switch($q.method) { 'thread/goal/get' { $r=@{goal=@{threadId='t';status=$status;updatedAt=42}} } 'thread/goal/set' { $status=$q.params.status; $r=@{goal=@{threadId='t';status=$status;updatedAt=42}} } 'thread/resume' { $r=@{thread=@{id='t'};model='model';modelProvider='provider';reasoningEffort='high'} } 'thread/settings/update' { $r=@{} } default { exit 3 } }; if($q.method -eq 'thread/settings/update' -and $q.params.collaborationMode) { [Console]::Out.WriteLine('{"method":"fixture/recovery-held"}'); Start-Sleep -Milliseconds 500 }; [Console]::Out.WriteLine((@{id=$q.id;result=$r}|ConvertTo-Json -Depth 10 -Compress)) }"#,
            r#"status=active; while IFS= read -r line; do case "$line" in *'"method":"thread/goal/get"'*) result="{\"goal\":{\"threadId\":\"t\",\"status\":\"$status\",\"updatedAt\":42}}";; *'"method":"thread/goal/set"'*'"status":"paused"'*) status=paused; result='{"goal":{"threadId":"t","status":"paused","updatedAt":42}}';; *'"method":"thread/goal/set"'*'"status":"active"'*) status=active; result='{"goal":{"threadId":"t","status":"active","updatedAt":42}}';; *'"method":"thread/resume"'*) result='{"thread":{"id":"t"},"model":"model","modelProvider":"provider","reasoningEffort":"high"}';; *'"method":"thread/settings/update"'*) result='{}'; case "$line" in *collaborationMode*) printf '%s\n' '{"method":"fixture/recovery-held"}'; sleep 0.5;; esac;; *) exit 3;; esac; id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p'); printf '{"id":%s,"result":%s}\n' "$id" "$result"; done"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let (到达, mut 等待到达) = tokio::sync::oneshot::channel();
        let 消费 = tokio::spawn(async move {
            let mut 到达 = Some(到达);
            while let Some(事件) = 事件.recv().await {
                if let crate::codex::goal_controller::目标控制事件::上游 {
                    事件: crate::codex::app_server::AppServerEvent::Notification(值),
                    ..
                } = 事件
                    && 值["method"] == "fixture/recovery-held"
                    && let Some(到达) = 到达.take()
                {
                    let _ = 到达.send(());
                }
            }
        });
        let 服务 = 目标协调服务::获取(目录.0.clone(), "t".into()).unwrap();
        let mut 环境 = 真实恢复环境::新建(
            目录.0.clone(),
            "op".into(),
            控制.clone(),
            std::time::Duration::from_secs(5),
            std::time::Duration::ZERO,
        );
        let (登记, 等待登记) = tokio::sync::oneshot::channel();
        环境.设置登记(登记);
        let 恢复 = 服务.恢复(环境, 参数());
        let (_, 确认) = tokio::time::timeout(std::time::Duration::from_secs(5), 等待登记)
            .await
            .unwrap()
            .unwrap();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(100), &mut 等待到达)
                .await
                .is_err()
        );
        确认.send(()).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(8), 等待到达)
            .await
            .unwrap()
            .unwrap();
        let mut 暂停 = 服务.暂停();
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(50), &mut 暂停)
                .await
                .is_err()
        );
        let 结果 = tokio::time::timeout(std::time::Duration::from_secs(8), 恢复)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(结果.目标["status"], "active");
        let 暂停目标 = tokio::time::timeout(std::time::Duration::from_secs(5), 暂停)
            .await
            .unwrap()
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(暂停目标["status"], "paused");
        assert_eq!(
            super::super::goal_resume_store::读取状态(&目录.0)
                .unwrap()
                .标记("t")
                .unwrap(),
            None
        );
        drop(服务);
        assert!(
            super::super::goal_resume_lock::目标租约::获取(
                &目录.0,
                super::super::goal_resume_lock::锁范围::运行,
                "t"
            )
            .is_err()
        );
        drop(结果);
        let _ = 控制.关闭().await;
        let _ = 消费.await;
    }

    #[tokio::test]
    async fn 替换归档旧目标并核验结果或封存不确定操作() {
        use crate::codex::{
            app_server::{AppServerEvent, tests::test_app_server},
            connection::Codex连接,
            goal_controller::{
                目标启动参数, 目标控制事件, 目标控制器, 目标操作, 目标身份
            },
        };
        use std::time::Duration;
        for 结果 in ["confirmed", "mismatch", "cancelled", "lease-lost"] {
            let 目录 = 协调测试目录::新建();
            let 进程 = test_app_server(
                r#"while($line=[Console]::In.ReadLine()) {
                  $q=$line|ConvertFrom-Json
                  if($q.method -eq 'thread/goal/get') {
                    $g=@{threadId='t';status='active';objective='old';tokensUsed=120;timeUsedSeconds=42;createdAt=1;updatedAt=2}
                  } elseif($q.method -eq 'thread/goal/set' -and $q.params.origin -eq 'user') {
                    [Console]::Out.WriteLine('{"method":"fixture/update-held"}')
                    Start-Sleep -Milliseconds 800
                    $g=@{threadId='t';status='active';objective='new';tokensUsed=0;timeUsedSeconds=0;createdAt=3;updatedAt=3}
                  } else {exit 3}
                  [Console]::Out.WriteLine((@{id=$q.id;result=@{goal=$g}}|ConvertTo-Json -Compress -Depth 10))
                }"#,
                r#"while IFS= read -r q; do
                  id=$(printf '%s\n' "$q" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
                  case "$q" in
                    *'"method":"thread/goal/get"'*)
                      goal='{"threadId":"t","status":"active","objective":"old","tokensUsed":120,"timeUsedSeconds":42,"createdAt":1,"updatedAt":2}' ;;
                    *'"method":"thread/goal/set"'*'"origin":"user"'*)
                      printf '%s\n' '{"method":"fixture/update-held"}'
                      sleep 1
                      goal='{"threadId":"t","status":"active","objective":"new","tokensUsed":0,"timeUsedSeconds":0,"createdAt":3,"updatedAt":3}' ;;
                    *) exit 3 ;;
                  esac
                  printf '{"id":%s,"result":{"goal":%s}}\n' "$id" "$goal"
                done"#,
            ).await;
            let (连接, 上游) = Codex连接::启动(进程);
            let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
            let (到达, 等待) = tokio::sync::oneshot::channel();
            let 消费 = tokio::spawn(async move {
                let mut 到达 = Some(到达);
                while let Some(事件) = 事件.recv().await {
                    if let 目标控制事件::上游 {
                        事件: AppServerEvent::Notification(值),
                        ..
                    } = 事件
                        && 值["method"] == "fixture/update-held"
                        && let Some(发送) = 到达.take()
                    {
                        let _ = 发送.send(());
                    }
                }
            });
            let 代次 = 控制
                .开始带代次(目标启动参数 {
                    操作: "op".into(),
                    线程: "t".into(),
                    动作: 目标操作::获取,
                    请求超时: Duration::from_secs(5),
                    完成超时: Duration::ZERO,
                })
                .await
                .unwrap();
            控制
                .等待运行暂停就绪(目标身份 {
                    操作: "op".into(),
                    线程: "t".into(),
                    代次,
                })
                .await
                .unwrap();
            let 服务 = 目标协调服务::获取(目录.0.clone(), "t".into()).unwrap();
            服务
                .绑定运行(控制.clone(), "op".into(), 代次, Duration::from_secs(5))
                .await
                .unwrap();
            let 历史目录 = 目录.0.join("twinny-goal-archive");
            assert_eq!(
                服务.更新目标("old".into()).await.unwrap().unwrap()["objective"],
                "old"
            );
            assert!(!历史目录.exists());
            let 新目标 = if 结果 == "mismatch" {
                "different"
            } else {
                "new"
            };
            let 更新 = 服务.更新目标(新目标.into());
            tokio::time::timeout(Duration::from_secs(5), 等待)
                .await
                .unwrap()
                .unwrap();
            let 档案: Vec<_> = std::fs::read_dir(&历史目录)
                .unwrap()
                .map(|项| 项.unwrap().path())
                .collect();
            assert_eq!(档案.len(), 1);
            let 旧快照: Value = serde_json::from_slice(&std::fs::read(&档案[0]).unwrap()).unwrap();
            assert_eq!(旧快照["threadId"], "t");
            assert_eq!(旧快照["objective"], "old");
            assert_eq!(旧快照["tokensUsed"], 120);
            assert_eq!(旧快照["timeUsedSeconds"], 42);
            if 结果 == "confirmed" {
                let 新快照 = tokio::time::timeout(Duration::from_secs(5), 更新)
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_eq!(新快照["threadId"], "t");
                assert_eq!(新快照["objective"], 新目标);
                assert_eq!(新快照["timeUsedSeconds"], 0);
                drop(服务);
                let _ = 控制.关闭().await;
                消费.await.unwrap();
                continue;
            }
            if 结果 == "lease-lost" {
                let 锁目录 = std::fs::read_dir(&目录.0)
                    .unwrap()
                    .map(|项| 项.unwrap().path())
                    .find(|路径| {
                        let 名称 = 路径.file_name().unwrap().to_string_lossy();
                        名称.starts_with("twinny-goal-resume-")
                            && 名称.ends_with(".locktarget.lock")
                    })
                    .unwrap();
                std::fs::set_times(
                    锁目录,
                    std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
                )
                .unwrap();
                assert!(服务.内部.恢复锁.检查().is_err());
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(5), 更新)
                        .await
                        .unwrap()
                        .unwrap(),
                    Err(恢复错误::租约失权)
                );
            } else if 结果 == "mismatch" {
                assert_eq!(
                    tokio::time::timeout(Duration::from_secs(5), 更新)
                        .await
                        .unwrap()
                        .unwrap(),
                    Err(恢复错误::目标无效)
                );
            } else {
                drop(更新);
            }
            assert_eq!(
                tokio::time::timeout(
                    Duration::from_secs(5),
                    服务.执行(|_| Box::pin(async { Ok(()) }))
                )
                .await
                .unwrap()
                .unwrap(),
                Err(恢复错误::协调已封存)
            );
            assert!(
                控制
                    .开始带代次(目标启动参数 {
                        操作: "next".into(),
                        线程: "t".into(),
                        动作: 目标操作::获取,
                        请求超时: Duration::from_secs(5),
                        完成超时: Duration::ZERO
                    })
                    .await
                    .is_err()
            );
            drop(服务);
            let _ = 控制.关闭().await;
            消费.await.unwrap();
        }
    }

    #[tokio::test]
    async fn 运行中暂停空目标不写入也不封存服务() {
        use crate::codex::{
            app_server::tests::test_app_server, connection::Codex连接, goal_controller::目标控制器,
        };
        let 目录 = 协调测试目录::新建();
        let 进程 = test_app_server(
            r#"$status='active'; $gets=0; while($line=[Console]::In.ReadLine()) { $q=$line|ConvertFrom-Json; switch($q.method) { 'thread/goal/get' { $gets++; if($gets -ge 3) { $r=@{goal=$null} } else { $r=@{goal=@{threadId='t';status=$status;updatedAt=42}} } } 'thread/goal/set' { if($gets -ge 3) { exit 4 }; $status=$q.params.status; $r=@{goal=@{threadId='t';status=$status;updatedAt=42}} } 'thread/resume' { $r=@{thread=@{id='t'};model='model';modelProvider='provider';reasoningEffort='high'} } 'thread/settings/update' { $r=@{} } default { exit 3 } }; [Console]::Out.WriteLine((@{id=$q.id;result=$r}|ConvertTo-Json -Depth 10 -Compress)) }"#,
            r#"status=active; gets=0; while IFS= read -r line; do case "$line" in *'"method":"thread/goal/get"'*) gets=$((gets+1)); if [ "$gets" -ge 3 ]; then result='{"goal":null}'; else result="{\"goal\":{\"threadId\":\"t\",\"status\":\"$status\",\"updatedAt\":42}}"; fi;; *'"method":"thread/goal/set"'*'"status":"paused"'*) [ "$gets" -lt 3 ] || exit 4; status=paused; result='{"goal":{"threadId":"t","status":"paused","updatedAt":42}}';; *'"method":"thread/goal/set"'*'"status":"active"'*) [ "$gets" -lt 3 ] || exit 4; status=active; result='{"goal":{"threadId":"t","status":"active","updatedAt":42}}';; *'"method":"thread/resume"'*) result='{"thread":{"id":"t"},"model":"model","modelProvider":"provider","reasoningEffort":"high"}';; *'"method":"thread/settings/update"'*) result='{}';; *) exit 3;; esac; id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p'); printf '{"id":%s,"result":%s}\n' "$id" "$result"; done"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let 消费 = tokio::spawn(async move { while 事件.recv().await.is_some() {} });
        let 服务 = 目标协调服务::获取(目录.0.clone(), "t".into()).unwrap();
        let 环境 = 真实恢复环境::新建(
            目录.0.clone(),
            "op".into(),
            控制.clone(),
            std::time::Duration::from_secs(5),
            std::time::Duration::ZERO,
        );
        let 结果 = 服务.恢复(环境, 参数()).await.unwrap().unwrap();
        assert_eq!(服务.暂停().await.unwrap(), Ok(None));
        assert_eq!(
            服务.执行(|_| Box::pin(async { Ok(()) })).await.unwrap(),
            Ok(())
        );
        drop(结果);
        drop(服务);
        let _ = 控制.关闭().await;
        let _ = 消费.await;
    }

    #[tokio::test]
    async fn 运行中暂停请求失权后封存控制器和服务() {
        use crate::codex::{
            app_server::tests::test_app_server,
            connection::Codex连接,
            goal_controller::{
                目标启动参数, 目标控制事件, 目标控制器, 目标操作
            },
        };
        let 目录 = 协调测试目录::新建();
        let 进程 = test_app_server(
            r#"$status='active'; $gets=0; while($line=[Console]::In.ReadLine()) { $q=$line|ConvertFrom-Json; $r=@{}; switch($q.method) { 'thread/goal/get' { $gets++; if($gets -eq 3) { [Console]::Out.WriteLine('{"method":"fixture/pause-held"}'); Start-Sleep -Seconds 3 }; $r=@{goal=@{threadId='t';status=$status;updatedAt=42}} } 'thread/goal/set' { $status=$q.params.status; $r=@{goal=@{threadId='t';status=$status;updatedAt=42}} } 'thread/resume' { $r=@{thread=@{id='t'};model='model';modelProvider='provider';reasoningEffort='high'} } 'thread/settings/update' { $r=@{} } default { exit 3 } }; [Console]::Out.WriteLine((@{id=$q.id;result=$r}|ConvertTo-Json -Depth 10 -Compress)) }"#,
            r#"status=active; gets=0; while IFS= read -r line; do case "$line" in *'"method":"thread/goal/get"'*) gets=$((gets+1)); if [ "$gets" = 3 ]; then printf '%s\n' '{"method":"fixture/pause-held"}'; sleep 3; fi; result="{\"goal\":{\"threadId\":\"t\",\"status\":\"$status\",\"updatedAt\":42}}";; *'"method":"thread/goal/set"'*'"status":"paused"'*) status=paused; result='{"goal":{"threadId":"t","status":"paused","updatedAt":42}}';; *'"method":"thread/goal/set"'*'"status":"active"'*) status=active; result='{"goal":{"threadId":"t","status":"active","updatedAt":42}}';; *'"method":"thread/resume"'*) result='{"thread":{"id":"t"},"model":"model","modelProvider":"provider","reasoningEffort":"high"}';; *'"method":"thread/settings/update"'*) result='{}';; *) exit 3;; esac; id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p'); printf '{"id":%s,"result":%s}\n' "$id" "$result"; done"#,
        ).await;
        let (连接, 上游) = Codex连接::启动(进程);
        let (控制, mut 事件) = 目标控制器::启动(连接, 上游);
        let (到达, 等待) = tokio::sync::oneshot::channel();
        let 消费 = tokio::spawn(async move {
            let mut 到达 = Some(到达);
            while let Some(事件) = 事件.recv().await {
                if let 目标控制事件::上游 {
                    事件: crate::codex::app_server::AppServerEvent::Notification(值),
                    ..
                } = 事件
                    && 值["method"] == "fixture/pause-held"
                    && let Some(发送) = 到达.take()
                {
                    let _ = 发送.send(());
                }
            }
        });
        let 服务 = 目标协调服务::获取(目录.0.clone(), "t".into()).unwrap();
        let 环境 = 真实恢复环境::新建(
            目录.0.clone(),
            "op".into(),
            控制.clone(),
            std::time::Duration::from_secs(5),
            std::time::Duration::ZERO,
        );
        let 结果 = 服务.恢复(环境, 参数()).await.unwrap().unwrap();
        let 暂停 = 服务.暂停();
        tokio::time::timeout(std::time::Duration::from_secs(5), 等待)
            .await
            .unwrap()
            .unwrap();
        let 锁目录 = std::fs::read_dir(&目录.0)
            .unwrap()
            .map(|项| 项.unwrap().path())
            .find(|路径| {
                let 名称 = 路径.file_name().unwrap().to_string_lossy();
                名称.starts_with("twinny-goal-resume-") && 名称.ends_with(".locktarget.lock")
            })
            .unwrap();
        std::fs::set_times(
            锁目录,
            std::fs::FileTimes::new().set_modified(std::time::UNIX_EPOCH),
        )
        .unwrap();
        assert!(服务.内部.恢复锁.检查().is_err());
        assert_eq!(暂停.await.unwrap(), Err(恢复错误::租约失权));
        assert_eq!(服务.暂停().await.unwrap(), Err(恢复错误::协调已封存));
        assert!(
            控制
                .开始带代次(目标启动参数 {
                    操作: "new".into(),
                    线程: "t".into(),
                    动作: 目标操作::获取,
                    请求超时: std::time::Duration::from_secs(5),
                    完成超时: std::time::Duration::ZERO
                })
                .await
                .is_err()
        );
        drop(结果);
        let _ = 控制.关闭().await;
        let _ = 消费.await;
    }

    #[tokio::test]
    async fn 共享协调服务将恢复激活与用户暂停串行化() {
        let 目录 = 协调测试目录::新建();
        let 服务 = 目标协调服务::获取(目录.0.clone(), "thread".into()).unwrap();
        assert!(目标协调服务::获取(目录.0.clone(), "thread".into()).is_err());
        let 状态 = Arc::new(Mutex::new("paused"));
        let (已检查, 等待检查) = tokio::sync::oneshot::channel();
        let (放行, 等待放行) = tokio::sync::oneshot::channel();
        let 恢复状态 = 状态.clone();
        let 恢复 = 服务.执行(move |会话| {
            Box::pin(async move {
                会话.写入标记(Some(42.0)).await?;
                assert_eq!(会话.读取标记().await?, Some(42.0));
                let _ = 已检查.send(());
                let _ = 等待放行.await;
                会话.检查租约().await?;
                *恢复状态.lock().unwrap() = "active";
                Ok(())
            })
        });
        等待检查.await.unwrap();
        let 暂停状态 = 状态.clone();
        let 暂停 = 服务.执行(move |会话| {
            Box::pin(async move {
                会话.写入标记(None).await?;
                *暂停状态.lock().unwrap() = "paused";
                Ok(())
            })
        });
        tokio::task::yield_now().await;
        assert_eq!(*状态.lock().unwrap(), "paused");
        放行.send(()).unwrap();
        恢复.await.unwrap().unwrap();
        暂停.await.unwrap().unwrap();
        assert_eq!(*状态.lock().unwrap(), "paused");
        assert_eq!(
            super::super::goal_resume_store::读取状态(&目录.0)
                .unwrap()
                .标记("thread")
                .unwrap(),
            None
        );
        drop(服务);
        assert!(目标协调服务::获取(目录.0.clone(), "thread".into()).is_ok());
    }

    #[tokio::test]
    async fn 取消等待不提前释放租约且未交付结果后封存() {
        let 目录 = 协调测试目录::新建();
        let 服务 = 目标协调服务::获取(目录.0.clone(), "thread".into()).unwrap();
        let (开始, 等开始) = tokio::sync::oneshot::channel();
        let (放行, 等放行) = tokio::sync::oneshot::channel();
        let 接收 = 服务.执行(move |会话| {
            Box::pin(async move {
                let _ = 开始.send(());
                let _ = 等放行.await;
                会话.写入标记(Some(5.0)).await
            })
        });
        等开始.await.unwrap();
        drop(接收);
        let 后续 = 服务.执行(|_| Box::pin(async { Ok(()) }));
        assert!(目标协调服务::获取(目录.0.clone(), "thread".into()).is_err());
        放行.send(()).unwrap();
        assert_eq!(后续.await.unwrap(), Err(恢复错误::协调已封存));
        assert_eq!(
            super::super::goal_resume_store::读取状态(&目录.0)
                .unwrap()
                .标记("thread")
                .unwrap(),
            Some(5.0)
        );
        drop(服务);
        assert!(目标协调服务::获取(目录.0.clone(), "thread".into()).is_ok());
    }

    #[tokio::test]
    async fn 协调事务发生错误或恐慌后拒绝后续操作() {
        for 恐慌 in [false, true] {
            let 目录 = 协调测试目录::新建();
            let 服务 = 目标协调服务::获取(目录.0.clone(), "thread".into()).unwrap();
            let 首次 = 服务.执行(move |_| {
                Box::pin(async move {
                    if 恐慌 {
                        panic!("测试事务中断");
                    }
                    Err::<(), _>(恢复错误::目标无效)
                })
            });
            if 恐慌 {
                assert!(首次.await.is_err());
            } else {
                assert_eq!(首次.await.unwrap(), Err(恢复错误::目标无效));
            }
            let 后续 = 服务.执行(|_| Box::pin(async { Ok(()) }));
            assert_eq!(后续.await.unwrap(), Err(恢复错误::协调已封存));
        }
    }

    #[tokio::test(flavor = "current_thread")]
    async fn 状态写入报告失权时必须封存() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (运行, 运行通知) = tokio::sync::watch::channel(false);
        let (恢复, 恢复通知) = tokio::sync::watch::channel(false);
        let 封存次数 = Arc::new(AtomicUsize::new(0));
        let 计数 = 封存次数.clone();
        let 结果 = 持租约执行状态写入(
            Arc::new(()),
            Arc::new(()),
            |_| true,
            运行通知,
            恢复通知,
            async { Err::<(), _>(恢复错误::租约失权) },
            move || async move {
                计数.fetch_add(1, Ordering::SeqCst);
            },
        )
        .await
        .unwrap();
        assert_eq!(结果, Err(恢复错误::租约失权));
        assert_eq!(封存次数.load(Ordering::SeqCst), 1);
        drop((运行, 恢复));
    }

    #[tokio::test]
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
        默认模式失败: bool,
        恢复配置: Option<Value>,
        写入来源: Vec<Value>,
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
                默认模式失败: false,
                恢复配置: None,
                写入来源: Vec::new(),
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
                    self.写入来源.push(参数["origin"].clone());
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
                "thread/settings/update" if self.默认模式失败 => Err(恢复错误::基础设施),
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
        assert_eq!(环境.写入来源, [json!("automatic"), json!("automatic")]);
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
                "释放:恢复锁"
            ]
        );
        drop(结果);
        let 日志 = 环境.操作.lock().unwrap();
        assert!(日志.contains(&"释放:运行锁".to_string()));
        assert!(日志.contains(&"释放:跟踪".to_string()));
    }

    #[tokio::test]
    async fn 默认模式设置失败保留暂停和恢复意图且不激活() {
        let mut 环境 = 环境::新建("active", None);
        环境.默认模式失败 = true;
        assert_eq!(
            恢复目标(&mut 环境, 参数()).await.err(),
            Some(恢复错误::基础设施)
        );
        assert_eq!(环境.状态, "paused");
        assert_eq!(环境.标记, Some(42.0));
        let 日志 = 环境.操作.lock().unwrap();
        assert!(日志.iter().any(|项| 项 == "thread/settings/update:"));
        assert!(!日志.iter().any(|项| 项 == "thread/goal/set:active"));
        assert!(!日志.iter().any(|项| 项 == "新周期"));
    }

    #[tokio::test]
    async fn 用户暂停先持锁清除意图即使暂停响应失败也不保留恢复标记() {
        let mut 环境 = 环境::新建("active", Some(42.0));
        环境.暂停失败 = true;
        assert_eq!(用户暂停目标(&mut 环境, "t").await, Err(恢复错误::基础设施));
        assert_eq!(环境.写入来源, [json!("user")]);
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
        let 观察 = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                assert!(!任务.is_finished(), "恢复任务在取消前已退出");
                if 操作.lock().unwrap().contains(&"thread/goal/get:".into()) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await;
        if 观察.is_err() {
            任务.abort();
            panic!("等待恢复请求超时");
        }
        任务.abort();
        assert!(matches!(任务.await, Err(错误) if 错误.is_cancelled()));
        let 操作 = 操作.lock().unwrap();
        for 名称 in ["释放:跟踪", "释放:恢复锁", "释放:运行锁"] {
            assert!(操作.contains(&名称.to_string()));
        }
    }
}
