//! WIP：管理恢复操作通过唯一连接发送时的本地写入终结等待。
//! 证明只涉及本地写入，已发请求的远端结果仍可能未知。
//! 屏障不可确认时持有租约直至运行时关闭；运行时关闭本身仍是未解决的边界。

use std::{future::Future, sync::Arc};
use tokio::sync::oneshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum 本地写入终结 {
    未发送,
    完整帧,
    /// 调用方须先确认已派发写入结束及写侧已关闭；不表示帧成功。
    写侧已关闭,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct 终结未知;

/// 消费者取消或屏障失败不会使后台守卫提前释放锁。
/// 传入的屏障必须来自唯一连接，只有确证结果才能返回 Ok；
/// 不能把响应、单独的 flush 成功或屏障接收端关闭解释为写入终结。
/// 失权时调用方必须另行立即封存控制器，本函数不会封存或取消请求。
pub fn 保有租约直到发送终结<L, F>(
    运行锁: Arc<L>,
    恢复锁: Arc<L>,
    屏障: F,
) -> oneshot::Receiver<Result<本地写入终结, 终结未知>>
where
    L: Send + Sync + ?Sized + 'static,
    F: Future<Output = Result<本地写入终结, 终结未知>> + Send + 'static,
{
    let (发送, 接收) = oneshot::channel();
    tokio::spawn(async move {
        // 内层任务异常不能作为证明；外层仍持有两把租约。
        let 结果 = tokio::spawn(屏障).await.unwrap_or(Err(终结未知));
        let 未知 = 结果.is_err();
        let _ = 发送.send(结果);
        if 未知 {
            std::future::pending::<()>().await;
        }
        drop((运行锁, 恢复锁));
    });
    接收
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    struct 租约(Arc<AtomicUsize>);
    impl Drop for 租约 {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[tokio::test]
    async fn 取消等待也要等真实证明后释放两锁() {
        for 证明 in [
            本地写入终结::未发送,
            本地写入终结::完整帧,
            本地写入终结::写侧已关闭,
        ] {
            let 释放 = Arc::new(AtomicUsize::new(0));
            let (发送, 接收) = oneshot::channel();
            let 等待 = 保有租约直到发送终结(
                Arc::new(租约(释放.clone())),
                Arc::new(租约(释放.clone())),
                async move { 接收.await.map_err(|_| 终结未知) },
            );
            drop(等待);
            tokio::task::yield_now().await;
            assert_eq!(释放.load(Ordering::SeqCst), 0);
            发送.send(证明).unwrap();
            tokio::time::timeout(Duration::from_secs(2), async {
                while 释放.load(Ordering::SeqCst) != 2 {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn 未知与屏障任务异常不能释放租约() {
        for 异常 in [false, true] {
            let 释放 = Arc::new(AtomicUsize::new(0));
            let 等待 = 保有租约直到发送终结(
                Arc::new(租约(释放.clone())),
                Arc::new(租约(释放.clone())),
                async move {
                    if 异常 {
                        panic!("fixture barrier failure");
                    }
                    Err(终结未知)
                },
            );
            assert_eq!(等待.await.unwrap(), Err(终结未知));
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            assert_eq!(释放.load(Ordering::SeqCst), 0);
        }
    }
}
