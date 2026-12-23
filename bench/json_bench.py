import json
import sys
from dataclasses import asdict, dataclass

@dataclass
class User:
    id: int
    name: str
    email: str
    score: float
    tags: list
    active: bool

with open(sys.argv[1], encoding="utf-8") as f: text = f.read()
users = [User(**u) for u in json.loads(text)]
total = sum(u.score for u in users if u.active)
out = json.dumps([u.__dict__ for u in users], separators=(",", ":"), ensure_ascii=False)
print(len(users), sum(len(u.tags) for u in users), f"{total:.2f}")
print("true" if [User(**u) for u in json.loads(out)] == users else "false")
