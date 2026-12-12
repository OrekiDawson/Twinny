use serde::Serialize;
use serde_json::Value;
use twinny_core::codex::执行摘要::{命令分类, 命令摘要};

pub(crate) const 单项输出上限: usize = 16 * 1024;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct 活动展示 {
    kind: &'static str,
    status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation: Option<&'static str>,
    label: Option<String>,
    output: Option<String>,
    exit_code: Option<i32>,
    files: Vec<文件改动>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    sources: Vec<搜索来源>,
    truncated: bool,
}

#[derive(Clone, Serialize)]
struct 文件改动 {
    path: String,
    diff: Option<String>,
}

#[derive(Clone, Serialize)]
struct 搜索来源 {
    url: String,
    title: String,
}

fn 文本(
    原文: Option<&str>, 限制: usize, 余量: &mut usize, 截断: &mut bool
) -> Option<String> {
    let 原文 = 原文.filter(|内容| !内容.is_empty())?;
    let 上限 = 限制.min(*余量);
    let 显示 = &原文[..原文.floor_char_boundary(上限.min(原文.len()))];
    *截断 |= 显示.len() < 原文.len();
    *余量 -= 显示.len();
    (!显示.is_empty()).then(|| 显示.to_owned())
}

impl 活动展示 {
    pub(crate) fn 从条目(
        条目: &Value,
        余量: &mut usize,
        实时完成: Option<bool>,
    ) -> Option<Self> {
        let kind = match 条目["type"].as_str()? {
            "commandExecution" => "command",
            "fileChange" => "files",
            "mcpToolCall" | "dynamicToolCall" => "tool",
            "webSearch" => match 条目.pointer("/action/type").and_then(Value::as_str) {
                Some("open_page" | "find_in_page") => "webPage",
                _ => "search",
            },
            _ => return None,
        };
        let status = match 条目["status"].as_str() {
            Some("inProgress") => "running",
            Some("completed") => "completed",
            Some("failed") => "failed",
            Some("declined") => "declined",
            _ if matches!(kind, "search" | "webPage") => match 实时完成 {
                Some(true) => "completed",
                Some(false) => "running",
                None if 条目["completedAtMs"].as_i64().is_some() => "completed",
                _ => "unknown",
            },
            _ => "unknown",
        };
        let mut 展示 = Self {
            kind,
            status,
            summary: None,
            operation: None,
            label: None,
            output: None,
            exit_code: None,
            files: Vec::new(),
            sources: Vec::new(),
            truncated: false,
        };
        match kind {
            "command" => {
                let 摘要 = 命令摘要(条目);
                展示.operation = 命令分类(条目, 摘要.as_deref());
                展示.summary = 文本(摘要.as_deref(), 128, 余量, &mut 展示.truncated);
                展示.label = 文本(条目["command"].as_str(), 4096, 余量, &mut 展示.truncated);
                展示.output = 文本(
                    条目["aggregatedOutput"].as_str(),
                    单项输出上限,
                    余量,
                    &mut 展示.truncated,
                );
                展示.exit_code = 条目["exitCode"]
                    .as_i64()
                    .and_then(|值| i32::try_from(值).ok());
            }
            "files" => {
                if let Some(改动) = 条目["changes"].as_array() {
                    展示.truncated = 改动.len() > 16;
                    for 文件 in 改动.iter().take(16) {
                        if let Some(path) =
                            文本(文件["path"].as_str(), 1024, 余量, &mut 展示.truncated)
                        {
                            let diff =
                                文本(文件["diff"].as_str(), 4096, 余量, &mut 展示.truncated);
                            展示.files.push(文件改动 { path, diff });
                        }
                    }
                }
            }
            "search" | "webPage" => {
                展示.label = 文本(条目["query"].as_str(), 1024, 余量, &mut 展示.truncated);
                if let Some(操作) = 条目.get("action").filter(|操作| {
                    matches!(操作["type"].as_str(), Some("open_page" | "find_in_page"))
                }) {
                    展示.加入来源(操作["url"].as_str(), None, 余量);
                }
                if let Some(结果) = 条目["results"].as_array() {
                    for 结果项 in 结果.iter().take(32) {
                        展示.加入来源(结果项["url"].as_str(), 结果项["title"].as_str(), 余量);
                    }
                    展示.truncated |= 结果.len() > 32;
                }
            }
            _ => {
                展示.label = 文本(条目["tool"].as_str(), 1024, 余量, &mut 展示.truncated);
                let 内容 = 条目
                    .pointer("/result/content")
                    .or_else(|| 条目.get("contentItems"));
                if let Some(内容) = 内容.and_then(Value::as_array) {
                    let mut 输出 = String::new();
                    for 项 in 内容 {
                        if !matches!(项["type"].as_str(), Some("text" | "inputText")) {
                            continue;
                        }
                        if !输出.is_empty() && *余量 > 0 && 输出.len() < 单项输出上限 {
                            输出.push('\n');
                            *余量 -= 1;
                        }
                        if let Some(片段) = 文本(
                            项["text"].as_str(),
                            单项输出上限 - 输出.len(),
                            余量,
                            &mut 展示.truncated,
                        ) {
                            输出.push_str(&片段);
                        }
                    }
                    展示.output = (!输出.is_empty()).then_some(输出);
                }
                if 展示.output.is_none() {
                    展示.output = 文本(
                        条目.pointer("/error/message").and_then(Value::as_str),
                        单项输出上限,
                        余量,
                        &mut 展示.truncated,
                    );
                }
            }
        }
        Some(展示)
    }

    fn 加入来源(&mut self, 地址: Option<&str>, 标题: Option<&str>, 余量: &mut usize) {
        let Some(地址) = 地址.filter(|地址| 地址.len() <= 2048) else {
            return;
        };
        let Ok(链接) = url::Url::parse(地址) else {
            return;
        };
        if !matches!(链接.scheme(), "http" | "https")
            || 链接.host().is_none()
            || !链接.username().is_empty()
            || 链接.password().is_some()
            || self.sources.iter().any(|来源| 来源.url == 链接.as_str())
        {
            return;
        }
        if self.sources.len() == 12 || 链接.as_str().len() > *余量 {
            self.truncated = true;
            return;
        }
        *余量 -= 链接.as_str().len();
        let title = 文本(标题, 192, 余量, &mut self.truncated)
            .unwrap_or_else(|| 链接.host_str().unwrap_or(地址).to_owned());
        self.sources.push(搜索来源 {
            url: 链接.into(),
            title,
        });
    }

    pub(crate) fn 轮次差异(差异: &str) -> Self {
        let mut 余量 = 单项输出上限;
        let mut truncated = false;
        let output = 文本(Some(差异), 单项输出上限, &mut 余量, &mut truncated);
        Self {
            kind: "diff",
            status: "unknown",
            summary: None,
            operation: None,
            label: None,
            output,
            exit_code: None,
            files: Vec::new(),
            sources: Vec::new(),
            truncated,
        }
    }
}
