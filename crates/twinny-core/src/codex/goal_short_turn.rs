use std::time::{Duration, Instant};

const 短轮次阈值: Duration = Duration::from_secs(60);
const 连续阈值: u8 = 3;

/// 只观察实际派发的轮次，不改变上游 Goal 状态或派发续跑。
#[derive(Default)]
pub struct 短轮次监测 {
    当前: Option<(String, Instant)>,
    连续: u8,
}

impl 短轮次监测 {
    pub fn 开始(&mut self, 轮次: &str, 时间: Instant) {
        if self.当前.as_ref().is_some_and(|(编号, _)| 编号 == 轮次) {
            return;
        }
        if self.当前.is_some() {
            self.连续 = 0;
        }
        self.当前 = Some((轮次.to_owned(), 时间));
    }

    /// 无法关联的事件不计数；返回 true 仅表示需要诊断，不代表发生故障。
    pub fn 完成(&mut self, 轮次: &str, 时间: Instant, 状态: &str) -> bool {
        let Some((编号, 开始)) = self.当前.as_ref() else { return false; };
        if 编号 != 轮次 { return false; }
        let 时长 = 时间.checked_duration_since(*开始);
        self.当前 = None;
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
            assert_eq!(监测.完成(轮次, 起点 + Duration::from_secs(3), "completed"), 索引 == 2);
            assert!(!监测.完成(轮次, 起点 + Duration::from_secs(4), "completed"));
        }
    }

    #[test]
    fn 中断长轮次和不匹配事件不会造成误报() {
        let mut 监测 = 短轮次监测::default();
        let 起点 = Instant::now();
        监测.开始("a", 起点);
        assert!(!监测.完成("wrong", 起点, "completed"));
        assert!(!监测.完成("a", 起点, "interrupted"));
        监测.开始("b", 起点);
        assert!(!监测.完成("b", 起点 + Duration::from_secs(60), "completed"));
        监测.开始("c", 起点);
        assert!(!监测.完成("c", 起点 + Duration::from_secs(1), "completed"));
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
}
