import copy
import contextlib
import email.message
import hashlib
import http.client
import io
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import threading
import unittest
import urllib.error
import urllib.request
import zipfile
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch

from Provider验收 import main, 下载验收产物, 下载验收产物执行, 获取并校验候选验收, 查询验收元数据, 读取验收产物, 校验工作流来源, 校验候选验收, 校验产物摘要, 校验验收记录


class Provider验收测试(unittest.TestCase):
    def setUp(self):
        self.sha = "a" * 40
        self.记录 = {
            "candidate_sha": self.sha,
            "run_id": 12,
            "run_attempt": 1,
            "authorized_targets": ["first", "second"],
            "cross_provider": {
                "status": "passed",
                "directions": [
                    {"from": "first", "to": "second", "status": "passed"},
                    {"from": "second", "to": "first", "status": "passed"},
                ],
            },
        }

    def test_双向通过(self):
        self.assertEqual(校验验收记录(self.记录, self.sha), "passed")

    def test_双向通过不能同时声明缺少第二授权目标(self):
        self.记录["cross_provider"]["reason"] = "no_second_authorized_target"
        with self.assertRaisesRegex(ValueError, "与缺少第二授权目标矛盾"):
            校验验收记录(self.记录, self.sha)

    def test_命令行固定仓库并且不输出令牌(self):
        输出 = io.StringIO()
        with patch.dict(os.environ, {"GH_TOKEN": "test-token"}), \
                patch("发行渠道.GitHub接口") as 接口, \
                patch("Provider验收.获取并校验候选验收", return_value="passed") as 校验, \
                contextlib.redirect_stdout(输出):
            self.assertEqual(main(["12", self.sha]), 0)
        接口.assert_called_once_with("test-token")
        校验.assert_called_once_with(接口.return_value, "test-token", 12, self.sha, 1475715305)
        self.assertEqual(输出.getvalue(), "Provider 验收状态：passed\n")

    def test_命令行报告阻塞或未运行且退出失败(self):
        for 状态 in ("blocked", "not_run"):
            输出 = io.StringIO()
            with self.subTest(status=状态), patch.dict(os.environ, {"GH_TOKEN": "test-token"}), \
                    patch("发行渠道.GitHub接口"), \
                    patch("Provider验收.获取并校验候选验收", return_value=状态), \
                    contextlib.redirect_stdout(输出):
                self.assertEqual(main(["12", self.sha]), 1)
            self.assertEqual(输出.getvalue(), f"Provider 验收状态：{状态}\n")

    def test_命令行缺少令牌时拒绝(self):
        with patch.dict(os.environ, {}, clear=True), self.assertRaisesRegex(ValueError, "缺少 GitHub 令牌"):
            main(["12", self.sha])

    def test_拒绝控制字符令牌且不调用网络(self):
        for 令牌 in ("fixture-secret\nheader", "fixture-secret\r", "fixture-secret\x00", "fixture-secret "):
            with self.subTest(kind=repr(令牌[-1])):
                if "\x00" not in 令牌:
                    with patch.dict(os.environ, {"GH_TOKEN": 令牌}), patch("发行渠道.GitHub接口") as 接口:
                        with self.assertRaisesRegex(ValueError, "令牌格式无效") as 错误:
                            main(["12", self.sha])
                        self.assertNotIn("fixture-secret", str(错误.exception))
                        接口.assert_not_called()
                with patch("发行网络.执行网络操作") as 网络:
                    with self.assertRaisesRegex(ValueError, "令牌格式无效"):
                        下载验收产物(令牌, 12)
                    网络.assert_not_called()

    def test_日常可用发行必须在标签前执行验收校验(self):
        工作流 = (Path(__file__).resolve().parent.parent / ".github/workflows/release.yml").read_text(encoding="utf-8")
        菜单 = re.search(r"(?m)^        options: \[([^\]]+)\]$", 工作流)
        self.assertIsNotNone(菜单)
        self.assertNotIn("daily-alpha", [项.strip() for 项 in 菜单.group(1).split(",")])
        验收作业 = 工作流.split("\n  provider_acceptance:\n", 1)[1].split("\n  tag:\n", 1)[0]
        标签作业 = 工作流.split("\n  tag:\n", 1)[1].split("\n  github:\n", 1)[0]
        self.assertIn("actions: read", 验收作业)
        self.assertIn("contents: read", 验收作业)
        self.assertNotIn("contents: write", 验收作业)
        self.assertIn("if: needs.build.outputs.daily_use == 'true'", 验收作业)
        self.assertIn('PROVIDER_RUN_ID: ${{ inputs.provider_run_id }}', 验收作业)
        self.assertIn('RELEASE_SHA: ${{ github.sha }}', 验收作业)
        self.assertIn("scripts/Provider验收.py", 验收作业)
        self.assertIn("日常可用 Alpha 的生产验收门禁", 验收作业)
        self.assertIn("needs: [build, acceptance, provider_acceptance]", 标签作业)
        self.assertNotRegex(标签作业, r"(?m)^    if:")
        self.assertNotIn("actions: read", 标签作业)
        self.assertNotIn("scripts/Provider验收.py", 标签作业)
        self.assertIn("scripts/发行渠道.py tag", 标签作业)
        self.assertIn('echo "daily_use=false"', 工作流)

    def test_未接入生产验收时日常Alpha不得发布(self):
        bash = shutil.which("bash")
        if not bash:
            self.skipTest("工作流使用 bash，当前环境没有 bash")
        工作流 = (Path(__file__).resolve().parent.parent / ".github/workflows/release.yml").read_text(encoding="utf-8")
        步骤 = re.search(r"(?ms)^      - name: 日常可用 Alpha 的生产验收门禁\n(.*?)(?=^  tag:)", 工作流)
        self.assertIsNotNone(步骤)
        self.assertIn("if: needs.build.outputs.daily_use == 'true'", 步骤.group(1))
        脚本 = 步骤.group(1).split("        run: |\n", 1)[1]
        脚本 = "\n".join(行.removeprefix("          ") for 行 in 脚本.splitlines())
        结果 = subprocess.run([bash, "-c", 脚本], capture_output=True, text=True,
                            encoding="utf-8", errors="replace", timeout=10)
        self.assertNotEqual(结果.returncode, 0)
        self.assertIn("生产链路和 Windows 安装验收尚未接入", 结果.stdout)

    def test_实际门禁脚本拒绝无效运行编号(self):
        bash = shutil.which("bash")
        if not bash:
            self.skipTest("工作流使用 bash，当前环境没有 bash")
        工作流 = (Path(__file__).resolve().parent.parent / ".github/workflows/release.yml").read_text(encoding="utf-8")
        步骤 = re.search(r"(?ms)^      - name: 校验日常可用 Alpha 的 Provider 验收\n(.*?)(?=^      - name: )", 工作流)
        self.assertIsNotNone(步骤)
        脚本 = 步骤.group(1).split("        run: |\n", 1)[1]
        脚本 = "\n".join(行.removeprefix("          ") for 行 in 脚本.splitlines())
        for 编号 in ("", "0", "01", "12; echo injected", "12\n34"):
            环境 = {键: os.environ[键] for 键 in ("PATH", "SYSTEMROOT", "WINDIR", "TEMP", "TMP") if 键 in os.environ}
            环境.update(PROVIDER_RUN_ID=编号, RELEASE_SHA=self.sha, GH_TOKEN="isolated-test")
            with self.subTest(run_id=编号):
                结果 = subprocess.run([bash, "-c", 脚本], env=环境, capture_output=True, text=True,
                                    encoding="utf-8", errors="replace", timeout=10)
                self.assertNotEqual(结果.returncode, 0)
                self.assertIn("缺少有效的 Provider 验收运行编号", 结果.stdout)
                self.assertNotIn("injected", 结果.stdout)

    def test_发行类别脚本拒绝缺失或不一致的输出(self):
        bash = shutil.which("bash")
        if not bash:
            self.skipTest("工作流使用 bash，当前环境没有 bash")
        工作流 = (Path(__file__).resolve().parent.parent / ".github/workflows/release.yml").read_text(encoding="utf-8")
        步骤 = re.search(r"(?ms)^      - name: 验证发行类别\n(.*?)(?=^      - (?:name: |uses: ))", 工作流)
        self.assertIsNotNone(步骤)
        脚本 = 步骤.group(1).split("        run: |\n", 1)[1]
        脚本 = "\n".join(行.removeprefix("          ") for 行 in 脚本.splitlines())
        场景 = (("workflow_dispatch", "daily-alpha", "true", True),
              ("workflow_dispatch", "alpha", "false", True),
              ("workflow_dispatch", "rc", "false", True),
              ("workflow_dispatch", "stable", "false", True),
              ("push", "", "false", True),
              ("workflow_dispatch", "daily-alpha", "false", False),
              ("workflow_dispatch", "daily-alpha", "", False),
              ("workflow_dispatch", "alpha", "true", False),
              ("push", "", "", False), ("pull_request", "", "false", False))
        for 事件, 渠道, 日常, 应通过 in 场景:
            环境 = {键: os.environ[键] for 键 in ("PATH", "SYSTEMROOT", "WINDIR", "TEMP", "TMP") if 键 in os.environ}
            环境.update(GITHUB_EVENT_NAME=事件, RELEASE_CHANNEL=渠道, DAILY_USE=日常)
            with self.subTest(event=事件, channel=渠道, daily=日常):
                结果 = subprocess.run([bash, "-c", 脚本], env=环境, capture_output=True, text=True,
                                    encoding="utf-8", errors="replace", timeout=10)
                self.assertEqual(结果.returncode == 0, 应通过, 结果.stderr)

    def test_仅下载来源已验证的候选验收产物(self):
        缓冲 = io.BytesIO()
        with zipfile.ZipFile(缓冲, "w") as 归档:
            归档.writestr("provider-acceptance.json", json.dumps(self.记录))
        数据 = 缓冲.getvalue()
        运行 = {"id": 12, "run_attempt": 1, "workflow_id": 34, "repository": {"id": 56},
                "head_repository": {"id": 56}, "head_branch": "main", "head_sha": self.sha,
                "event": "workflow_dispatch", "status": "completed", "conclusion": "success"}
        产物 = {"id": 78, "name": "provider-acceptance", "expired": False, "size_in_bytes": len(数据),
                "digest": "sha256:" + hashlib.sha256(数据).hexdigest(),
                "workflow_run": {"id": 12, "head_sha": self.sha, "repository_id": 56,
                                 "head_repository_id": 56}}
        工作流 = {"id": 34, "path": ".github/workflows/provider-acceptance.yml", "state": "active"}

        class 接口:
            def 请求(self, 路径, 超时=30):
                if 路径 == "/actions/workflows/provider-acceptance.yml":
                    return 200, {}, copy.deepcopy(工作流)
                if 路径 == "/actions/artifacts/78":
                    return 200, {}, copy.deepcopy(产物)
                return (200, {}, copy.deepcopy(运行) if 路径 == "/actions/runs/12" else {"total_count": 1, "artifacts": [copy.deepcopy(产物)]})

        with patch("Provider验收.下载验收产物", return_value=数据) as 下载:
            self.assertEqual(获取并校验候选验收(接口(), "test-token", 12, self.sha, 56), "passed")
            self.assertEqual(下载.call_args.args[:2], ("test-token", 78))
            self.assertTrue(0 < 下载.call_args.args[2] <= 30)
            下载.reset_mock()
            with self.assertRaises(ValueError):
                获取并校验候选验收(接口(), "test-token", 12, "b" * 40, 56)
            下载.assert_not_called()
            运行["head_repository"]["id"] = 57
            with self.assertRaisesRegex(ValueError, "工作流来源不可信"):
                获取并校验候选验收(接口(), "test-token", 12, self.sha, 56)
            下载.assert_not_called()
            运行["head_repository"]["id"] = 56
            for 无效尝试 in (None, True, 0):
                运行["run_attempt"] = 无效尝试
                with self.subTest(attempt=无效尝试), self.assertRaises(ValueError):
                    获取并校验候选验收(接口(), "test-token", 12, self.sha, 56)
                下载.assert_not_called()
            运行["run_attempt"] = 1
            下载.side_effect = lambda *_: (运行.update({"run_attempt": 2}) or 数据)
            with self.assertRaisesRegex(ValueError, "运行已变化"):
                获取并校验候选验收(接口(), "test-token", 12, self.sha, 56)
            运行["run_attempt"] = 1
            下载.side_effect = None
            下载.reset_mock()
            下载.side_effect = lambda *_: (产物.update({"expired": True}) or 数据)
            with self.assertRaisesRegex(ValueError, "产物已变化或不可用"):
                获取并校验候选验收(接口(), "test-token", 12, self.sha, 56)
            产物["expired"] = False
            下载.side_effect = None
            下载.reset_mock()
            原摘要 = 产物["digest"]
            下载.side_effect = lambda *_: (产物.update({"digest": "sha256:" + "0" * 64}) or 数据)
            with self.assertRaisesRegex(ValueError, "产物已变化或不可用"):
                获取并校验候选验收(接口(), "test-token", 12, self.sha, 56)
            产物["digest"] = 原摘要
            下载.side_effect = None
            下载.reset_mock()

            class 复核期间重跑接口(接口):
                def 请求(self, 路径, 超时=30):
                    响应 = super().请求(路径, 超时=超时)
                    if 路径 == "/actions/artifacts/78":
                        运行.update(run_attempt=2, status="queued", conclusion=None)
                    return 响应

            with self.assertRaisesRegex(ValueError, "运行已变化"):
                获取并校验候选验收(复核期间重跑接口(), "test-token", 12, self.sha, 56)
            运行.update(run_attempt=1, status="completed", conclusion="success")
            下载.reset_mock()

            class 已删除接口(接口):
                def 请求(self, 路径, 超时=30):
                    if 路径 == "/actions/artifacts/78":
                        return 404, {}, None
                    return super().请求(路径, 超时=超时)

            with self.assertRaisesRegex(ValueError, "产物已变化或不可用"):
                获取并校验候选验收(已删除接口(), "test-token", 12, self.sha, 56)
            下载.reset_mock()
            下载.side_effect = lambda *_: (工作流.update({"id": 35}) or 数据)
            with self.assertRaisesRegex(ValueError, "工作流已变化"):
                获取并校验候选验收(接口(), "test-token", 12, self.sha, 56)
            工作流["id"] = 34
            下载.side_effect = None
            下载.reset_mock()

            class 停用接口(接口):
                def 请求(self, 路径, 超时=30):
                    return 200, {}, {"id": 34, "path": ".github/workflows/provider-acceptance.yml", "state": "disabled_manually"}

            with self.assertRaisesRegex(ValueError, "工作流缺失或不可用"):
                获取并校验候选验收(停用接口(), "test-token", 12, self.sha, 56)
            下载.assert_not_called()

    def test_总时限到期后不继续下载(self):
        class 接口:
            def __init__(self):
                self.路径 = []

            def 请求(self, 路径, 超时=30):
                self.路径.append(路径)
                if 路径 == "/actions/workflows/provider-acceptance.yml":
                    return 200, {}, {"id": 34, "path": ".github/workflows/provider-acceptance.yml", "state": "active"}
                return 200, {}, {"id": 12}

        客户端 = 接口()
        with patch("Provider验收.time.monotonic", side_effect=[100, 100, 100, 131]), \
                patch("Provider验收.下载验收产物") as 下载:
            with self.assertRaisesRegex(TimeoutError, "验收读取超时"):
                获取并校验候选验收(客户端, "test-token", 12, self.sha, 56)
        self.assertEqual(客户端.路径, ["/actions/workflows/provider-acceptance.yml", "/actions/runs/12"])
        下载.assert_not_called()

    def test_真实接口封装从隔离服务读取验收元数据(self):
        from 发行渠道 import GitHub接口
        缓冲 = io.BytesIO()
        with zipfile.ZipFile(缓冲, "w") as 归档:
            归档.writestr("provider-acceptance.json", json.dumps(self.记录))
        数据 = 缓冲.getvalue()
        运行 = {"id": 12, "run_attempt": 1, "workflow_id": 34, "repository": {"id": 56},
                "head_repository": {"id": 56}, "head_branch": "main", "head_sha": self.sha,
                "event": "workflow_dispatch", "status": "completed", "conclusion": "success"}
        产物 = {"id": 78, "name": "provider-acceptance", "expired": False, "size_in_bytes": len(数据),
                "digest": "sha256:" + hashlib.sha256(数据).hexdigest(),
                "workflow_run": {"id": 12, "head_sha": self.sha, "repository_id": 56,
                                 "head_repository_id": 56}}
        响应 = {
            "/actions/workflows/provider-acceptance.yml": {"id": 34, "path": ".github/workflows/provider-acceptance.yml", "state": "active"},
            "/actions/runs/12": 运行,
            "/actions/runs/12/artifacts?name=provider-acceptance&per_page=100": {"total_count": 1, "artifacts": [产物]},
            "/actions/artifacts/78": 产物,
        }
        请求 = []

        class 处理器(BaseHTTPRequestHandler):
            def log_message(self, *参数):
                pass

            def do_GET(self):
                请求.append((self.path, self.headers.get("Authorization")))
                if self.path not in 响应:
                    self.send_error(404)
                    return
                内容 = json.dumps(响应[self.path]).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Length", str(len(内容)))
                self.end_headers()
                self.wfile.write(内容)

        服务器 = ThreadingHTTPServer(("127.0.0.1", 0), 处理器)
        线程 = threading.Thread(target=服务器.serve_forever, daemon=True)
        线程.start()
        try:
            接口 = GitHub接口("isolated-test", 请求器=urllib.request.build_opener())
            接口._基址 = f"http://127.0.0.1:{服务器.server_port}"
            with patch("Provider验收.下载验收产物", return_value=数据):
                self.assertEqual(获取并校验候选验收(接口, "isolated-test", 12, self.sha, 56), "passed")
            self.assertEqual([路径 for 路径, _ in 请求], list(响应)[:3] + ["/actions/workflows/provider-acceptance.yml", "/actions/artifacts/78", "/actions/runs/12"])
            self.assertTrue(all(令牌 == "Bearer isolated-test" for _, 令牌 in 请求))
        finally:
            服务器.shutdown()
            服务器.server_close()
            线程.join()

    def test_下载产物不向存储端发送凭据(self):
        class 响应(io.BytesIO):
            headers = {"Content-Length": "3"}
            status = 200

        class 请求器:
            def __init__(self, 地址):
                self.地址 = 地址
                self.请求 = []

            def open(self, 请求, timeout):
                self.请求.append(请求)
                if len(self.请求) == 1:
                    头 = email.message.Message()
                    头["Location"] = self.地址
                    raise urllib.error.HTTPError(请求.full_url, 302, "redirect", 头, None)
                return 响应(b"zip")

        客户端 = 请求器("https://productionresultssa1.blob.core.windows.net/file?signature=test")
        self.assertEqual(下载验收产物执行("secret", 123, 5, 客户端), b"zip")
        self.assertEqual(客户端.请求[0].get_header("Authorization"), "Bearer secret")
        self.assertIsNone(客户端.请求[1].get_header("Authorization"))
        class 失败请求器:
            def open(self, 请求, timeout):
                raise urllib.error.URLError("fixture-sensitive-connection")

        with self.assertRaisesRegex(ValueError, "下载请求失败") as 错误:
            下载验收产物执行("secret", 123, 5, 失败请求器())
        self.assertNotIn("fixture-sensitive-connection", str(错误.exception))
        class 部分请求器(请求器):
            def open(self, 请求, timeout):
                结果 = super().open(请求, timeout)
                结果.status = 206
                return 结果

        with self.assertRaisesRegex(ValueError, "响应状态无效"):
            下载验收产物执行("secret", 123, 5, 部分请求器("https://productionresultssa1.blob.core.windows.net/file"))
        class 中断响应(响应):
            def read(self, size=-1):
                raise http.client.IncompleteRead(b"fixture-sensitive-response", 3)

        class 中断请求器(请求器):
            def open(self, 请求, timeout):
                结果 = super().open(请求, timeout)
                return 中断响应(结果.getvalue())

        with self.assertRaisesRegex(ValueError, "存储下载失败") as 错误:
            下载验收产物执行("secret", 123, 5, 中断请求器("https://productionresultssa1.blob.core.windows.net/file"))
        self.assertNotIn("fixture-sensitive-response", str(错误.exception))
        class 重复地址请求器:
            def open(self, 请求, timeout):
                头 = email.message.Message()
                头.add_header("Location", "https://productionresultssa1.blob.core.windows.net/one")
                头.add_header("Location", "https://productionresultssa1.blob.core.windows.net/two")
                raise urllib.error.HTTPError(请求.full_url, 302, "redirect", 头, None)

        with self.assertRaisesRegex(ValueError, "下载地址无效"):
            下载验收产物执行("secret", 123, 5, 重复地址请求器())
        for 地址 in ("http://productionresultssa1.blob.core.windows.net/file", "https://evil.example/file",
                   "https://example.blob.core.windows.net/file",
                   "https://productionresultssa1.blob.core.windows.net/file\n",
                   "https://productionresultssa1.blob.core.windows.net/fi\tle",
                   "https://productionresultssa1.blob.core.windows.net.evil.example/file",
                   "https://user@productionresultssa1.blob.core.windows.net/file"):
            with self.subTest(url=地址), self.assertRaises(ValueError):
                下载验收产物执行("secret", 123, 5, 请求器(地址))

    def test_读取并验证唯一验收产物元数据(self):
        运行 = {"id": 12, "run_attempt": 1, "workflow_id": 34, "repository": {"id": 56},
                "head_repository": {"id": 56}, "head_branch": "main", "head_sha": self.sha,
                "event": "workflow_dispatch", "status": "completed", "conclusion": "success"}
        产物 = {"id": 78, "name": "provider-acceptance", "expired": False, "size_in_bytes": 100,
                "workflow_run": {"id": 12, "head_sha": self.sha, "repository_id": 56,
                                 "head_repository_id": 56}}

        class 接口:
            def __init__(self, 列表):
                self.列表 = 列表
                self.路径 = []

            def 请求(self, 路径, 超时=30):
                self.路径.append(路径)
                return (200, {}, 运行 if 路径 == "/actions/runs/12" else self.列表)

        客户端 = 接口({"total_count": 1, "artifacts": [产物]})
        self.assertEqual(查询验收元数据(客户端, 12, self.sha, 56, 34), (运行, 产物))
        self.assertEqual(客户端.路径, ["/actions/runs/12", "/actions/runs/12/artifacts?name=provider-acceptance&per_page=100"])
        for 列表 in ({"total_count": 0, "artifacts": []},
                   {"total_count": 2, "artifacts": [产物, 产物]},
                   {"total_count": 101, "artifacts": [产物]}):
            with self.subTest(count=列表["total_count"]), self.assertRaises(ValueError):
                查询验收元数据(接口(列表), 12, self.sha, 56, 34)
        with self.assertRaises(ValueError):
            查询验收元数据(客户端, True, self.sha, 56, 34)

    def test_候选验收串联来源摘要和记录(self):
        缓冲 = io.BytesIO()
        with zipfile.ZipFile(缓冲, "w") as 归档:
            归档.writestr("provider-acceptance.json", json.dumps(self.记录))
        数据 = 缓冲.getvalue()
        运行 = {"id": 12, "run_attempt": 1, "workflow_id": 34, "repository": {"id": 56},
                "head_repository": {"id": 56}, "head_branch": "main", "head_sha": self.sha,
                "event": "workflow_dispatch", "status": "completed", "conclusion": "success"}
        产物 = {"name": "provider-acceptance", "expired": False, "size_in_bytes": len(数据),
                "digest": "sha256:" + hashlib.sha256(数据).hexdigest(),
                "workflow_run": {"id": 12, "head_sha": self.sha, "repository_id": 56,
                                 "head_repository_id": 56}}
        self.assertEqual(校验候选验收(运行, 产物, 数据, self.sha, 56, 34), "passed")
        with self.assertRaises(ValueError):
            校验候选验收(运行, 产物, 数据[:-1] + b"x", self.sha, 56, 34)
        with self.assertRaises(ValueError):
            校验候选验收({**运行, "conclusion": "failure"}, 产物, 数据, self.sha, 56, 34)
        with self.assertRaises(ValueError):
            校验候选验收(运行, 产物, 数据, "b" * 40, 56, 34)
        for 尝试 in (2, True, None):
            with self.subTest(attempt=尝试), self.assertRaises(ValueError):
                校验候选验收({**运行, "run_attempt": 尝试}, 产物, 数据, self.sha, 56, 34)
        for 编号 in (13, True, None):
            错误记录 = {**self.记录, "run_id": 编号}
            缓冲 = io.BytesIO()
            with zipfile.ZipFile(缓冲, "w") as 归档:
                归档.writestr("provider-acceptance.json", json.dumps(错误记录))
            错误数据 = 缓冲.getvalue()
            错误产物 = {**产物, "size_in_bytes": len(错误数据),
                    "digest": "sha256:" + hashlib.sha256(错误数据).hexdigest()}
            with self.subTest(run_id=编号), self.assertRaisesRegex(ValueError, "运行编号不匹配"):
                校验候选验收(运行, 错误产物, 错误数据, self.sha, 56, 34)

    def test_产物内容必须匹配可信摘要和大小(self):
        内容 = b"acceptance archive"
        元数据 = {"size_in_bytes": len(内容), "digest": "sha256:" + hashlib.sha256(内容).hexdigest()}
        self.assertIsNone(校验产物摘要(元数据, 内容))
        with self.assertRaisesRegex(ValueError, "摘要不匹配"):
            校验产物摘要(元数据, b"Acceptance archive")
        with self.assertRaisesRegex(ValueError, "大小不匹配"):
            校验产物摘要(元数据, 内容 + b"x")
        for 摘要 in (None, "sha256:" + "A" * 64, "md5:" + "a" * 32):
            错误元数据 = {**元数据, "digest": 摘要}
            with self.subTest(digest=摘要), self.assertRaisesRegex(ValueError, "摘要无效"):
                校验产物摘要(错误元数据, 内容)

    def test_验收产物只接受单个有界且无重复字段的记录(self):
        def 打包(条目):
            缓冲 = io.BytesIO()
            with zipfile.ZipFile(缓冲, "w") as 归档:
                for 名称, 正文 in 条目:
                    归档.writestr(名称, 正文)
            数据 = 缓冲.getvalue()
            return {"size_in_bytes": len(数据), "digest": "sha256:" + hashlib.sha256(数据).hexdigest()}, 数据

        元数据, 数据 = 打包([("provider-acceptance.json", '{"candidate_sha":"abc"}')])
        self.assertEqual(读取验收产物(元数据, 数据), {"candidate_sha": "abc"})
        for 条目 in (
            [("../provider-acceptance.json", "{}")],
            [("provider-acceptance.json", "{}"), ("extra", "{}")],
            [("provider-acceptance.json", '{"x":1,"x":2}')],
            [("provider-acceptance.json", '{"x":NaN}')],
            [("provider-acceptance.json", "x" * 32769)],
            [("provider-acceptance.json", "[]")],
        ):
            with self.subTest(entries=条目[0][0]), self.assertRaises(ValueError):
                读取验收产物(*打包(条目))
        元数据, 数据 = 打包([("provider-acceptance.json", '{"x":' + '[' * 2000 + '0' + ']' * 2000 + '}')])
        with patch("Provider验收.json.loads", side_effect=RecursionError), self.assertRaisesRegex(ValueError, "无法读取验收产物"):
            读取验收产物(元数据, 数据)

    def test_拒绝损坏或不支持的验收归档(self):
        缓冲 = io.BytesIO()
        with zipfile.ZipFile(缓冲, "w", compression=zipfile.ZIP_STORED) as 归档:
            归档.writestr("provider-acceptance.json", '{"candidate_sha":"abc"}')
        数据 = bytearray(缓冲.getvalue())
        偏移 = 30 + len("provider-acceptance.json")
        数据[偏移] ^= 1
        数据 = bytes(数据)
        元数据 = {"size_in_bytes": len(数据), "digest": "sha256:" + hashlib.sha256(数据).hexdigest()}
        with self.assertRaisesRegex(ValueError, "无法读取验收产物"):
            读取验收产物(元数据, 数据)

        缓冲 = io.BytesIO()
        with zipfile.ZipFile(缓冲, "w", compression=zipfile.ZIP_BZIP2) as 归档:
            归档.writestr("provider-acceptance.json", "{}")
        数据 = 缓冲.getvalue()
        元数据 = {"size_in_bytes": len(数据), "digest": "sha256:" + hashlib.sha256(数据).hexdigest()}
        with self.assertRaisesRegex(ValueError, "验收产物内容无效"):
            读取验收产物(元数据, 数据)

    def test_验证可信工作流和产物来源(self):
        运行 = {"id": 12, "run_attempt": 1, "workflow_id": 34, "repository": {"id": 56},
                "head_repository": {"id": 56}, "head_branch": "main", "head_sha": self.sha,
                "event": "workflow_dispatch", "status": "completed", "conclusion": "success"}
        产物 = {"name": "provider-acceptance", "expired": False, "size_in_bytes": 100,
                "workflow_run": {"id": 12, "head_sha": self.sha, "repository_id": 56,
                                 "head_repository_id": 56}}
        self.assertIsNone(校验工作流来源(运行, 产物, self.sha, 56, 34))
        for 字段, 值 in (("head_sha", "b" * 40), ("head_branch", "other"),
                        ("event", "pull_request"), ("conclusion", "failure"), ("workflow_id", 35)):
            错误运行 = copy.deepcopy(运行)
            错误运行[字段] = 值
            with self.subTest(field=字段), self.assertRaises(ValueError):
                校验工作流来源(错误运行, 产物, self.sha, 56, 34)
        for 字段, 值 in (("expired", True), ("size_in_bytes", 65537), ("name", "other")):
            错误产物 = copy.deepcopy(产物)
            错误产物[字段] = 值
            with self.subTest(field=字段), self.assertRaises(ValueError):
                校验工作流来源(运行, 错误产物, self.sha, 56, 34)
        错误产物 = copy.deepcopy(产物)
        错误产物["workflow_run"]["id"] = 13
        with self.assertRaises(ValueError):
            校验工作流来源(运行, 错误产物, self.sha, 56, 34)

    def test_来源编号不能使用布尔值冒充整数(self):
        运行 = {"id": 1, "run_attempt": 1, "workflow_id": 1, "repository": {"id": 1},
                "head_repository": {"id": 1}, "head_branch": "main", "head_sha": self.sha,
                "event": "workflow_dispatch", "status": "completed", "conclusion": "success"}
        产物 = {"name": "provider-acceptance", "expired": False, "size_in_bytes": 100,
                "workflow_run": {"id": 1, "head_sha": self.sha, "repository_id": 1,
                                 "head_repository_id": 1}}
        for 路径 in (("workflow_id",), ("repository", "id"), ("head_repository", "id")):
            错误运行 = copy.deepcopy(运行)
            位置 = 错误运行
            for 字段 in 路径[:-1]:
                位置 = 位置[字段]
            位置[路径[-1]] = True
            with self.subTest(path=路径), self.assertRaises(ValueError):
                校验工作流来源(错误运行, 产物, self.sha, 1, 1)
        for 字段 in ("id", "repository_id", "head_repository_id"):
            错误产物 = copy.deepcopy(产物)
            错误产物["workflow_run"][字段] = True
            with self.subTest(field=字段), self.assertRaises(ValueError):
                校验工作流来源(运行, 错误产物, self.sha, 1, 1)

    def test_缺少第二目标不计通过(self):
        self.记录["authorized_targets"] = ["first"]
        for 状态 in ("not_run", "blocked"):
            self.记录["cross_provider"] = {"status": 状态, "reason": "no_second_authorized_target"}
            with self.subTest(status=状态):
                self.assertEqual(校验验收记录(self.记录, self.sha), 状态)

    def test_没有授权目标时拒绝(self):
        self.记录["authorized_targets"] = []
        self.记录["cross_provider"] = {"status": "not_run", "reason": "no_second_authorized_target"}
        with self.assertRaisesRegex(ValueError, "授权目标数量"):
            校验验收记录(self.记录, self.sha)

    def test_缺少第二目标时拒绝矛盾的双向结果(self):
        self.记录["authorized_targets"] = ["first"]
        self.记录["cross_provider"] = {
            "status": "not_run", "reason": "no_second_authorized_target",
            "directions": [{"from": "first", "to": "second", "status": "passed"}],
        }
        with self.assertRaisesRegex(ValueError, "不得包含双向验收结果"):
            校验验收记录(self.记录, self.sha)
        self.记录["cross_provider"]["directions"] = []
        self.assertEqual(校验验收记录(self.记录, self.sha), "not_run")

    def test_拒绝提交不符及失败未运行(self):
        for status in ("failed", "not_run", "blocked"):
            记录 = copy.deepcopy(self.记录)
            记录["cross_provider"]["status"] = status
            with self.subTest(status=status), self.assertRaises(ValueError):
                校验验收记录(记录, self.sha)
        with self.assertRaises(ValueError):
            校验验收记录(self.记录, "b" * 40)

    def test_拒绝方向重复及伪造豁免(self):
        self.记录["cross_provider"]["directions"][1] = self.记录["cross_provider"]["directions"][0]
        with self.assertRaises(ValueError):
            校验验收记录(self.记录, self.sha)
        self.记录["authorized_targets"] = ["first"]
        self.记录["cross_provider"] = {"status": "passed", "reason": "no_second_authorized_target"}
        with self.assertRaises(ValueError):
            校验验收记录(self.记录, self.sha)


if __name__ == "__main__":
    unittest.main()
