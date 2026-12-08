"""Validate provider acceptance records before a daily-use Alpha release."""

import re


def 校验验收记录(记录, 候选提交):
    if not isinstance(候选提交, str) or not re.fullmatch(r"[0-9a-f]{40}", 候选提交):
        raise ValueError("候选提交无效")
    if not isinstance(记录, dict) or 记录.get("candidate_sha") != 候选提交:
        raise ValueError("验收记录与候选提交不匹配")
    目标 = 记录.get("authorized_targets")
    if not isinstance(目标, list) or not all(isinstance(项, str) and 项.strip() == 项 and 项 for 项 in 目标):
        raise ValueError("授权目标无效")
    if len(目标) != len(set(目标)) or len(目标) not in (1, 2):
        raise ValueError("授权目标数量无效")
    双向 = 记录.get("cross_provider")
    if not isinstance(双向, dict):
        raise ValueError("缺少跨 Provider 验收记录")
    if len(目标) == 1:
        if 双向.get("status") not in ("not_run", "blocked") or 双向.get("reason") != "no_second_authorized_target":
            raise ValueError("缺少第二授权目标时必须明确记录未运行或阻塞")
        return 双向["status"]
    if 双向.get("status") != "passed":
        raise ValueError("双向验收未通过")
    方向 = 双向.get("directions")
    if not isinstance(方向, list) or len(方向) != 2:
        raise ValueError("双向验收记录不完整")
    预期 = {(目标[0], 目标[1]), (目标[1], 目标[0])}
    实际 = set()
    for 项 in 方向:
        if not isinstance(项, dict) or 项.get("status") != "passed":
            raise ValueError("双向验收未通过")
        来源, 目的 = 项.get("from"), 项.get("to")
        if not isinstance(来源, str) or not isinstance(目的, str):
            raise ValueError("验收方向无效")
        实际.add((来源, 目的))
    if 实际 != 预期:
        raise ValueError("验收方向不完整或不匹配")
    return "passed"
