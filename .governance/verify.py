"""仅验证已提交快照完整性，不证明规则时效。"""
import hashlib
import json
import re
from pathlib import Path

治理目录 = Path(__file__).resolve().parent
版本锁 = json.loads((治理目录 / 'rules.lock.json').read_text(encoding='utf-8'))
预期摘要 = 版本锁.get('sha256')
if not isinstance(预期摘要, str) or not re.fullmatch(r'[0-9a-f]{64}', 预期摘要):
    raise SystemExit('FAIL: 锁定记录中的快照哈希无效')
快照 = (治理目录 / 'user-rules.md').read_bytes()
实际摘要 = hashlib.sha256(快照).hexdigest()
if 实际摘要 != 预期摘要:
    raise SystemExit(f'FAIL: 快照哈希不匹配（预期 {预期摘要}，实际 {实际摘要}）')
# 生成格式为一级标题、单行版本元数据和二级正文标题。忽略空行。
非空行 = (行 for 行 in 快照.decode('utf-8').splitlines() if 行.strip())
主标题 = next(非空行, '')
元数据行 = next(非空行, '')
首节标题 = next(非空行, '')
if (not re.fullmatch(r' {0,3}#[ \t]+\S.*', 主标题)
        or not re.fullmatch(r' {0,3}##[ \t]+\S.*', 首节标题)):
    raise SystemExit('FAIL: 快照须在主标题与正文之间仅包含一行版本元数据')
版本声明 = re.fullmatch(r'版本：[ \t]*([^。\s]+)(?:。.*)?[ \t]*', 元数据行)
if 版本声明 is None or 版本声明.group(1) != 版本锁.get('version'):
    raise SystemExit('FAIL: 快照声明的版本与版本锁不一致')
print(f'PASS: 快照 {版本声明.group(1)} 完整性校验通过，实际哈希 {实际摘要}')
print('规则时效须由授权维护者独立核验并绑定已审核摘要。')
