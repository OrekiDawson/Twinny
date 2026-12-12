//! 接收端持有官方 App Server 与任务回执，网络连接只递交和观察操作。

use std::{
    collections::{HashMap, VecDeque},
    fs::{File, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{Arc, Weak},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::{
    sync::{Mutex, Notify, Semaphore, mpsc, watch},
    task::JoinSet,
    time::{Instant, sleep_until, timeout, timeout_at},
};

use crate::{
    agent_creation_receipts::回执文件,
    agent_lan_activity::{Activity, 推送本机活动},
    agent_lan_query::{QueryReply, RemoteProject},
    agent_link::{Codex运行组合, 匹配会话项目, 请求},
    agent_pairing::DeviceId,
    agent_trust::DeviceTrustStore,
    codex::{
        app_server::{AppServerError, AppServerEvent, AppServerProcess},
        goal_unknown_store::acquire_bounded,
        thread::{
            构造轮次启动, 构造轮次引导, 构造轮次请求, 核对新会话模型设置, 轮次动作, 轮次启动选项,
            轮次输入,
        },
        turn::轮次聚合,
        会话轮次锁::{
            会话轮次锁, 获取会话轮次锁, 获取轮次日志锁, 读取未确认轮次, 轮次日志文件,
        },
    },
};

const 操作时限: Duration = Duration::from_secs(10);
const 正文上限: usize = 1536;
const 分页字节: usize = 512;
const 结果存储预算: u64 = 128 * 1024 * 1024;
const 结果索引字节上限: u64 = 1024;
const 结果索引扩展名: &str = "结果索引.json";
const 回执数量: usize = 256;
const 排队上限: usize = 16;
const 授权复查间隔: Duration = Duration::from_secs(1);
const 回执写入次数: usize = 3;
pub(crate) const 任务页大小: usize = 8;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct 操作身份 {
    pub(crate) 对端: DeviceId,
    pub(crate) 会话: String,
    pub(crate) 请求: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "state", content = "turn", rename_all = "camelCase")]
enum 状态 {
    #[serde(rename = "queued")]
    已排队(Box<排队载荷>),
    #[serde(rename = "cancelled")]
    已撤回,
    Accepted,
    Running(String),
    Completed(Value),
    Steered(String),
    InterruptRequested(String),
    Interrupted(String),
    RuntimeUnsupported,
    CommandSandboxUnavailable,
    Rejected,
    OutcomeUnknown,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct 排队载荷 {
    文本: String,
    运行组合: Codex运行组合,
    目录指纹: [u8; 32],
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct 任务历史页 {
    #[serde(rename = "sessionId")]
    pub(crate) 会话标识: String,
    #[serde(rename = "tasks")]
    pub(crate) 任务: Vec<任务摘要>,
    #[serde(rename = "nextCursor")]
    pub(crate) 下页游标: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct 任务摘要 {
    #[serde(rename = "requestId")]
    pub(crate) 请求标识: String,
    #[serde(rename = "state")]
    pub(crate) 状态: 任务摘要状态,
    #[serde(rename = "turnId")]
    pub(crate) 轮次标识: Option<String>,
    #[serde(rename = "turnStatus")]
    pub(crate) 轮次状态: Option<轮次终态>,
    #[serde(rename = "outputAvailable")]
    pub(crate) 结果可用: bool,
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum 任务摘要状态 {
    #[serde(rename = "queued")]
    已排队,
    #[serde(rename = "cancelled")]
    已撤回,
    Accepted,
    Running,
    Completed,
    RuntimeUnsupported,
    CommandSandboxUnavailable,
    Rejected,
    OutcomeUnknown,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum 轮次终态 {
    Completed,
    Interrupted,
    Failed,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct 回执 {
    身份: 操作身份,
    指纹: [u8; 32],
    #[serde(rename = "插话")]
    控制: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    所属任务: Option<String>,
    状态: 状态,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct 结果索引 {
    轮次: String,
    字节数: u64,
}

impl 结果索引 {
    fn 读取或生成(
        文件: &回执文件, 身份: &操作身份, 路径: &Path
    ) -> Result<Self, QueryReply> {
        // 已完成的同一请求不会再次执行，索引只在核验持久终态之后发布。
        if let Ok(索引) = File::open(路径)
            && 索引
                .metadata()
                .is_ok_and(|属性| 属性.len() <= 结果索引字节上限)
            && let Ok(元数据) = serde_json::from_reader::<_, Self>(索引.take(结果索引字节上限))
            && 合法轮次(&元数据.轮次)
            && 元数据.字节数 <= 结果存储预算
        {
            return Ok(元数据);
        }
        let (锁, 记录) = 文件
            .加锁读取::<回执>()
            .map_err(|_| QueryReply::RuntimeUnavailable)?;
        let Some(回执) = 记录.into_iter().find(|项| 项.身份 == *身份 && !项.控制)
        else {
            return Err(QueryReply::AccessDenied);
        };
        let 状态::Completed(终态) = 回执.状态 else {
            return Err(QueryReply::ResultUnavailable);
        };
        let (Some(轮次), Some(字节数)) = (
            终态["turnId"].as_str().filter(|值| 合法轮次(值)),
            终态["outputBytes"]
                .as_u64()
                .filter(|值| *值 <= 结果存储预算),
        ) else {
            return Err(QueryReply::ResultUnavailable);
        };
        if 终态["outputAvailable"] != true {
            return Err(QueryReply::ResultUnavailable);
        }
        drop(锁);
        let 元数据 = Self {
            轮次: 轮次.into(),
            字节数,
        };
        if let Ok(字节) = serde_json::to_vec(&元数据) {
            let _ = 文件.原子写入(路径, &字节);
        }
        Ok(元数据)
    }
}

enum 控制动作 {
    插话(String),
    中断,
}

enum 请求类别 {
    运行 {
        队列可用: bool,
    },
    排队 {
        载荷: 排队载荷,
        可能回排: Option<操作身份>,
    },
    插话,
    取消(String),
}

enum 待执行输入 {
    即刻(String),
    排队(Box<排队载荷>),
}

struct 控制请求 {
    身份: 操作身份,
    轮次: String,
    动作: 控制动作,
}

type 控制回执 = (操作身份, 状态);

struct 待确认控制 {
    身份: 操作身份,
    编号: u64,
    截止: Instant,
    中断: bool,
}

struct 等待中断终态 {
    身份: 操作身份,
    截止: Option<Instant>,
}

struct 活动任务 {
    身份: 操作身份,
    可回排: bool,
    控制: mpsc::Sender<控制请求>,
    结束: watch::Receiver<bool>,
}

type 历史范围 = (DeviceId, String);

struct 历史快照 {
    记录: Vec<回执>,
    活动请求: Option<String>,
}

#[derive(Default)]
struct 任务槽 {
    历史快照: HashMap<历史范围, Weak<()>>,
    任务: Option<活动任务>,
    活动流: VecDeque<(操作身份, Activity)>,
}

impl 任务槽 {
    fn 替换(&mut self, 任务: Option<活动任务>) {
        let 旧任务 = std::mem::replace(&mut self.任务, 任务);
        for 任务 in 旧任务.iter().chain(self.任务.iter()) {
            self.历史快照
                .remove(&(任务.身份.对端, 任务.身份.会话.clone()));
        }
    }

    fn 标记历史快照(&mut self, 范围: &历史范围) -> Arc<()> {
        if let Some(标记) = self.历史快照.get(范围).and_then(Weak::upgrade) {
            return 标记;
        }
        // 并发查询共享同一标记。取消或结束的查询不保留永久版本记录。
        self.历史快照.retain(|_, 标记| 标记.strong_count() > 0);
        let 标记 = Arc::new(());
        self.历史快照.insert(范围.clone(), Arc::downgrade(&标记));
        标记
    }

    fn 核对历史快照(
        &self, 范围: &历史范围, 标记: &Arc<()>
    ) -> Result<Option<String>, ()> {
        if !self
            .历史快照
            .get(范围)
            .is_some_and(|当前| 当前.ptr_eq(&Arc::downgrade(标记)))
        {
            return Err(());
        }
        Ok(self
            .任务
            .as_ref()
            .filter(|任务| 任务.身份.对端 == 范围.0 && 任务.身份.会话 == 范围.1)
            .map(|任务| 任务.身份.请求.clone()))
    }
}

pub(crate) struct 运行宿主 {
    文件: Arc<回执文件>,
    宿主锁: Arc<File>,
    活动: Mutex<任务槽>,
    队列变化: Notify,
    历史读盘额度: Arc<Semaphore>,
    停止: watch::Sender<bool>,
    锁额度: Arc<Semaphore>,
}

impl 运行宿主 {
    pub(crate) fn 打开(目录: &Path, 范围: &[u8]) -> io::Result<Self> {
        let 文件 = 回执文件::打开(目录, "agent-turns", 范围, 2 * 1024 * 1024)?;
        let 宿主锁 = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(文件.关联文件(b"active-host"))?;
        宿主锁.try_lock().map_err(io::Error::from)?;
        let (停止, _) = watch::channel(false);
        Ok(Self {
            文件: Arc::new(文件),
            宿主锁: Arc::new(宿主锁),
            活动: Mutex::default(),
            队列变化: Notify::new(),
            历史读盘额度: Arc::new(Semaphore::new(1)),
            停止,
            锁额度: Arc::new(Semaphore::new(1)),
        })
    }

    pub(crate) async fn 等待活动任务(&self) {
        let 等待 = self
            .活动
            .lock()
            .await
            .任务
            .as_ref()
            .map(|任务| 任务.结束.clone());
        if let Some(mut 等待) = 等待 {
            let _ = 等待.wait_for(|已结束| *已结束).await;
        }
    }

    pub(crate) fn 停止接单(&self) {
        self.停止.send_replace(true);
    }

    pub(crate) async fn 开始(
        self: &Arc<Self>,
        项目: Arc<RemoteProject>,
        信任: Arc<DeviceTrustStore>,
        身份: 操作身份,
        文本: String,
    ) -> QueryReply {
        let 指纹 = 内容指纹(None, &文本);
        let mut 活动 = self.活动.lock().await;
        let 是否有空闲 = 活动.任务.is_none() && !*self.停止.borrow();
        match self
            .预留(
                &身份,
                指纹,
                请求类别::运行 {
                    队列可用: 项目.支持持久排队(),
                },
                是否有空闲,
                None,
            )
            .await
        {
            Ok(None) => {}
            Ok(Some(回执)) => {
                return Self::回送(回执, 活动.任务.as_ref());
            }
            Err(错误) => return 错误,
        }
        let 回执 = 状态回执(&身份, 状态::Accepted);
        self.派发(&mut 活动, 项目, 信任, 身份, 待执行输入::即刻(文本));
        回执
    }

    fn 派发(
        self: &Arc<Self>,
        活动: &mut 任务槽,
        项目: Arc<RemoteProject>,
        信任: Arc<DeviceTrustStore>,
        身份: 操作身份,
        输入: 待执行输入,
    ) {
        let (发送, 接收) = mpsc::channel(4);
        let (完成, 结束) = watch::channel(false);
        if 活动.活动流.len() == 8 {
            活动.活动流.pop_front();
        }
        活动.活动流.push_back((身份.clone(), Activity::default()));
        活动.替换(Some(活动任务 {
            身份: 身份.clone(),
            可回排: matches!(&输入, 待执行输入::排队(_)),
            控制: 发送,
            结束,
        }));

        let 宿主 = self.clone();
        let 本次 = 身份;
        let 停止 = self.停止.subscribe();
        tokio::spawn(async move {
            let (文本, 排队) = match 输入 {
                待执行输入::即刻(文本) => (文本, None),
                待执行输入::排队(载荷) => (载荷.文本.clone(), Some(载荷)),
            };
            let mut 接收 = 接收;
            let (控制终态, 待持久化) = mpsc::unbounded_channel();
            let 写入 = tokio::spawn(Self::批量写入控制回执状态(
                宿主.文件.clone(),
                待持久化,
            ));
            let mut 已尝试启动 = false;
            let mut 结果 = 宿主
                .执行(
                    项目,
                    信任,
                    &本次,
                    文本,
                    &mut 接收,
                    &控制终态,
                    停止.clone(),
                    &mut 已尝试启动,
                )
                .await;
            if !已尝试启动
                && *停止.borrow()
                && let Some(载荷) = 排队
            {
                结果 = 状态::已排队(载荷);
            }
            接收.close();
            while let Some(项) = 接收.recv().await {
                let _ = 控制终态.send((项.身份, 状态::Rejected));
            }
            drop(控制终态);
            let 回执结果 = 宿主.保存任务终态(&本次, 结果, 写入).await;
            宿主.活动.lock().await.替换(None);
            宿主.队列变化.notify_one();
            完成.send_replace(true);
            if let Err(错误) = 回执结果 {
                let _ = writeln!(
                    io::stderr().lock(),
                    "Agent Link 任务回执持久化失败：{:?}",
                    错误.kind()
                );
            }
        });
    }

    pub(crate) async fn 排队(
        &self,
        项目: &RemoteProject,
        身份: 操作身份,
        文本: String,
    ) -> QueryReply {
        let (Some(运行组合), Some(目录指纹)) = (项目.运行组合.clone(), 项目.目录指纹)
        else {
            return QueryReply::RuntimeUnsupported;
        };
        let 指纹 = 内容指纹(Some("queue"), &文本);
        let 载荷 = 排队载荷 {
            文本,
            运行组合,
            目录指纹,
        };
        let 活动 = self.活动.lock().await;
        let 接受新请求 = !*self.停止.borrow();
        let 可能回排 = 活动
            .任务
            .as_ref()
            .filter(|任务| 任务.可回排)
            .map(|任务| 任务.身份.clone());
        match self
            .预留(
                &身份,
                指纹,
                请求类别::排队 {
                    载荷, 可能回排
                },
                接受新请求,
                None,
            )
            .await
        {
            Ok(None) => {
                self.队列变化.notify_one();
                排队回执(&身份)
            }
            Ok(Some(回执)) => Self::回送(回执, 活动.任务.as_ref()),
            Err(错误) => 错误,
        }
    }

    pub(crate) async fn 撤回排队(&self, 身份: 操作身份) -> QueryReply {
        let _活动 = self.活动.lock().await;
        let 文件 = self.文件.clone();
        let 结果 = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let (_锁, mut 记录) = 文件.加锁读取::<回执>()?;
            let Some(项) = 记录.iter_mut().find(|项| !项.控制 && 项.身份 == 身份)
            else {
                return Ok(QueryReply::AccessDenied);
            };
            match 项.状态 {
                状态::已撤回 => {}
                状态::已排队(_) => {
                    项.状态 = 状态::已撤回;
                    文件.保存(&记录)?;
                }
                _ => return Ok(QueryReply::RequestConflict),
            }
            Ok(状态回执(&身份, 状态::已撤回))
        })
        .await;
        结果
            .ok()
            .and_then(Result::ok)
            .unwrap_or(QueryReply::RuntimeUnavailable)
    }

    pub(crate) async fn 驱动队列(
        self: &Arc<Self>,
        项目: &Arc<RemoteProject>,
        信任: &Arc<DeviceTrustStore>,
    ) {
        let mut 停止 = self.停止.subscribe();
        loop {
            if *停止.borrow() {
                break;
            }
            let 变化 = self.队列变化.notified();
            if let Err(错误) = self.推进队列(项目, 信任).await {
                let _ = writeln!(
                    io::stderr().lock(),
                    "Agent Link 排队回执读取失败：{:?}",
                    错误.kind()
                );
                tokio::select! {
                    _ = 停止.wait_for(|已停止| *已停止) => break,
                    _ = tokio::time::sleep(操作时限) => continue,
                }
            }
            tokio::select! {
                _ = 停止.wait_for(|已停止| *已停止) => break,
                _ = 变化 => {}
            }
        }
    }

    async fn 推进队列(
        self: &Arc<Self>,
        项目: &Arc<RemoteProject>,
        信任: &Arc<DeviceTrustStore>,
    ) -> io::Result<()> {
        let mut 活动 = self.活动.lock().await;
        if 活动.任务.is_some() || *self.停止.borrow() {
            return Ok(());
        }
        if let Some((身份, 载荷)) = self.取队首(项目).await? {
            self.派发(
                &mut 活动,
                项目.clone(),
                信任.clone(),
                身份,
                待执行输入::排队(载荷),
            );
        }
        Ok(())
    }

    async fn 取队首(
        &self,
        项目: &RemoteProject,
    ) -> io::Result<Option<(操作身份, Box<排队载荷>)>> {
        let 文件 = self.文件.clone();
        let 宿主锁 = self.宿主锁.clone();
        let 停止 = self.停止.subscribe();
        let 运行组合 = 项目.运行组合.clone();
        let 目录指纹 = 项目.目录指纹;
        let mut 读取 = JoinSet::new();
        读取.spawn_blocking(move || {
            // 服务取消后，旧的读写在退出前仍独占这个宿主。
            let _宿主锁 = 宿主锁;
            let (_锁, mut 记录) = 文件.加锁读取::<回执>()?;
            if *停止.borrow() {
                return Ok(None);
            }
            let mut 变更 = false;
            let mut 队首 = None;
            for 项 in &mut 记录 {
                let 状态::已排队(载荷) = &项.状态 else {
                    continue;
                };
                变更 = true;
                if 运行组合.as_ref() == Some(&载荷.运行组合) && 目录指纹 == Some(载荷.目录指纹)
                {
                    队首 = Some((项.身份.clone(), 载荷.clone()));
                    // 先消费持久记录再发起官方请求。重启后不会重新执行结果不明的请求。
                    项.状态 = 状态::Accepted;
                    break;
                }
                项.状态 = 状态::Rejected;
            }
            if 变更 {
                if *停止.borrow() {
                    return Ok(None);
                }
                文件.保存(&记录)?;
            }
            Ok(队首)
        });
        读取
            .join_next()
            .await
            .ok_or_else(|| io::Error::other("task queue reader missing"))?
            .map_err(io::Error::other)?
    }

    pub(crate) async fn 插话(
        &self, 身份: 操作身份, 轮次: String, 文本: String
    ) -> QueryReply {
        self.控制(身份, 轮次, 控制动作::插话(文本)).await
    }

    pub(crate) async fn 取消(&self, 身份: 操作身份, 轮次: String) -> QueryReply {
        self.控制(身份, 轮次, 控制动作::中断).await
    }

    async fn 控制(
        &self, 身份: 操作身份, 轮次: String, 动作: 控制动作
    ) -> QueryReply {
        let (指纹, 类别) = match &动作 {
            控制动作::插话(文本) => (内容指纹(Some(&轮次), 文本), 请求类别::插话),
            控制动作::中断 => (内容指纹(Some(&轮次), ""), 请求类别::取消(轮次.clone())),
        };
        let 活动 = self.活动.lock().await;
        let 任务 = 活动
            .任务
            .as_ref()
            .filter(|任务| 任务.身份.对端 == 身份.对端 && 任务.身份.会话 == 身份.会话);
        let 发送 = 任务.map(|任务| &任务.控制);
        let 允许入队 = 发送.is_some_and(|队列| !队列.is_closed() && 队列.capacity() > 0);
        let 所属任务 = 任务.map(|任务| 任务.身份.请求.clone());
        match self.预留(&身份, 指纹, 类别, 允许入队, 所属任务).await {
            Ok(None) => {}
            Ok(Some(回执)) => return Self::回送(回执, 活动.任务.as_ref()),
            Err(错误) => return 错误,
        }
        if 发送.is_some_and(|队列| {
            队列
                .try_send(控制请求 {
                    身份: 身份.clone(),
                    轮次,
                    动作,
                })
                .is_ok()
        }) {
            状态回执(&身份, 状态::Accepted)
        } else if self.更新(&身份, 状态::Rejected).await.is_ok() {
            状态回执(&身份, 状态::Rejected)
        } else {
            QueryReply::RuntimeUnavailable
        }
    }

    pub(crate) async fn 查询(&self, 身份: 操作身份) -> QueryReply {
        let 活动 = self.活动.lock().await;
        let 文件 = self.文件.clone();
        let 查询 = tokio::task::spawn_blocking(move || -> io::Result<_> {
            let (_锁, 记录) = 文件.加锁读取::<回执>()?;
            Ok(记录.into_iter().find(|项| 项.身份 == 身份))
        })
        .await;
        match 查询 {
            Ok(Ok(Some(回执))) => Self::回送(回执, 活动.任务.as_ref()),
            Ok(Ok(None)) => QueryReply::AccessDenied,
            _ => QueryReply::RuntimeUnavailable,
        }
    }

    pub(crate) async fn 历史(
        &self,
        对端: DeviceId,
        会话: String,
        游标: Option<String>,
    ) -> QueryReply {
        let 范围 = (对端, 会话);
        let mut 快照 = None;
        let 截止 = Instant::now() + 操作时限;
        // 目标任务在读盘期间结束或启动时重读一次。
        for _ in 0..2 {
            match timeout_at(截止, self.读取历史快照(&范围)).await {
                Ok(Ok(Some(结果))) => {
                    快照 = Some(结果);
                    break;
                }
                Ok(Ok(None)) => {}
                Ok(Err(错误)) => return 错误,
                Err(_) => return QueryReply::TimedOut,
            }
        }
        let Some(历史快照 {
            记录, 活动请求
        }) = 快照
        else {
            return QueryReply::TimedOut;
        };
        let (对端, 会话) = 范围;
        let mut 记录 = 记录
            .into_iter()
            .filter(|项| !项.控制 && 项.身份.对端 == 对端 && 项.身份.会话 == 会话);
        if let Some(游标) = 游标
            && !记录.any(|项| 项.身份.请求 == 游标)
        {
            return QueryReply::AccessDenied;
        }
        let 本页 = 记录
            .by_ref()
            .take(任务页大小)
            .map(|项| {
                let 是否活动 = 活动请求.as_deref() == Some(项.身份.请求.as_str());
                摘要任务(项.身份.请求, 项.状态, 是否活动)
            })
            .collect::<Vec<_>>();
        let 下页 = 记录
            .next()
            .and_then(|_| 本页.last().map(|项| 项.请求标识.clone()));
        match serde_json::to_value(任务历史页 {
            会话标识: 会话,
            任务: 本页,
            下页游标: 下页,
        }) {
            Ok(结果) => QueryReply::Completed(结果),
            Err(_) => QueryReply::RuntimeUnavailable,
        }
    }

    async fn 读取历史快照(
        &self,
        范围: &历史范围,
    ) -> Result<Option<历史快照>, QueryReply> {
        let 许可 = self
            .历史读盘额度
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| QueryReply::RuntimeUnavailable)?;
        let 标记 = self.活动.lock().await.标记历史快照(范围);
        let 文件 = self.文件.clone();
        // 丢弃工作集会取消尚未启动的读取，已开始的读取持有许可直至退出。
        let mut 读取 = JoinSet::new();
        读取.spawn_blocking(move || -> io::Result<_> {
            let _许可 = 许可;
            let (_锁, 记录) = 文件.加锁读取::<回执>()?;
            Ok(记录)
        });
        let Some(Ok(Ok(记录))) = 读取.join_next().await else {
            return Err(QueryReply::RuntimeUnavailable);
        };
        let 活动 = self.活动.lock().await.核对历史快照(范围, &标记);
        Ok(活动.ok().map(|活动请求| 历史快照 {
            记录, 活动请求
        }))
    }

    pub(crate) async fn activity(&self, identity: 操作身份, cursor: u64) -> QueryReply {
        let active = self.活动.lock().await;
        let Some((_, activity)) = active.活动流.iter().find(|(owner, _)| *owner == identity)
        else {
            return QueryReply::ResultUnavailable;
        };
        QueryReply::Completed(json!({
            "requestId": identity.请求, "sessionId": identity.会话, "activity": activity.read(cursor),
        }))
    }

    pub(crate) async fn 结果(&self, 身份: 操作身份, 偏移: u64) -> QueryReply {
        let 文件 = self.文件.clone();
        let 结果 = tokio::task::spawn_blocking(move || -> Result<_, QueryReply> {
            let 文件名 = serde_json::to_vec(&身份).map_err(|_| QueryReply::RuntimeUnavailable)?;
            let 正文路径 = 文件.关联文件(&文件名);
            let 索引 = 结果索引::读取或生成(
                &文件,
                &身份,
                &正文路径.with_extension(结果索引扩展名),
            )?;
            let 正文 = File::open(正文路径).map_err(|_| QueryReply::ResultUnavailable)?;
            let 分页 = 读取结果页(正文, 索引.字节数, 偏移).map_err(|错误| {
                if 错误.kind() == io::ErrorKind::InvalidInput {
                    QueryReply::InvalidResultOffset
                } else {
                    QueryReply::ResultUnavailable
                }
            })?;
            Ok(QueryReply::Completed(json!({
                "requestId":身份.请求, "sessionId":身份.会话, "turnId":索引.轮次,
                "output":分页
            })))
        })
        .await;
        match 结果 {
            Ok(Ok(回执)) => 回执,
            Ok(Err(错误)) => 错误,
            Err(_) => QueryReply::RuntimeUnavailable,
        }
    }

    fn 回送(回执: 回执, 活动: Option<&活动任务>) -> QueryReply {
        let 状态 = Self::可见状态(
            &回执.身份,
            回执.控制,
            回执.所属任务.as_deref(),
            回执.状态,
            活动,
        );
        状态回执(&回执.身份, 状态)
    }

    fn 可见状态(
        身份: &操作身份,
        控制: bool,
        所属任务: Option<&str>,
        状态: 状态,
        活动: Option<&活动任务>,
    ) -> 状态 {
        let 是否活动 = 活动.is_some_and(|任务| {
            任务.身份.会话 == 身份.会话
                && 任务.身份.对端 == 身份.对端
                && if 控制 {
                    所属任务 == Some(任务.身份.请求.as_str())
                } else {
                    任务.身份 == *身份
                }
        });
        match 状态 {
            状态::Accepted | 状态::Running(_) | 状态::InterruptRequested(_) if !是否活动 => {
                状态::OutcomeUnknown
            }
            其余 => 其余,
        }
    }

    async fn 预留(
        &self,
        身份: &操作身份,
        指纹: [u8; 32],
        类别: 请求类别,
        允许新请求: bool,
        所属任务: Option<String>,
    ) -> Result<Option<回执>, QueryReply> {
        let 身份 = 身份.clone();
        let 文件 = self.文件.clone();
        tokio::task::spawn_blocking(move || {
            let 控制 = !matches!(类别, 请求类别::运行 { .. } | 请求类别::排队 { .. });
            let (_锁, mut 记录) = 文件
                .加锁读取::<回执>()
                .map_err(|_| QueryReply::RuntimeUnavailable)?;
            if let Some(已有) = 记录
                .iter()
                .position(|项| 项.身份.对端 == 身份.对端 && 项.身份.请求 == 身份.请求)
            {
                let 已有 = 记录.swap_remove(已有);
                return if 已有.身份 == 身份 && 已有.控制 == 控制 && 已有.指纹 == 指纹
                {
                    Ok(Some(已有))
                } else {
                    Err(QueryReply::RequestConflict)
                };
            }
            let 上限 = if let 请求类别::取消(轮次) = &类别 {
                if 记录.len() == 回执数量 - 1
                    && !记录.iter().any(|项| {
                        !项.控制
                            && Some(项.身份.请求.as_str()) == 所属任务.as_deref()
                            && 项.身份.对端 == 身份.对端
                            && 项.身份.会话 == 身份.会话
                            && matches!(&项.状态, 状态::Running(正在运行) if 正在运行 == 轮次)
                    })
                {
                    return Err(QueryReply::AccessDenied);
                }
                回执数量
            } else {
                // 为正在运行的任务保留一个可持久化取消请求的位置。
                回执数量 - 1
            };
            if !允许新请求 || 记录.len() >= 上限 {
                return Err(QueryReply::CapacityExceeded);
            }
            let 排队数量 = 记录
                .iter()
                .filter(|项| matches!(项.状态, 状态::已排队(_)))
                .count();
            let 状态 = match 类别 {
                请求类别::运行 { 队列可用: true } if 排队数量 > 0 => {
                    return Err(QueryReply::CapacityExceeded);
                }
                请求类别::排队 {
                    载荷, 可能回排
                } => {
                    // 已认领的队首在确认启动前可能原位回排。
                    let 保留名额 = 可能回排.as_ref().is_some_and(|队首| {
                        记录
                            .iter()
                            .any(|项| 项.身份 == *队首 && matches!(项.状态, 状态::Accepted))
                    });
                    if 排队数量 + usize::from(保留名额) >= 排队上限 {
                        return Err(QueryReply::CapacityExceeded);
                    }
                    状态::已排队(Box::new(载荷))
                }
                _ => 状态::Accepted,
            };
            记录.push(回执 {
                身份,
                指纹,
                控制,
                所属任务,
                状态,
            });
            文件
                .保存(&记录)
                .map_err(|_| QueryReply::RuntimeUnavailable)?;
            Ok(None)
        })
        .await
        .map_err(|_| QueryReply::RuntimeUnavailable)?
    }

    async fn 更新(&self, 身份: &操作身份, 状态: 状态) -> io::Result<()> {
        let 身份 = 身份.clone();
        let 文件 = self.文件.clone();
        tokio::task::spawn_blocking(move || {
            let (_锁, mut 记录) = 文件.加锁读取::<回执>()?;
            let 索引 = 记录
                .iter()
                .position(|项| 项.身份 == 身份)
                .ok_or(io::ErrorKind::NotFound)?;
            let 状态 = match 状态 {
                状态::Completed(终态) => {
                    let 全文 = 终态["text"].as_str().unwrap_or_default();
                    let 正文长度 = 全文.len() as u64;
                    let 已用 = 记录
                        .iter()
                        .filter_map(|项| match &项.状态 {
                            状态::Completed(值) if 值["outputAvailable"] == true => {
                                值["outputBytes"].as_u64()
                            }
                            _ => None,
                        })
                        .fold(0u64, u64::saturating_add);
                    let 文件名 = serde_json::to_vec(&身份)?;
                    let 可读取 = 已用.saturating_add(正文长度) <= 结果存储预算
                        && 文件
                            .原子写入(&文件.关联文件(&文件名), 全文.as_bytes())
                            .is_ok();
                    let mut 摘要 = 压缩结果(终态);
                    摘要["outputBytes"] = json!(正文长度);
                    摘要["outputAvailable"] = json!(可读取);
                    状态::Completed(摘要)
                }
                其余 => 其余,
            };
            记录[索引].状态 = 状态;
            文件.保存(&记录)
        })
        .await
        .map_err(io::Error::other)?
    }

    async fn 保存任务终态(
        &self,
        任务: &操作身份,
        终态: 状态,
        控制回执写入: tokio::task::JoinHandle<io::Result<()>>,
    ) -> io::Result<()> {
        let 控制结果 = 控制回执写入
            .await
            .unwrap_or_else(|错误| Err(io::Error::other(错误)));
        self.更新(任务, 终态).await?;
        控制结果
    }

    async fn 批量写入控制回执状态(
        文件: Arc<回执文件>,
        mut 待持久化: mpsc::UnboundedReceiver<控制回执>,
    ) -> io::Result<()> {
        let mut 未保存 = None;
        while let Some(首项) = 待持久化.recv().await {
            let mut 批次 = vec![首项];
            for 尝试 in 1..=回执写入次数 {
                while let Ok(项) = 待持久化.try_recv() {
                    批次.push(项);
                }
                let 文件 = 文件.clone();
                let 本次 = 批次.clone();
                let 结果 = tokio::task::spawn_blocking(move || -> io::Result<bool> {
                    let (_锁, mut 记录) = 文件.加锁读取::<回执>()?;
                    let mut 有缺失 = false;
                    let mut 有更新 = false;
                    for (身份, 状态) in 本次 {
                        if let Some(项) = 记录.iter_mut().find(|项| 项.控制 && 项.身份 == 身份)
                        {
                            项.状态 = 状态;
                            有更新 = true;
                        } else {
                            有缺失 = true;
                        }
                    }
                    if 有更新 {
                        文件.保存(&记录)?;
                    }
                    Ok(有缺失)
                })
                .await
                .unwrap_or_else(|错误| Err(io::Error::other(错误)));
                match 结果 {
                    Ok(有缺失) => {
                        if 有缺失 {
                            未保存.get_or_insert_with(|| io::ErrorKind::NotFound.into());
                        }
                        break;
                    }
                    Err(错误) if 尝试 == 回执写入次数 => {
                        未保存.get_or_insert(错误);
                    }
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                }
            }
        }
        未保存.map_or(Ok(()), Err)
    }

    async fn 记录控制结果(
        &self,
        身份: 操作身份,
        结果: 状态,
        待结算: Option<&mpsc::UnboundedSender<控制回执>>,
    ) {
        if let Some(队列) = 待结算 {
            let _ = 队列.send((身份, 结果));
        } else {
            let _ = self.更新(&身份, 结果).await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn 执行(
        &self,
        项目: Arc<RemoteProject>,
        信任: Arc<DeviceTrustStore>,
        身份: &操作身份,
        文本: String,
        控制: &mut mpsc::Receiver<控制请求>,
        控制终态: &mpsc::UnboundedSender<控制回执>,
        停止: watch::Receiver<bool>,
        已尝试启动: &mut bool,
    ) -> 状态 {
        if *停止.borrow()
            || !项目.任务仍获准(&信任, 身份.对端).await
            || !项目.由该设备按指定组合创建(身份.对端, &身份.会话).await
        {
            return 状态::Rejected;
        }
        let Ok(Ok(同机所有权)) = timeout(
            操作时限,
            等待本机会话轮次锁(项目.scope.配置域.join(轮次日志文件), 身份.会话.clone()),
        )
        .await
        else {
            return 状态::Rejected;
        };
        let Ok(守卫) = acquire_bounded(
            项目.scope.配置域.clone(),
            身份.会话.clone(),
            self.锁额度.clone(),
            操作时限,
        )
        .await
        else {
            return 状态::Rejected;
        };
        let mut 引擎 = match 项目.启动任务引擎(身份).await {
            Ok(引擎) => 引擎,
            Err(失败) => {
                return if tokio::task::spawn_blocking(move || 守卫.resolve())
                    .await
                    .is_ok_and(|结果| 结果.is_ok())
                {
                    失败
                } else {
                    状态::OutcomeUnknown
                };
            }
        };
        let mut 失权 = 守卫.subscribe_loss();
        let 状态 = tokio::select! {
            结果 = self.运行轮次(
                &项目, &信任, 身份, 文本, &mut 引擎, 控制, 控制终态, 停止, 已尝试启动,
            ) => 结果,
            _ = 失权.wait_for(|已失权| *已失权) => 轮次未确认("会话执行租约失效"),
        };
        控制.close();
        let 收尾 = 引擎.terminate_and_wait().await;
        if 收尾.is_err() || matches!(状态, 状态::OutcomeUnknown) {
            return 状态::OutcomeUnknown;
        }
        let 应更新历史版本 = *已尝试启动;
        if !tokio::task::spawn_blocking(move || -> io::Result<()> {
            if 应更新历史版本 && let Err(错误) = 同机所有权.更新历史版本() {
                let _ = writeln!(
                    io::stderr().lock(),
                    "Agent Link 会话历史版本更新失败：{:?}",
                    错误.kind()
                );
            }
            守卫.resolve().map_err(io::Error::other)
        })
        .await
        .is_ok_and(|结果| 结果.is_ok())
        {
            return 状态::OutcomeUnknown;
        }
        状态
    }

    #[allow(clippy::too_many_arguments)]
    async fn 运行轮次(
        &self,
        项目: &RemoteProject,
        信任: &Arc<DeviceTrustStore>,
        身份: &操作身份,
        文本: String,
        引擎: &mut AppServerProcess,
        控制: &mut mpsc::Receiver<控制请求>,
        控制终态: &mpsc::UnboundedSender<控制回执>,
        mut 停止: watch::Receiver<bool>,
        已尝试启动: &mut bool,
    ) -> 状态 {
        if *停止.borrow() || !项目.任务仍获准(信任, 身份.对端).await {
            return 状态::Rejected;
        }
        let Some(运行组合) = &项目.运行组合 else {
            return 状态::Rejected;
        };
        let 启动 = 构造轮次启动(
            &身份.会话,
            轮次启动选项 {
                输入: 轮次输入::文本(文本),
                工作目录: 项目.scope.工作目录.to_string_lossy().into_owned(),
                当前会话名称: None,
                沙箱策略: None,
                模型: None,
                模式: None,
                推理强度: None,
            },
        );
        let (Ok(mut 启动), Ok(mut 聚合)) = (启动, 轮次聚合::新建(身份.会话.clone()))
        else {
            return 状态::Rejected;
        };
        if *停止.borrow() {
            return 状态::Rejected;
        }
        运行组合.设置轮次参数(&mut 启动.参数);
        // 发送超时也可能已在运行时生效，越过此边界后禁止自动重排。
        *已尝试启动 = true;
        let 响应 = match timeout(操作时限, 引擎.request(6, 启动.方法, 启动.参数)).await
        {
            Ok(Ok(响应)) => 响应,
            Ok(Err(错误)) => return 轮次未确认(读写错误阶段(&错误)),
            Err(_) => return 轮次未确认("启动响应超时"),
        };
        let 结果 = &响应["result"];
        let Some(轮次) = 结果
            .pointer("/turn/id")
            .and_then(Value::as_str)
            .filter(|值| 合法轮次(值))
        else {
            return 轮次未确认("启动响应缺少轮次");
        };
        if 聚合.确认启动(结果).is_err() {
            return 轮次未确认("启动响应无法归并");
        }
        if self.更新(身份, 状态::Running(轮次.into())).await.is_err() {
            return 轮次未确认("运行回执写入失败");
        }
        let (本机投影, 待保存投影) = watch::channel(None);
        let 配置域 = 项目.scope.配置域.clone();
        let 会话 = 身份.会话.clone();
        let 投影轮次 = 轮次.to_owned();
        tokio::spawn(async move {
            if let Err(错误) = 推送本机活动(配置域, 会话, 投影轮次, 待保存投影).await
            {
                let _ = writeln!(
                    io::stderr().lock(),
                    "Agent Link 本机活动投影不可用：{:?}",
                    错误.kind()
                );
            }
        });
        let mut 投影节拍 = tokio::time::interval(Duration::from_millis(350));
        投影节拍.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut 已发送投影 = (0, false);
        let mut 运行设置已核实 = false;
        let mut 编号 = 7;
        let mut 待确认: Option<待确认控制> = None;
        let mut 待中断: Option<等待中断终态> = None;
        let mut 撤权截止 = None;
        let 等待撤权 = async {
            loop {
                tokio::time::sleep(授权复查间隔).await;
                if !项目.任务仍获准(信任, 身份.对端).await {
                    break;
                }
            }
        };
        tokio::pin!(等待撤权);
        loop {
            if 待确认.is_none()
                && let Some(结果) = 聚合.结果()
            {
                if let Some(项) = 待中断.take() {
                    let 状态 = if 结果["status"] == "interrupted" {
                        状态::Interrupted(轮次.into())
                    } else {
                        状态::Rejected
                    };
                    let _ = 控制终态.send((项.身份, 状态));
                }
                return 状态::Completed(结果);
            }
            if 聚合.错误().is_some() {
                return 轮次未确认("运行时报告轮次错误");
            }
            if 聚合.工具配对已隔离() {
                return 轮次未确认("工具事件未成对");
            }
            let 截止 = 待确认.as_ref().map(|项| 项.截止);
            let 中断截止 = 待中断.as_ref().and_then(|项| 项.截止);
            tokio::select! {
                biased;
                _ = async { let _ = 停止.wait_for(|已停止| *已停止).await; } => return 状态::OutcomeUnknown,
                _ = 等待截止(撤权截止) => return 状态::OutcomeUnknown,
                _ = &mut 等待撤权, if 撤权截止.is_none() => {
                    控制.close();
                    let 截止 = Instant::now() + 操作时限;
                    撤权截止 = Some(截止);
                    while let Ok(项) = 控制.try_recv() {
                        let _ = 控制终态.send((项.身份, 状态::Rejected));
                    }
                    let 已提交 = if 待中断.is_none() && !待确认.as_ref().is_some_and(|项| 项.中断) {
                        if let Ok(请求) = 构造轮次请求(
                            &身份.会话,
                            轮次动作::取消 { 轮次: 轮次.into() },
                            serde_json::Map::new(),
                        ) {
                            let 帧 = json!({"id":编号, "method":请求.方法, "params":请求.参数});
                            matches!(tokio::time::timeout_at(截止, 引擎.send(&帧)).await, Ok(Ok(())))
                        } else {
                            false
                        }
                    } else {
                        true
                    };
                    if !已提交 {
                        return 状态::OutcomeUnknown;
                    }
                }
                _ = 等待截止(截止) => {
                    if let Some(项) = 待确认.take() {
                        self.记录控制结果(项.身份, 状态::OutcomeUnknown,
                            撤权截止.is_some().then_some(控制终态)).await;
                    }
                }
                _ = 等待截止(中断截止) => {
                    if let Some(项) = &mut 待中断 {
                        项.截止 = None;
                        self.记录控制结果(项.身份.clone(), 状态::OutcomeUnknown,
                            撤权截止.is_some().then_some(控制终态)).await;
                    }
                }
                请求项 = 控制.recv(), if 待确认.is_none() && 撤权截止.is_none() => {
                    let Some(请求项) = 请求项 else { return 状态::OutcomeUnknown };
                    if 请求项.轮次 != 轮次 || 待中断.is_some() || !项目.任务仍获准(信任, 身份.对端).await {
                        let _ = self.更新(&请求项.身份, 状态::Rejected).await;
                        continue;
                    }
                    let 中断 = matches!(请求项.动作, 控制动作::中断);
                    let 请求 = match 请求项.动作 {
                        控制动作::插话(文本) => 构造轮次引导(&身份.会话, 轮次, 轮次输入::文本(文本)),
                        控制动作::中断 => 构造轮次请求(
                            &身份.会话,
                            轮次动作::取消 { 轮次: 轮次.into() },
                            serde_json::Map::new(),
                        ),
                    };
                    let Ok(请求) = 请求 else {
                        let _ = self.更新(&请求项.身份, 状态::Rejected).await;
                        continue;
                    };
                    let 帧 = json!({"id":编号, "method":请求.方法, "params":请求.参数});
                    if matches!(timeout(操作时限, 引擎.send(&帧)).await, Ok(Ok(()))) {
                        待确认 = Some(待确认控制 {
                            身份: 请求项.身份, 编号, 截止: Instant::now() + 操作时限, 中断,
                        });
                        编号 += 1;
                    } else {
                        let _ = self.更新(&请求项.身份, 状态::OutcomeUnknown).await;
                        return 状态::OutcomeUnknown;
                    }
                }
                _ = 投影节拍.tick(), if !本机投影.is_closed() => {
                    if let Some((_, 活动)) = self.活动.lock().await.活动流.back()
                        && let Some(mut 快照) = 活动.本机快照(&身份.会话, 轮次, &mut 已发送投影, 运行设置已核实)
                    {
                        if 运行设置已核实 {
                            快照["runtimeSelection"] = json!(运行组合);
                        }
                        本机投影.send_replace(Some(快照));
                    }
                }
                事件 = 引擎.next_event() => match 事件 {
                    Ok(AppServerEvent::Notification(通知)) => {
                        if 通知["method"] == "thread/settings/updated"
                            && 通知["params"]["threadId"] == 身份.会话
                        {
                            运行设置已核实 = 运行组合.匹配活动设置(&通知["params"]["threadSettings"]);
                        }
                        if let Some((_, activity)) = self.活动.lock().await.活动流.back_mut() {
                            activity.record(&通知, &身份.会话, 轮次);
                        }
                        if 聚合.记录通知(通知).is_err() { return 轮次未确认("运行事件无法归并"); }
                    }
                    Ok(AppServerEvent::Response(响应)) => {
                        if let Some(项) = 待确认.take_if(|项| 响应["id"].as_u64() == Some(项.编号)) {
                            let 状态 = 控制回执(&响应, 轮次, 项.中断);
                            if matches!(状态, 状态::Steered(_)) {
                                聚合.引导成功(轮次);
                            }
                            if matches!(状态, 状态::InterruptRequested(_)) {
                                待中断 = Some(等待中断终态 {
                                    身份: 项.身份.clone(),
                                    截止: Some(Instant::now() + 操作时限),
                                });
                            }
                            self.记录控制结果(项.身份, 状态,
                                撤权截止.is_some().then_some(控制终态)).await;
                        }
                    }
                    Ok(AppServerEvent::ServerRequest(_)) => return 轮次未确认("收到未处理的运行时请求"),
                    Ok(AppServerEvent::StdoutClosed | AppServerEvent::Exited(_)) => return 轮次未确认("运行时事件流结束"),
                    Err(错误) => return 轮次未确认(读写错误阶段(&错误)),
                    Ok(_) => {}
                }
            }
        }
    }
}

fn 轮次未确认(阶段: &'static str) -> 状态 {
    let _ = writeln!(io::stderr().lock(), "Agent Link 轮次结果未确认：{阶段}");
    状态::OutcomeUnknown
}

fn 读写错误阶段(错误: &AppServerError) -> &'static str {
    match 错误 {
        AppServerError::Remote { .. } => "运行时拒绝请求",
        AppServerError::服务端请求缺少处理器 { .. } => "请求期间收到未处理的运行时请求",
        AppServerError::ProcessExited(_) | AppServerError::StdoutClosed { .. } => {
            "运行时事件流结束"
        }
        AppServerError::StreamLineTooLarge { .. } | AppServerError::EventBufferLimit { .. } => {
            "运行时响应超出事件限制"
        }
        AppServerError::Protocol(_) | AppServerError::响应信封无效 { .. } => {
            "运行时响应格式错误"
        }
        _ => "无法读写运行时事件",
    }
}

async fn 等待本机会话轮次锁(
    日志: std::path::PathBuf,
    会话: String,
) -> io::Result<会话轮次锁> {
    let 会话日志 = 日志.clone();
    let 所有权 =
        tokio::task::spawn_blocking(move || 获取会话轮次锁(&会话日志, &会话).map(|锁| (锁, 会话)))
            .await
            .map_err(io::Error::other)?
            .map_err(io::Error::from)?;
    let (会话锁, 会话) = 所有权;
    loop {
        let 日志路径 = 日志.clone();
        let 会话编号 = 会话.clone();
        let 可执行 =
            tokio::task::spawn_blocking(move || match 获取轮次日志锁(&日志路径, false) {
                Ok(_锁) => Ok(Some(!读取未确认轮次(&日志路径)?.contains_key(&会话编号))),
                Err(std::fs::TryLockError::WouldBlock) => Ok(None),
                Err(错误) => Err(io::Error::from(错误)),
            })
            .await
            .map_err(io::Error::other)??;
        match 可执行 {
            Some(true) => return Ok(会话锁),
            Some(false) => return Err(io::ErrorKind::WouldBlock.into()),
            None => tokio::time::sleep(Duration::from_millis(25)).await,
        }
    }
}

fn 摘要任务(标识: String, 状态: 状态, 是否活动: bool) -> 任务摘要 {
    use 任务摘要状态 as 摘要;
    let mut 摘要 = 任务摘要 {
        请求标识: 标识,
        状态: 摘要::OutcomeUnknown,
        轮次标识: None,
        轮次状态: None,
        结果可用: false,
    };
    摘要.状态 = match 状态 {
        状态::已排队(_) => 摘要::已排队,
        状态::已撤回 => 摘要::已撤回,
        状态::Accepted if 是否活动 => 摘要::Accepted,
        状态::Running(轮次) => {
            摘要.轮次标识 = Some(轮次);
            if 是否活动 {
                摘要::Running
            } else {
                摘要::OutcomeUnknown
            }
        }
        状态::Completed(轮次) => {
            摘要.轮次标识 = 轮次["turnId"]
                .as_str()
                .filter(|值| 合法轮次(值))
                .map(str::to_owned);
            摘要.轮次状态 = match 轮次["status"].as_str() {
                Some("completed") => Some(轮次终态::Completed),
                Some("interrupted") => Some(轮次终态::Interrupted),
                Some("failed") => Some(轮次终态::Failed),
                _ => None,
            };
            摘要.结果可用 = 摘要.轮次标识.is_some() && 轮次["outputAvailable"] == true;
            摘要::Completed
        }
        状态::RuntimeUnsupported => 摘要::RuntimeUnsupported,
        状态::CommandSandboxUnavailable => 摘要::CommandSandboxUnavailable,
        状态::Rejected => 摘要::Rejected,
        _ => 摘要::OutcomeUnknown,
    };
    摘要
}

impl RemoteProject {
    async fn 启动任务引擎(&self, 身份: &操作身份) -> Result<AppServerProcess, 状态> {
        let Some(运行组合) = &self.运行组合 else {
            return Err(状态::Rejected);
        };
        let mut 引擎 = AppServerProcess::spawn(
            &self.program,
            &self.scope.工作目录,
            Some(&self.scope.配置域),
        )
        .await
        .map_err(|_| 状态::Rejected)?;
        let 启动截止 = Instant::now() + 操作时限;
        let 启动 = async {
            tokio::time::timeout_at(启动截止, self.scope.初始化并核对域(&mut 引擎))
                .await
                .map_err(|_| 状态::Rejected)?
                .map_err(|_| 状态::Rejected)?;
            #[cfg(windows)]
            if !matches!(
                tokio::time::timeout_at(启动截止, 请求(&mut 引擎, 2, "windowsSandbox/readiness", Value::Null)).await,
                Ok(Ok(结果)) if 结果["status"] == "ready"
            ) {
                return Err(状态::CommandSandboxUnavailable);
            }
            tokio::time::timeout_at(启动截止, async {
            let 元数据 = 请求(
                &mut 引擎,
                3,
                "thread/read",
                json!({"threadId":身份.会话,"includeTurns":false}),
            )
            .await
            .map_err(|_| 状态::Rejected)?;
            if 元数据.pointer("/thread/id").and_then(Value::as_str) != Some(身份.会话.as_str())
                || !匹配会话项目(&元数据["thread"]["cwd"], &self.scope.工作目录)
            {
                return Err(状态::Rejected);
            }
            let mut 参数 = json!({"threadId":身份.会话,"cwd":self.scope.工作目录,
                "sandbox":"workspace-write","approvalPolicy":"never"});
            运行组合.设置启动参数(&mut 参数);
            let 响应 = 请求(&mut 引擎, 4, "thread/resume", 参数.clone())
                .await
                .map_err(|_| 状态::Rejected)?;
            if 响应.pointer("/thread/id").and_then(Value::as_str) != Some(身份.会话.as_str())
                || !匹配会话项目(&响应["thread"]["cwd"], &self.scope.工作目录)
                || 响应["sandbox"]["type"] != "workspaceWrite"
                || 响应["approvalPolicy"] != "never"
            {
                return Err(状态::Rejected);
            }
            核对新会话模型设置(参数.as_object().ok_or(状态::Rejected)?, &身份.会话, &响应)
                .map_err(|_| 状态::Rejected)
            }).await.unwrap_or(Err(状态::Rejected))?;
            #[cfg(windows)]
            if !验证命令沙箱(&mut 引擎, &self.scope.工作目录).await {
                return Err(状态::CommandSandboxUnavailable);
            }
            Ok(())
        }.await;
        if let Err(失败) = 启动 {
            return Err(if 引擎.terminate_and_wait().await.is_ok() {
                失败
            } else {
                状态::OutcomeUnknown
            });
        }
        Ok(引擎)
    }
}

#[cfg(windows)]
async fn 验证命令沙箱(引擎: &mut AppServerProcess, 工作目录: &Path) -> bool {
    const 预期: &str = "twinny-agent-link-sandbox-ready";
    let Some(系统目录) = std::env::var_os("SystemRoot") else {
        return false;
    };
    let 命令程序 = std::path::PathBuf::from(系统目录)
        .join("System32")
        .join("cmd.exe");
    // Windows 命令沙箱要求使用官方默认输出上限。探针只产生一行固定文本。
    let 参数 = json!({
        "command":[命令程序, "/d", "/c", "echo", 预期],
        "cwd":工作目录,
        "sandboxPolicy":{"type":"workspaceWrite","networkAccess":false},
        "timeoutMs":3000,
    });
    matches!(
        timeout(操作时限, 请求(引擎, 5, "command/exec", 参数)).await,
        Ok(Ok(结果)) if 结果["exitCode"] == 0
            && 结果["stdout"].as_str().is_some_and(|文本| 文本.trim() == 预期)
    )
}

fn 状态回执(身份: &操作身份, 状态: 状态) -> QueryReply {
    match 状态 {
        状态::已排队(_) => 排队回执(身份),
        其余 => QueryReply::Completed(
            json!({"requestId":身份.请求, "sessionId":身份.会话, "task":其余}),
        ),
    }
}

fn 排队回执(身份: &操作身份) -> QueryReply {
    QueryReply::Completed(json!({
        "requestId":身份.请求, "sessionId":身份.会话, "task":{"state":"queued"}
    }))
}

fn 内容指纹(轮次: Option<&str>, 文本: &str) -> [u8; 32] {
    let mut 指纹 = Sha256::new();
    if let Some(轮次) = 轮次 {
        指纹.update(轮次.as_bytes());
    }
    指纹.update([0]);
    指纹.update(文本.as_bytes());
    指纹.finalize().into()
}

pub(crate) fn 合法轮次(值: &str) -> bool {
    !值.is_empty()
        && 值.len() <= 128
        && 值
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
}

fn 压缩结果(结果: Value) -> Value {
    let 原文 = 结果["text"].as_str().unwrap_or_default();
    let 全文: String = 原文
        .chars()
        .filter(|字| !字.is_control() || matches!(*字, '\n' | '\t'))
        .collect();
    let 最大长度 = 全文.floor_char_boundary(正文上限);
    json!({"turnId":结果["turnId"],"status":结果["status"],"text":&全文[..最大长度],"truncated":最大长度 < 原文.len()})
}

fn 读取结果页(mut 文件: File, 长度: u64, 偏移: u64) -> io::Result<Value> {
    if 文件.metadata()?.len() != 长度 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if 偏移 > 长度 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    文件.seek(SeekFrom::Start(偏移))?;
    let mut 字节 = vec![0; (长度 - 偏移).min(分页字节 as u64) as usize];
    文件.read_exact(&mut 字节)?;
    let 文本 = match std::str::from_utf8(&字节) {
        Ok(文本) => 文本,
        Err(错误)
            if 错误.error_len().is_none()
                && 错误.valid_up_to() > 0
                && 偏移 + (字节.len() as u64) < 长度 =>
        {
            std::str::from_utf8(&字节[..错误.valid_up_to()]).map_err(io::Error::other)?
        }
        Err(_) => return Err(io::ErrorKind::InvalidInput.into()),
    };
    let 下页 = 偏移 + 文本.len() as u64;
    Ok(
        json!({"offset":偏移,"nextOffset":(下页 < 长度).then_some(下页),"totalBytes":长度,"text":文本}),
    )
}

async fn 等待截止(截止: Option<Instant>) {
    match 截止 {
        Some(截止) => sleep_until(截止).await,
        None => std::future::pending().await,
    }
}

fn 控制回执(响应: &Value, 轮次: &str, 中断: bool) -> 状态 {
    match (响应.get("result"), 响应.get("error")) {
        (Some(值), None) if 中断 && 值.as_object().is_some_and(|对象| 对象.is_empty()) => {
            状态::InterruptRequested(轮次.into())
        }
        (Some(值), None) if !中断 && 值["turnId"].as_str() == Some(轮次) => {
            状态::Steered(轮次.into())
        }
        (None, Some(错误)) if 错误["code"] == -32601 => 状态::RuntimeUnsupported,
        (None, Some(错误)) if 错误["code"].is_number() => 状态::Rejected,
        _ => 状态::OutcomeUnknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn 另一会话暂持日志锁后接收端可执行() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-scope-lock-{}",
            uuid::Uuid::from_bytes(随机)
        ));
        std::fs::create_dir(&目录).unwrap();
        let 日志 = 目录.join(轮次日志文件);
        let 暂持 = 获取轮次日志锁(&日志, true).unwrap();
        let 任务 = tokio::spawn(等待本机会话轮次锁(
            日志.clone(),
            "requested".into(),
        ));
        timeout(Duration::from_secs(3), async {
            loop {
                if matches!(
                    获取会话轮次锁(&日志, "requested"),
                    Err(std::fs::TryLockError::WouldBlock)
                ) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        assert!(!任务.is_finished());
        assert!(获取会话轮次锁(&日志, "other").is_ok());
        drop(暂持);
        drop(
            timeout(Duration::from_secs(3), 任务)
                .await
                .unwrap()
                .unwrap()
                .unwrap(),
        );
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 未启动队首占用一个队列名额且不可用队列不阻止直接运行() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 根 =
            std::env::temp_dir().join(format!("twinny-排队额度-{}", uuid::Uuid::from_bytes(随机)));
        std::fs::create_dir(&根).unwrap();
        let 宿主 = 运行宿主::打开(&根, b"queue-capacity").unwrap();
        let 任务 = |编号| 操作身份 {
            对端: [1; 32],
            会话: "会话".into(),
            请求: format!("任务-{编号}"),
        };
        let 认领 = 任务(0);
        assert!(matches!(
            宿主
                .预留(
                    &认领,
                    [0; 32],
                    请求类别::运行 { 队列可用: true },
                    true,
                    None
                )
                .await,
            Ok(None)
        ));
        let 排队 = |可能回排| 请求类别::排队 {
            载荷: 排队载荷 {
                文本: "正文".into(),
                运行组合: Codex运行组合::新建("fixture", "model", "xhigh").unwrap(),
                目录指纹: [1; 32],
            },
            可能回排,
        };
        for 编号 in 1..排队上限 {
            assert!(matches!(
                宿主
                    .预留(&任务(编号), [1; 32], 排队(Some(认领.clone())), true, None)
                    .await,
                Ok(None)
            ));
        }
        let 候选 = 任务(排队上限);
        assert!(matches!(
            宿主
                .预留(&候选, [1; 32], 排队(Some(认领.clone())), true, None)
                .await,
            Err(QueryReply::CapacityExceeded)
        ));
        宿主
            .更新(&认领, 状态::Running("轮次".into()))
            .await
            .unwrap();
        assert!(matches!(
            宿主
                .预留(&候选, [1; 32], 排队(Some(认领)), true, None)
                .await,
            Ok(None)
        ));

        let 直接运行 = 任务(排队上限 + 1);
        assert!(matches!(
            宿主
                .预留(
                    &直接运行,
                    [2; 32],
                    请求类别::运行 { 队列可用: true },
                    true,
                    None
                )
                .await,
            Err(QueryReply::CapacityExceeded)
        ));
        assert!(matches!(
            宿主
                .预留(
                    &直接运行,
                    [2; 32],
                    请求类别::运行 {
                        队列可用: false
                    },
                    true,
                    None
                )
                .await,
            Ok(None)
        ));
        assert_eq!(宿主.查询(候选.clone()).await, 排队回执(&候选));
        drop(宿主);
        std::fs::remove_dir_all(根).unwrap();
    }

    #[tokio::test]
    async fn 排队回执重启后按序认领并拒绝跨域派发() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 根 =
            std::env::temp_dir().join(format!("twinny-排队恢复-{}", uuid::Uuid::from_bytes(随机)));
        let 工作区 = 根.join("工作区");
        let 配置 = 根.join("配置");
        std::fs::create_dir_all(&工作区).unwrap();
        std::fs::create_dir(&配置).unwrap();
        let 打开项目 = |工作区: &Path| {
            let mut 项目 = RemoteProject::open(
                "test".into(),
                工作区,
                &配置,
                &std::env::current_exe().unwrap(),
                Default::default(),
            )
            .unwrap();
            项目.运行组合 = Some(Codex运行组合::新建("fixture", "model", "xhigh").unwrap());
            项目
        };
        let 项目 = Arc::new(打开项目(&工作区));
        let 对端 = [1; 32];
        let 会话 = "019c0000-0000-7000-8000-000000000012";
        let 任务 = |编号| 操作身份 {
            对端,
            会话: 会话.into(),
            请求: format!("019c0000-0000-7000-8000-{编号:012}"),
        };
        let 打开宿主 = || 运行宿主::打开(&根, b"queue-test").map(Arc::new);
        let 宿主 = 打开宿主().unwrap();
        assert!(打开宿主().is_err());
        let 首项 = 任务(8);
        let 撤回 = 任务(7);
        let 次项 = 任务(9);
        let 变更域 = 任务(10);
        for 身份 in [&首项, &撤回, &次项, &变更域] {
            assert_eq!(
                宿主.排队(&项目, 身份.clone(), "私有负载".into()).await,
                排队回执(身份),
            );
        }
        assert_eq!(
            宿主.排队(&项目, 首项.clone(), "另一个负载".into()).await,
            QueryReply::RequestConflict
        );
        let 取消 = 状态回执(&撤回, 状态::已撤回);
        assert_eq!(宿主.撤回排队(撤回.clone()).await, 取消);
        assert_eq!(宿主.撤回排队(撤回.clone()).await, 取消);
        assert_eq!(宿主.排队(&项目, 撤回, "私有负载".into()).await, 取消);
        drop(宿主);

        let 宿主 = 打开宿主().unwrap();
        assert_eq!(宿主.查询(首项.clone()).await, 排队回执(&首项));
        let QueryReply::Completed(摘要) = 宿主.历史(对端, 会话.into(), None).await else {
            panic!("缺少持久队列");
        };
        assert_eq!(摘要["tasks"][0]["state"], "queued");
        assert_eq!(摘要["tasks"][1]["state"], "cancelled");
        assert!(!摘要.to_string().contains("私有负载"));
        let (认领, 载荷) = 宿主.取队首(&项目).await.unwrap().unwrap();
        assert!(认领 == 首项);
        assert_eq!(载荷.文本, "私有负载");
        assert_eq!(
            宿主.撤回排队(首项.clone()).await,
            QueryReply::RequestConflict
        );
        let 设备目录 = 根.join("设备");
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&设备目录)
                .unwrap();
        }
        let 信任 = crate::agent_lan_pairing::open_device_trust(&设备目录).unwrap();
        {
            let mut 活动 = 宿主.活动.lock().await;
            // 已认领且持有活动锁时也能立即请求停机。
            宿主.停止接单();
            assert!(*宿主.停止.borrow());
            宿主.派发(
                &mut 活动,
                项目.clone(),
                Arc::new(信任),
                认领,
                待执行输入::排队(载荷),
            );
        }
        tokio::time::timeout(操作时限, 宿主.等待活动任务())
            .await
            .unwrap();
        assert_eq!(宿主.查询(首项.clone()).await, 排队回执(&首项));
        drop(宿主);

        let 宿主 = 打开宿主().unwrap();
        assert!(宿主.取队首(&项目).await.unwrap().unwrap().0 == 首项);
        // 在确认实际发送前异常退出，只能保留未知结果，不能重复派发。
        drop(宿主);

        let 宿主 = 打开宿主().unwrap();
        assert_eq!(
            宿主.查询(首项.clone()).await,
            状态回执(&首项, 状态::OutcomeUnknown)
        );
        assert!(宿主.取队首(&项目).await.unwrap().unwrap().0 == 次项);
        let 新工作区 = 根.join("另一个工作区");
        std::fs::create_dir(&新工作区).unwrap();
        let 新项目 = 打开项目(&新工作区);
        assert_ne!(项目.目录指纹, 新项目.目录指纹);
        assert!(宿主.取队首(&新项目).await.unwrap().is_none());
        assert_eq!(
            宿主.查询(变更域.clone()).await,
            状态回执(&变更域, 状态::Rejected)
        );
        drop((宿主, 项目, 新项目));
        std::fs::remove_dir_all(根).unwrap();
    }

    #[tokio::test]
    async fn 历史只列当前对端和会话的任务并按原提交顺序分页() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-task-history-{}",
            uuid::Uuid::from_bytes(随机)
        ));
        std::fs::create_dir(&目录).unwrap();
        let 宿主 = 运行宿主::打开(&目录, b"history").unwrap();
        let 任务 = |编号: usize, 对端, 会话: &str| 操作身份 {
            对端,
            会话: 会话.into(),
            请求: format!("019c0000-0000-7000-8000-{编号:012}"),
        };
        let 对端 = [7; 32];
        let 会话 = "local-session";
        let 标识 = |编号| 任务(编号, 对端, 会话);
        for 编号 in (1..=任务页大小 + 1).rev() {
            let 身份 = 标识(编号);
            assert!(matches!(
                宿主
                    .预留(
                        &身份,
                        [1; 32],
                        请求类别::运行 { 队列可用: true },
                        true,
                        None
                    )
                    .await,
                Ok(None)
            ));
        }
        let 其他设备 = 任务(99, [8; 32], 会话);
        let 其他会话 = 任务(98, 对端, "unrelated-session");
        for 身份 in [&其他设备, &其他会话] {
            assert!(matches!(
                宿主
                    .预留(身份, [2; 32], 请求类别::运行 { 队列可用: true }, true, None)
                    .await,
                Ok(None)
            ));
        }
        assert!(matches!(
            宿主
                .预留(
                    &标识(100),
                    [3; 32],
                    请求类别::插话,
                    true,
                    Some(标识(1).请求)
                )
                .await,
            Ok(None)
        ));
        宿主
            .更新(&标识(任务页大小 + 1), 状态::Running("known-turn".into()))
            .await
            .unwrap();
        宿主
            .更新(
                &标识(1),
                状态::Completed(json!({
                    "turnId":"turn-old", "status":"completed", "text":"保留的结果"
                })),
            )
            .await
            .unwrap();
        drop(宿主);
        let 宿主 = 运行宿主::打开(&目录, b"history").unwrap();
        let QueryReply::Completed(首批) = 宿主.历史(对端, 会话.into(), None).await else {
            panic!("缺少首批任务");
        };
        assert_eq!(首批["tasks"].as_array().unwrap().len(), 任务页大小);
        assert_eq!(首批["tasks"][0]["requestId"], 标识(任务页大小 + 1).请求);
        assert_eq!(首批["tasks"][0]["state"], "outcomeUnknown");
        assert_eq!(首批["tasks"][0]["turnId"], "known-turn");
        assert_eq!(首批["nextCursor"], 标识(2).请求);
        assert_eq!(
            宿主.历史(对端, 会话.into(), Some(其他会话.请求)).await,
            QueryReply::AccessDenied
        );
        let QueryReply::Completed(末页) = 宿主.历史(对端, 会话.into(), Some(标识(2).请求)).await
        else {
            panic!("缺少末页任务");
        };
        assert_eq!(
            末页["tasks"],
            json!([{
                "requestId":标识(1).请求,"state":"completed","turnId":"turn-old",
                "turnStatus":"completed","outputAvailable":true
            }])
        );
        assert!(末页["nextCursor"].is_null());
        drop(宿主);
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[tokio::test]
    async fn 回执接近容量时保留有效取消并结算未派发控制() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-lan-capacity-{}",
            uuid::Uuid::from_bytes(随机)
        ));
        std::fs::create_dir(&目录).unwrap();
        let 宿主 = 运行宿主::打开(&目录, b"capacity").unwrap();
        let 任务 = 操作身份 {
            对端: [1; 32],
            会话: "session".into(),
            请求: "task".into(),
        };
        let 既有: Vec<_> = (0..回执数量 - 2)
            .map(|编号| 回执 {
                身份: 操作身份 {
                    请求: format!("previous-{编号}"),
                    ..任务.clone()
                },
                指纹: [0; 32],
                控制: false,
                所属任务: None,
                状态: 状态::Rejected,
            })
            .collect();
        {
            let (_锁, _) = 宿主.文件.加锁读取::<回执>().unwrap();
            宿主.文件.保存(&既有).unwrap();
        }
        assert!(matches!(
            宿主
                .预留(
                    &任务,
                    [1; 32],
                    请求类别::运行 { 队列可用: true },
                    true,
                    None
                )
                .await,
            Ok(None)
        ));
        宿主
            .更新(&任务, 状态::Running("active".into()))
            .await
            .unwrap();
        let 控制 = 操作身份 {
            请求: "control".into(),
            ..任务.clone()
        };
        let 所属任务 = Some(任务.请求);
        assert!(matches!(
            宿主
                .预留(&控制, [2; 32], 请求类别::插话, true, 所属任务.clone())
                .await,
            Err(QueryReply::CapacityExceeded)
        ));
        assert!(matches!(
            宿主
                .预留(
                    &控制,
                    [2; 32],
                    请求类别::取消("stale".into()),
                    true,
                    所属任务.clone()
                )
                .await,
            Err(QueryReply::AccessDenied)
        ));
        assert!(matches!(
            宿主
                .预留(
                    &控制,
                    [3; 32],
                    请求类别::取消("active".into()),
                    true,
                    所属任务.clone()
                )
                .await,
            Ok(None)
        ));
        assert!(matches!(
            宿主
                .预留(
                    &控制,
                    [3; 32],
                    请求类别::取消("active".into()),
                    false,
                    所属任务
                )
                .await,
            Ok(Some(_))
        ));
        let (发送, mut 接收) = mpsc::channel(1);
        assert!(
            发送
                .try_send(控制请求 {
                    身份: 控制.clone(),
                    轮次: "active".into(),
                    动作: 控制动作::中断,
                })
                .is_ok()
        );
        接收.close();
        let (控制终态, 待持久化) = mpsc::unbounded_channel();
        let 写入 = tokio::spawn(运行宿主::批量写入控制回执状态(
            宿主.文件.clone(),
            待持久化,
        ));
        let 未派发 = 接收.recv().await.unwrap();
        控制终态.send((未派发.身份, 状态::Rejected)).unwrap();
        timeout(Duration::from_secs(2), async {
            loop {
                if 宿主.查询(控制.clone()).await == 状态回执(&控制, 状态::Rejected) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        drop(控制终态);
        写入.await.unwrap().unwrap();
        assert_eq!(
            宿主.查询(控制.clone()).await,
            状态回执(&控制, 状态::Rejected)
        );
        drop(宿主);
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 拒绝跨轮次插话且保留协议不支持状态() {
        assert!(matches!(
            控制回执(
                &json!({"id":5,"result":{"turnId":"other"}}),
                "expected",
                false
            ),
            状态::OutcomeUnknown
        ));
        assert!(matches!(
            控制回执(&json!({"id":5,"error":{"code":-32601}}), "expected", false),
            状态::RuntimeUnsupported
        ));
        assert!(matches!(
            控制回执(&json!({"id":5,"result":{"turnId":"expected"}}), "expected", false),
            状态::Steered(轮次) if 轮次 == "expected"
        ));
    }

    #[tokio::test]
    async fn 控制回执持久化失败仍保留任务终态和正文() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-lan-receipt-write-{}",
            uuid::Uuid::from_bytes(随机)
        ));
        std::fs::create_dir(&目录).unwrap();
        let 宿主 = 运行宿主::打开(&目录, b"receipt-write").unwrap();
        let 任务 = 操作身份 {
            对端: [1; 32],
            会话: "session".into(),
            请求: "task".into(),
        };
        let 控制 = 操作身份 {
            请求: "control".into(),
            ..任务.clone()
        };
        assert!(matches!(
            宿主
                .预留(
                    &任务,
                    [1; 32],
                    请求类别::运行 { 队列可用: true },
                    true,
                    None
                )
                .await,
            Ok(None)
        ));
        let 有效控制 = 操作身份 {
            请求: "known-control".into(),
            ..任务.clone()
        };
        assert!(matches!(
            宿主
                .预留(
                    &有效控制,
                    [2; 32],
                    请求类别::插话,
                    true,
                    Some(任务.请求.clone())
                )
                .await,
            Ok(None)
        ));
        let (发送, 接收) = mpsc::unbounded_channel();
        发送
            .send((控制.clone(), 状态::Steered("turn".into())))
            .unwrap();
        发送
            .send((有效控制.clone(), 状态::Steered("turn".into())))
            .unwrap();
        drop(发送);
        let 写入 = tokio::spawn(运行宿主::批量写入控制回执状态(
            宿主.文件.clone(),
            接收,
        ));
        let 错误 = 宿主
            .保存任务终态(
                &任务,
                状态::Completed(json!({"turnId": "turn", "status": "completed", "text": "正文"})),
                写入,
            )
            .await
            .unwrap_err();
        assert_eq!(错误.kind(), io::ErrorKind::NotFound);
        assert_eq!(宿主.查询(控制).await, QueryReply::AccessDenied);
        assert_eq!(
            宿主.查询(有效控制.clone()).await,
            状态回执(&有效控制, 状态::Steered("turn".into()))
        );
        let QueryReply::Completed(任务状态) = 宿主.查询(任务.clone()).await else {
            panic!("缺少任务终态");
        };
        assert_eq!(任务状态["task"]["state"], "completed");
        let QueryReply::Completed(正文) = 宿主.结果(任务, 0).await else {
            panic!("缺少任务结果");
        };
        assert_eq!(正文["output"]["text"], "正文");
        drop(宿主);
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 中断响应只确认请求已提交() {
        assert!(matches!(
            控制回执(&json!({"id":5,"result":{}}), "expected", true),
            状态::InterruptRequested(轮次) if 轮次 == "expected"
        ));
        assert!(matches!(
            控制回执(
                &json!({"id":5,"result":{"turnId":"expected"}}),
                "expected",
                true
            ),
            状态::OutcomeUnknown
        ));
    }

    #[test]
    fn 同一会话的新任务不能使未结算的旧控制回执重新活动() {
        let (控制, _) = mpsc::channel(1);
        let (_, 结束) = watch::channel(false);
        let 身份 = 操作身份 {
            对端: [1; 32],
            会话: "会话".into(),
            请求: "操作".into(),
        };
        let 活动 = 活动任务 {
            可回排: false,
            身份: 操作身份 {
                请求: "新任务".into(),
                ..身份.clone()
            },
            控制,
            结束,
        };
        let 回执 = 回执 {
            身份,
            指纹: [0; 32],
            控制: true,
            所属任务: Some("旧任务".into()),
            状态: 状态::InterruptRequested("旧轮次".into()),
        };
        let QueryReply::Completed(结果) = 运行宿主::回送(回执, Some(&活动)) else {
            panic!("缺少控制回执");
        };
        assert_eq!(结果["task"]["state"], "outcomeUnknown");
    }

    #[test]
    fn 历史快照忽略其他会话和设备但检测目标任务启停() {
        let mut 槽 = 任务槽::default();
        let 对端 = [1; 32];
        let 会话 = "目标会话";
        let 范围 = (对端, 会话.into());
        let 活动任务 = |设备, 会话: &str| {
            let (控制, _) = mpsc::channel(1);
            let (_, 结束) = watch::channel(false);
            活动任务 {
                可回排: false,
                身份: 操作身份 {
                    对端: 设备,
                    会话: 会话.into(),
                    请求: "请求".into(),
                },
                控制,
                结束,
            }
        };

        let 标记 = 槽.标记历史快照(&范围);
        槽.替换(Some(活动任务(对端, "其他会话")));
        槽.替换(None);
        槽.替换(Some(活动任务([2; 32], 会话)));
        assert_eq!(槽.核对历史快照(&范围, &标记), Ok(None));
        槽.替换(None);

        槽.替换(Some(活动任务(对端, 会话)));
        let 执行中 = 槽.标记历史快照(&范围);
        assert_eq!(槽.核对历史快照(&范围, &执行中), Ok(Some("请求".into())));
        槽.替换(None);
        assert_eq!(槽.核对历史快照(&范围, &执行中), Err(()));

        let 新标记 = 槽.标记历史快照(&范围);
        assert_eq!(槽.核对历史快照(&范围, &标记), Err(()));
        assert_eq!(槽.核对历史快照(&范围, &新标记), Ok(None));
        drop(新标记);
        槽.标记历史快照(&(对端, "下一会话".into()));
        assert!(!槽.历史快照.contains_key(&范围));
    }

    #[tokio::test(start_paused = true)]
    async fn 等待历史读盘额度不会占用活动锁且有时限() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-lan-history-read-{}",
            uuid::Uuid::from_bytes(随机)
        ));
        std::fs::create_dir(&目录).unwrap();
        let 宿主 = 运行宿主::打开(&目录, b"history-read").unwrap();
        let 许可 = 宿主.历史读盘额度.try_acquire().unwrap();
        {
            let 查询 = 宿主.历史([1; 32], "会话".into(), None);
            tokio::pin!(查询);
            tokio::select! {
                biased;
                _ = &mut 查询 => panic!("读盘额度用完时应异步等待"),
                _ = tokio::task::yield_now() => {}
            }
            assert!(宿主.活动.try_lock().is_ok());
            assert_eq!(查询.await, QueryReply::TimedOut);
        }
        drop(许可);
        drop(宿主);
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 历史查询超时会取消尚未开始的读盘() {
        let 运行时 = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_time()
            .start_paused(true)
            .build()
            .unwrap();
        运行时.block_on(async {
            let mut 随机 = [0; 16];
            getrandom::fill(&mut 随机).unwrap();
            let 目录 = std::env::temp_dir().join(format!(
                "twinny-lan-history-cancel-{}",
                uuid::Uuid::from_bytes(随机)
            ));
            std::fs::create_dir(&目录).unwrap();
            let 宿主 = 运行宿主::打开(&目录, b"history-cancel").unwrap();
            let (文件锁, _) = 宿主.文件.加锁读取::<回执>().unwrap();
            let (释放, 等待释放) = std::sync::mpsc::channel::<()>();
            let (已占用, 占用确认) = tokio::sync::oneshot::channel();
            let 占用 = tokio::task::spawn_blocking(move || {
                let _ = 已占用.send(());
                let _ = 等待释放.recv();
            });
            占用确认.await.unwrap();

            {
                let 查询 = 宿主.历史([1; 32], "会话".into(), None);
                tokio::pin!(查询);
                tokio::select! {
                    biased;
                    _ = &mut 查询 => panic!("阻塞线程尚未空闲"),
                    _ = tokio::task::yield_now() => {}
                }
                assert_eq!(宿主.历史读盘额度.available_permits(), 0);
                tokio::time::advance(操作时限).await;
                assert_eq!(查询.await, QueryReply::TimedOut);
            }

            // 文件仍被锁定。过期读取若进入线程，后续任务会被它挡住。
            释放.send(()).unwrap();
            占用.await.unwrap();
            tokio::time::resume();
            let 后续 = timeout(Duration::from_secs(2), tokio::task::spawn_blocking(|| ())).await;
            drop(文件锁);
            assert!(matches!(后续, Ok(Ok(()))));
            assert_eq!(宿主.历史读盘额度.available_permits(), 1);
            drop(宿主);
            std::fs::remove_dir_all(目录).unwrap();
        });
    }

    #[test]
    fn 超长结果保持有效编码且适合响应帧() {
        let 结果 = 压缩结果(
            json!({"turnId":"fixture","status":"completed","text":"\"\n界".repeat(1100)}),
        );
        assert_eq!(结果["truncated"], true);
        assert!(serde_json::to_vec(&结果).unwrap().len() < 4096);
    }

    #[tokio::test]
    async fn 分页索引仅发布持久终态且重启后无需锁定回执库() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 目录 = std::env::temp_dir().join(format!(
            "twinny-lan-result-index-{}",
            uuid::Uuid::from_bytes(随机)
        ));
        std::fs::create_dir(&目录).unwrap();
        let 宿主 = 运行宿主::打开(&目录, b"result-index").unwrap();
        let 任务 = 操作身份 {
            对端: [1; 32],
            会话: "session".into(),
            请求: "task".into(),
        };
        let 正文路径 = 宿主.文件.关联文件(&serde_json::to_vec(&任务).unwrap());
        let 索引路径 = 正文路径.with_extension(结果索引扩展名);
        let 正文 = format!("{}界", "a".repeat(分页字节));
        std::fs::write(正文路径, &正文).unwrap();
        assert!(matches!(
            宿主
                .预留(
                    &任务,
                    [1; 32],
                    请求类别::运行 { 队列可用: true },
                    true,
                    None
                )
                .await,
            Ok(None)
        ));
        assert_eq!(
            宿主.结果(任务.clone(), 0).await,
            QueryReply::ResultUnavailable
        );
        assert!(!索引路径.exists());
        宿主
            .更新(
                &任务,
                状态::Completed(json!({
                    "turnId": "turn", "status": "completed", "text": 正文,
                })),
            )
            .await
            .unwrap();
        let QueryReply::Completed(首页) = 宿主.结果(任务.clone(), 0).await else {
            panic!("完成结果需要返回首页");
        };
        assert_eq!(首页["output"]["nextOffset"], 分页字节);
        assert!(索引路径.is_file());
        drop(宿主);

        let 重启后 = 运行宿主::打开(&目录, b"result-index").unwrap();
        let (锁, _) = 重启后.文件.加锁读取::<回执>().unwrap();
        let 下一页 = timeout(
            Duration::from_secs(2),
            重启后.结果(任务.clone(), 分页字节 as u64),
        )
        .await;
        drop(锁);
        let Ok(QueryReply::Completed(下一页)) = 下一页 else {
            panic!("有持久索引的分页不应等待回执锁");
        };
        assert_eq!(下一页["output"]["text"], "界");
        assert!(下一页["output"]["nextOffset"].is_null());
        let 其他设备 = 操作身份 {
            对端: [2; 32],
            ..任务
        };
        assert_eq!(重启后.结果(其他设备, 0).await, QueryReply::AccessDenied);
        drop(重启后);
        std::fs::remove_dir_all(目录).unwrap();
    }

    #[test]
    fn 正文分页完整覆盖多字节内容并拒绝无效偏移() {
        let mut 随机 = [0; 16];
        getrandom::fill(&mut 随机).unwrap();
        let 路径 = std::env::temp_dir().join(format!(
            "twinny-lan-output-{}",
            uuid::Uuid::from_bytes(随机)
        ));
        let 原文 = format!("{}{}", "a".repeat(511), "界🙂\"\n".repeat(700));
        std::fs::write(&路径, &原文).unwrap();
        let 读取 = |偏移| 读取结果页(File::open(&路径).unwrap(), 原文.len() as u64, 偏移);
        assert_eq!(读取(512).unwrap_err().kind(), io::ErrorKind::InvalidInput);
        let mut 拼接 = String::new();
        let mut 偏移 = 0;
        loop {
            let 页 = 读取(偏移).unwrap();
            assert!(serde_json::to_vec(&页).unwrap().len() < 4096);
            拼接.push_str(页["text"].as_str().unwrap());
            match 页["nextOffset"].as_u64() {
                Some(下页) => 偏移 = 下页,
                None => break,
            }
        }
        assert_eq!(拼接, 原文);
        assert_eq!(读取(原文.len() as u64).unwrap()["text"], "");
        std::fs::remove_file(路径).unwrap();
    }
}
