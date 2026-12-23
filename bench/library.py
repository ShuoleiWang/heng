"""library.heng 的 Python 版本：做同样的事，输出同样的三列"""
import hashlib, json, random, re, time
from dataclasses import dataclass


@dataclass
class User:
    id: int
    name: str
    email: str
    score: float
    tags: list
    active: bool


def measure(name, f):
    best = 1e18
    for _ in range(5):
        t = time.perf_counter()
        check = f()
        best = min(best, (time.perf_counter() - t) * 1000)
    print(f"{name}\t{best:.2f}\t{check}")


users = open("users.json", encoding="utf-8").read()
text = open("words.txt", encoding="utf-8").read()
tree = json.loads(users)
typed = [User(**u) for u in tree]
raw = users.encode()

dumps = lambda x: json.dumps(x, ensure_ascii=False, separators=(",", ":"))
measure("JSON 解析", lambda: len(json.loads(users)))
measure("JSON 解析成结构体", lambda: len([User(**u) for u in json.loads(users)]))
measure("JSON 写出", lambda: len(dumps(tree).encode()))
measure("JSON 从结构体写出", lambda: len(dumps([u.__dict__ for u in typed]).encode()))


def find(name, pattern):
    r = re.compile(pattern)
    measure(f"正则 {pattern}", lambda: sum(1 for _ in r.finditer(users)))


find("字面量", "u99999@")
find("邮箱", r"\w+@\w+\.com")
find("数字", r"\d+\.\d+")
find("分组", r'"id":(\d+),"name":"(\w+)')

rng = random.Random(1)
numbers = [rng.randrange(1000000000) for _ in range(1000000)]
names = [f"名字{n}" for n in numbers]
measure("排序 100 万个整数", lambda: len(sorted(numbers)))
measure("排序 100 万个字符串", lambda: len(sorted(names)))


def table():
    m = {}
    for i, n in enumerate(numbers): m[n] = i
    return sum(1 for n in numbers if n in m)


measure("100 万个整数放进哈希表再查一遍", table)
measure("按空白切分文本", lambda: len(text.split()))
measure("按行遍历文本", lambda: sum(len(l) for l in text.splitlines()))
measure("替换字符串", lambda: len(text.replace("the", "THE")))
measure("格式化 100 万次", lambda: sum(len(f"{i}: {i * 2}") for i in range(1000000)))
measure("SHA-256", lambda: hashlib.sha256(raw).digest()[0])
