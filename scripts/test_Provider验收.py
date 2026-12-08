import copy
import unittest

from Provider验收 import 校验验收记录


class Provider验收测试(unittest.TestCase):
    def setUp(self):
        self.sha = "a" * 40
        self.记录 = {
            "candidate_sha": self.sha,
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
