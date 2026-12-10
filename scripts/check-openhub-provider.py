"""核对 Twinny 目录与 OpenHub 的固定来源提交。"""

import argparse
import json
import os
import subprocess
from pathlib import Path


COMMON_FIELDS = (
    ("id", "id"),
    ("displayName", "name"),
    ("category", "category"),
    ("website", "website"),
    ("guide", "guide"),
    ("apiBaseUrl", "apiBaseUrl"),
    ("codexBaseUrl", "codexBaseUrl"),
)
AUTHENTICATION = {"bearer_api_key": "apiKey"}
MAX_SOURCE_BYTES = 1024 * 1024
EVIDENCE_FIELDS = (
    ("openai_responses", "externalVerification", "official_codex_0.174.0", "endpoints", "openaiResponses", "verified"),
    ("openai_chat_completions", "externalVerification", "text_response_with_twinny_test_key", "endpoints", "openaiChatCompletions", "verified"),
    ("openai_models", "externalVerification", "authorized_twinny_test", "endpoints", "openaiModels", "verified"),
    ("anthropic_messages", "externalVerification", "http_403_with_twinny_test_key", "endpoints", "anthropicMessages", "forbiddenWithTestKey"),
    ("gemini_native_models", "externalVerification", "http_400_with_twinny_test_key", "endpoints", "geminiModels", "notAvailableWithTestKey"),
    ("streaming", "status", "externally_verified", "features", "streaming", "verified"),
    ("tool_calls", "externalVerification", "responses_function_call_only", "features", "tools", "functionCallVerified"),
    ("reasoning_effort", "externalVerification", "responses_low_only", "features", "reasoningEffort", "lowParameterAccepted"),
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("openhub", type=Path)
    parser.add_argument("commit", help="OpenHub 来源提交 SHA")
    parser.add_argument("provider", help="供应商 ID，例如 kimiarena")
    args = parser.parse_args()
    if len(args.commit) != 40 or any(c not in "0123456789abcdef" for c in args.commit):
        parser.error("请输入完整的 40 位 Git 提交 SHA")
    if not args.provider or not all(c.isascii() and (c.isalnum() or c == "-") for c in args.provider):
        parser.error("供应商 ID 只能包含 ASCII 字母、数字和连字符")

    来源对象 = f"{args.commit}:docs/provider-catalog/{args.provider}.json"
    try:
        catalog = Path(__file__).resolve().parents[1] / "configs/providers/catalog.json"
        directory = json.loads(catalog.read_text(encoding="utf-8"))
        current = next(item for item in directory["providers"]
                       if item["id"] == args.provider)
        if directory["schemaVersion"] != 1:
            parser.exit(1, "目录版本不受支持\n")
        if current["openHubSourceCommit"] != args.commit:
            parser.exit(1, f"{args.provider} 的 openHubSourceCommit 与核对提交不符\n")
        git = ["git", "--no-replace-objects", "-C", str(args.openhub), "cat-file"]
        子进程环境 = {**os.environ, "GIT_NO_LAZY_FETCH": "1", "GIT_ALLOW_PROTOCOL": ""}
        if subprocess.check_output([*git, "-t", args.commit], env=子进程环境).strip() != b"commit":
            parser.exit(1, "OpenHub 来源必须是提交对象\n")
        size = int(subprocess.check_output([*git, "-s", 来源对象], env=子进程环境))
        if size <= 0 or size > MAX_SOURCE_BYTES:
            parser.exit(1, "OpenHub 目录大小不在核验范围内\n")
        上游条目 = json.loads(subprocess.check_output([*git, "blob", 来源对象], env=子进程环境, encoding="utf-8"))
        if 上游条目["schemaVersion"] != 1:
            parser.exit(1, "上游目录版本不受支持\n")
        fields = [twinny for origin, twinny in COMMON_FIELDS if 上游条目[origin] != current[twinny]]
        if AUTHENTICATION[上游条目["authentication"]] != current["authentication"]:
            fields.append("authentication")
        上游证据 = 上游条目.get("evidence", {})
        unverifiable = []
        for evidence, field, value, group, capability, expected in EVIDENCE_FIELDS:
            if 上游证据.get(evidence, {}).get(field) != value:
                unverifiable.append(f"{evidence}.{field}")
            elif current[group].get(capability) != expected:
                fields.append(f"{group}.{capability}")
    except subprocess.CalledProcessError:
        parser.exit(1, f"无法读取本地 OpenHub Git 对象 {来源对象}。请核对仓库与本地对象。\n")
    except (OSError, ValueError, KeyError, TypeError, AttributeError, StopIteration) as failure:
        parser.exit(1, f"无法读取或核对目录：{failure}\n")
    if unverifiable:
        parser.exit(1, f"{args.provider} 上游协议证据无法核验：{', '.join(unverifiable)}\n")
    if fields:
        parser.exit(1, f"{args.provider} 元数据需要同步：{', '.join(fields)}\n")
    print(f"{args.provider} 与 OpenHub {args.commit} 的共享元数据一致")


if __name__ == "__main__":
    main()
