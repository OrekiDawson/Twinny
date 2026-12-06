use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

const 短轮次阈值: Duration = Duration::from_secs(15 * 60);
const 连续阈值: u8 = 3;
const 记录上限: usize = 10;
const 轮次标识上限: usize = 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct 轮次证据 {
    pub 时长: Duration,
    pub 状态: String,
}

/// 只观察实际派发的轮次，不改变上游 Goal 状态或派发续跑。
#[derive(Default)]
pub struct 短轮次监测 {
    当前: Option<(String, Instant)>,
    连续: u8,
    最近: VecDeque<轮次证据>,
    已结束: VecDeque<String>,
}

impl 短轮次监测 {
    pub fn 开始(&mut self, 轮次: &str, 时间: Instant) {
        if 轮次.is_empty() || 轮次.len() > 轮次标识上限 {
            self.当前 = None;
            self.连续 = 0;
            return;
        }
        if self.已结束.iter().any(|编号| 编号 == 轮次)
            || self.当前.as_ref().is_some_and(|(编号, _)| 编号 == 轮次)
        {
            return;
        }
        if let Some((编号, _)) = self.当前.take() {
            self.记录结束(编号);
            self.连续 = 0;
        }
        self.当前 = Some((轮次.to_owned(), 时间));
    }

    /// 无法关联的事件不计数；返回 true 仅表示需要诊断，不代表发生故障。
    pub fn 完成(&mut self, 轮次: &str, 时间: Instant, 状态: &str) -> bool {
        let Some((编号, 开始)) = self.当前.as_ref() else {
            return false;
        };
        if 编号 != 轮次 {
            return false;
        }
        let 时长 = 时间.checked_duration_since(*开始);
        self.当前 = None;
        self.记录结束(轮次.to_owned());
        if let Some(时长) = 时长 {
            if self.最近.len() == 记录上限 {
                self.最近.pop_front();
            }
            self.最近.push_back(轮次证据 {
                时长,
                状态: match 状态 {
                    "completed" | "failed" | "interrupted" => 状态,
                    _ => "unknown",
                }
                .to_owned(),
            });
        }
        if 状态 != "completed" || 时长.is_none_or(|值| 值 >= 短轮次阈值) {
            self.连续 = 0;
            return false;
        }
        self.连续 = self.连续.saturating_add(1);
        if self.连续 >= 连续阈值 {
            self.连续 = 0;
            return true;
        }
        false
    }

    pub fn 最近轮次(&self) -> &VecDeque<轮次证据> {
        &self.最近
    }

    fn 记录结束(&mut self, 轮次: String) {
        if self.已结束.len() == 记录上限 {
            self.已结束.pop_front();
        }
        self.已结束.push_back(轮次);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 连续短轮次仅提示诊断且重复事件不计数() {
        let mut 监测 = 短轮次监测::default();
        let 起点 = Instant::now();
        for (索引, 轮次) in ["a", "b", "c"].iter().enumerate() {
            监测.开始(轮次, 起点);
            监测.开始(轮次, 起点 + Duration::from_secs(2));
            assert_eq!(
                监测.完成(轮次, 起点 + Duration::from_secs(3), "completed"),
                索引 == 2
            );
            assert!(!监测.完成(轮次, 起点 + Duration::from_secs(4), "completed"));
        }
    }

    #[test]
    fn 已完成轮次的迟到开始和完成不能重复计数或替换当前轮次() {
        let mut 监测 = 短轮次监测::default();
        let 时间 = Instant::now();
        监测.开始("a", 时间);
        assert!(!监测.完成("a", 时间, "completed"));
        监测.开始("b", 时间);
        监测.开始("a", 时间);
        assert!(!监测.完成("a", 时间, "completed"));
        assert!(!监测.完成("b", 时间, "completed"));
        监测.开始("a", 时间);
        assert!(!监测.完成("a", 时间, "completed"));
        监测.开始("c", 时间);
        assert!(监测.完成("c", 时间, "completed"));
        assert_eq!(监测.最近轮次().len(), 3);
    }

    #[test]
    fn 无效标识与未知状态不会无限扩大诊断缓存() {
        let mut 监测 = 短轮次监测::default();
        let 时间 = Instant::now();
        监测.开始("a", 时间);
        assert!(!监测.完成("a", 时间, "completed"));
        let 超长 = "x".repeat(轮次标识上限 + 1);
        监测.开始(&超长, 时间);
        assert!(!监测.完成(&超长, 时间, "completed"));
        监测.开始("b", 时间);
        assert!(!监测.完成("b", 时间, &超长));
        assert_eq!(监测.最近轮次().back().unwrap().状态, "unknown");
        监测.开始("c", 时间);
        assert!(!监测.完成("c", 时间, "completed"));
    }

    #[test]
    fn 中断长轮次和不匹配事件不会造成误报() {
        let mut 监测 = 短轮次监测::default();
        let 起点 = Instant::now();
        监测.开始("a", 起点);
        assert!(!监测.完成("wrong", 起点, "completed"));
        assert!(!监测.完成("a", 起点, "interrupted"));
        监测.开始("b", 起点);
        assert!(!监测.完成("b", 起点 + Duration::from_secs(15 * 60), "completed"));
        监测.开始("c", 起点);
        assert!(!监测.完成("c", 起点 + Duration::from_secs(1), "completed"));
    }

    #[test]
    fn 连续不足十五分钟的轮次产生诊断但边界轮次重置计数() {
        let mut 监测 = 短轮次监测::default();
        let 时间 = Instant::now();
        for (索引, 秒数) in [120, 300, 899].into_iter().enumerate() {
            let 轮次 = 索引.to_string();
            监测.开始(&轮次, 时间);
            assert_eq!(
                监测.完成(&轮次, 时间 + Duration::from_secs(秒数), "completed"),
                索引 == 2
            );
        }
        监测.开始("long", 时间);
        assert!(!监测.完成("long", 时间 + Duration::from_secs(900), "completed"));
        监测.开始("next", 时间);
        assert!(!监测.完成("next", 时间 + Duration::from_secs(899), "completed"));
    }

    #[test]
    fn 重叠轮次不继承先前连续计数() {
        let mut 监测 = 短轮次监测::default();
        let 时间 = Instant::now();
        监测.开始("a", 时间);
        assert!(!监测.完成("a", 时间, "completed"));
        监测.开始("b", 时间);
        监测.开始("c", 时间);
        assert!(!监测.完成("b", 时间, "completed"));
        assert!(!监测.完成("c", 时间, "completed"));
        监测.开始("d", 时间);
        assert!(!监测.完成("d", 时间, "completed"));
        监测.开始("e", 时间);
        assert!(监测.完成("e", 时间, "completed"));
    }

    #[test]
    fn 诊断证据保留最近十个已关联轮次() {
        let mut 监测 = 短轮次监测::default();
        let 时间 = Instant::now();
        for 索引 in 0..12 {
            let 轮次 = 索引.to_string();
            监测.开始(&轮次, 时间);
            监测.完成(&轮次, 时间 + Duration::from_secs(索引), "completed");
        }
        assert_eq!(监测.最近轮次().len(), 10);
        assert_eq!(
            监测.最近轮次().front().unwrap().时长,
            Duration::from_secs(2)
        );
        assert_eq!(
            监测.最近轮次().back().unwrap().时长,
            Duration::from_secs(11)
        );
    }
}
