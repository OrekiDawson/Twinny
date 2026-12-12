use serde_json::Value;

pub fn 命令分类(条目: &Value, 摘要: Option<&str>) -> Option<&'static str> {
    let 动作 = 条目["commandActions"].as_array()?.first()?;
    match 动作["type"].as_str()? {
        "read" => Some("read"),
        "search" => Some("searchCode"),
        "listFiles" => Some("listFiles"),
        "unknown" if matches!(摘要, Some("cargo test" | "npm test" | "pnpm test")) => {
            Some("test")
        }
        _ => None,
    }
}

pub fn 命令摘要(条目: &Value) -> Option<String> {
    let 动作 = 条目["commandActions"]
        .as_array()
        .and_then(|动作| 动作.first());
    if let Some(名称) = 动作
        .and_then(|动作| 动作["name"].as_str())
        .filter(|名称| 名称.len() <= 512)
    {
        let 名称 = 名称.rsplit(['/', '\\']).next()?.trim();
        if !名称.is_empty() {
            return Some(名称.to_owned());
        }
    }
    let 命令 = 动作
        .and_then(|动作| 动作["command"].as_str())
        .or_else(|| 条目["command"].as_str())?;
    let 命令 = &命令[..命令.floor_char_boundary(命令.len().min(512))];
    let 小写 = 命令.to_ascii_lowercase();
    let 主体 = if let Some((位置, 参数)) = [" -command ", " -c ", " /c "]
        .into_iter()
        .filter_map(|参数| 小写.find(参数).map(|位置| (位置, 参数)))
        .min_by_key(|(位置, _)| *位置)
    {
        &命令[位置 + 参数.len()..]
    } else {
        命令
    };
    let mut 字段 = 主体
        .trim_start_matches([' ', '\t', '"', '\'', '&'])
        .split_whitespace();
    let 首段 = 字段
        .next()?
        .rsplit(['/', '\\'])
        .next()?
        .trim_matches(['"', '\'', ';']);
    if 首段.is_empty()
        || 首段.len() > 64
        || !首段
            .chars()
            .all(|字| 字.is_alphanumeric() || matches!(字, '.' | '-' | '_'))
    {
        return None;
    }
    let 子命令 = 字段
        .next()
        .map(|值| 值.trim_matches(['"', '\'', ';']))
        .filter(|值| {
            matches!(
                (首段, *值),
                (
                    "git",
                    "status" | "diff" | "log" | "show" | "branch" | "rev-parse"
                ) | ("cargo" | "pnpm" | "npm", "build" | "check" | "test" | "run")
            )
        });
    Some(子命令.map_or_else(|| 首段.to_owned(), |参数| format!("{首段} {参数}")))
}
