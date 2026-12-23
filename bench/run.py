#!/usr/bin/env python3
"""性能对比：编译每个程序的衡 / C++ / Rust / Python 版本，核对输出一致，再逐个计时。

    python3 bench/run.py [名字…] [--repeat 5] [--markdown]
    python3 bench/run.py --library        标准库的常用操作与 Python 比较

各语言的版本交替运行，取多次里最快的一次；期间不要做别的事。虚拟机上抖动可达两成，正式数据请用 --repeat 20。
Python 用较小的规模，倍数以衡在同一规模下的时间为准。
"""
import os, random, re, subprocess, sys, tempfile, time
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT = HERE.parent / "target" / "bench"
HENG = os.environ.get("HENG", str(HERE.parent / "target" / "release" / "heng"))
# 名字: (规模, Python 的规模, 说明)
TASKS = {
    "nbody": ("5000000", "200000", "浮点、结构体字段"),
    "spectral": ("2000", "250", "嵌套循环、整数除法"),
    "fannkuch": ("10", "8", "小数组下标"),
    "sieve": ("50000000", "5000000", "大数组跳跃写入"),
    "matmul": ("700", "150", "可向量化的内循环"),
    "trees": ("18", "14", "大量小对象分配与释放"),
    "sort": ("4000000", "1000000", "整数与结构体排序"),
    "words": ("words.txt", "words.txt", "字符串切分、哈希表"),
    "json_bench": ("users.json", "users.json", "JSON 解析与生成"),
}
BUILD = {
    "heng": lambda s, o: [HENG, "build", "--release", "-q", s, "-o", o],
    "cpp": lambda s, o: ["clang++", "-O2", "-std=c++20", s, "-o", o],
    "rs": lambda s, o: ["rustc", "-O", "-Cstrip=debuginfo", "--edition", "2021", "-Awarnings", s, "-o", o],
    "rs+": lambda s, o: ["rustc", "-O", "-Cstrip=debuginfo", "-Coverflow-checks=on", "--edition", "2021", "-Awarnings", s, "-o", o],
}
SHOWN = {"heng": "衡", "cpp": "C++", "rs": "Rust", "rs+": "Rust 开溢出检查", "py": "Python"}

def data():
    """确定性的输入文件"""
    r = random.Random(7)
    f = OUT / "words.txt"
    if not f.exists():
        letters = "abcdefghijklmnopqrstuvwxyz"
        vocab = ["".join(r.choices(letters, k=r.randint(2, 10))) for _ in range(60000)]
        weights = [1 / (i + 5) for i in range(len(vocab))]
        with open(f, "w") as w:
            for _ in range(300000): w.write(" ".join(r.choices(vocab, weights, k=12)) + "\n")
    f = OUT / "users.json"
    if not f.exists():
        import json
        users = [{"id": i, "name": f"用户{i}", "email": f"u{i}@example.com", "score": round(r.random() * 100, 3), "tags": [f"t{r.randint(0, 99)}" for _ in range(r.randint(0, 6))], "active": r.random() < 0.7} for i in range(200000)]
        f.write_text(json.dumps(users, ensure_ascii=False, separators=(",", ":")), encoding="utf-8")

# 由一个很小的程序启动被测程序并计时：Linux 的内存峰值会从启动它的进程继承，直接用 Python 启动，读数至少是 Python 自己的大小
LAUNCH = r"""
#include <stdio.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
int main(int n, char **a) {
    struct timespec s, e; struct rusage u; int st;
    clock_gettime(CLOCK_MONOTONIC, &s);
    pid_t p = fork();
    if (p == 0) { execvp(a[1], a + 1); _exit(127); }
    wait4(p, &st, 0, &u);
    clock_gettime(CLOCK_MONOTONIC, &e);
    fprintf(stderr, "%.6f %ld", (e.tv_sec - s.tv_sec) + (e.tv_nsec - s.tv_nsec) / 1e9, u.ru_maxrss);
    return WIFEXITED(st) ? WEXITSTATUS(st) : 128 + WTERMSIG(st);
}
"""

def once(cmd):
    """墙上时间（秒）、内存峰值（MB）、输出"""
    p = subprocess.run([OUT / "launch", *cmd], capture_output=True, cwd=OUT)
    if p.returncode: sys.exit(f"{cmd} 退出码 {p.returncode}：{p.stderr.decode()}")
    t, kb = p.stderr.split()[-2:]
    return float(t), int(kb) / 1024, p.stdout

def best(cmds, n):
    """交替运行 n 轮：机器忙闲的变化对各个版本的影响相同"""
    runs = {k: [] for k in cmds}
    for _ in range(n):
        for k, c in cmds.items(): runs[k].append(once(c))
    return {k: (min(r[0] for r in v), max(r[1] for r in v), v[0][2]) for k, v in runs.items()}

def main():
    args = sys.argv[1:]
    if "--help" in args or "-h" in args: return print(__doc__)
    md = "--markdown" in args
    repeat = int(args[args.index("--repeat") + 1]) if "--repeat" in args else 5
    names = [a for a in args if a in TASKS] or list(TASKS)
    OUT.mkdir(parents=True, exist_ok=True)
    data()
    subprocess.run(["clang", "-O2", "-x", "c", "-", "-o", OUT / "launch"], input=LAUNCH.encode(), check=True)
    if "--library" in args: return library(repeat if "--repeat" in args else 3)
    # 用全新的缓存，编译时间才真实；先编译一次最小的程序，把只需编译一次的运行时排除在外
    with tempfile.TemporaryDirectory(dir=OUT) as cache:
        env = {**os.environ, "HENG_CACHE": cache}
        subprocess.run([HENG, "build", "--release", "-q", HERE.parent / "examples" / "01_hello.heng", "-o", OUT / "hello"], check=True, env=env, stdout=subprocess.DEVNULL)
        rows, builds = measure(names, repeat, env)
    if md: tables(rows, builds)

def measure(names, repeat, env):
    rows, builds = [], []
    for name in names:
        size, small, what = TASKS[name]
        exe, spent = {}, {}
        for k, f in BUILD.items():
            src = HERE / f"{name}.{k.rstrip('+')}"
            if not src.exists(): continue
            exe[k] = str(OUT / f"{name}-{k}")
            if os.path.exists(exe[k]): os.remove(exe[k])
            t = time.perf_counter()
            subprocess.run(f(str(src), exe[k]), check=True, env=env, stdout=subprocess.DEVNULL)
            spent[k] = time.perf_counter() - t
        res = best({k: [x, size] for k, x in exe.items()}, repeat)
        outs = {k: r[2] for k, r in res.items()}
        if len(set(outs.values())) != 1: sys.exit(f"{name}：输出不一致\n" + "\n".join(f"{k}: {v[:300]!r}" for k, v in outs.items()))
        py = best({"py": ["python3", str(HERE / f"{name}.py"), small]}, 3)["py"]
        ref = res["heng"] if small == size else best({"heng": [exe["heng"], small]}, repeat)["heng"]
        if py[2] != ref[2]: sys.exit(f"{name}：与 Python 的输出不一致\n{ref[2][:300]!r}\n{py[2][:300]!r}")
        rows.append((name, what, res, py[0] / ref[0], py[1] / ref[1]))
        builds.append((name, spent, {k: os.path.getsize(x) for k, x in exe.items()}))
        cells = "  ".join(f"{SHOWN[k]} {r[0]:.3f}s/{r[1]:.0f}MB" for k, r in res.items())
        print(f"{name:<11} {cells}  Python {py[0] / ref[0]:.0f} 倍", file=sys.stderr, flush=True)
    return rows, builds

def library(rounds):
    """两个程序各自输出：名字、最快一次的毫秒数、核对用的结果；交替运行几轮，取最快的"""
    exe = str(OUT / "library")
    subprocess.run([HENG, "build", "--release", "-q", str(HERE / "library.heng"), "-o", exe], check=True, stdout=subprocess.DEVNULL)
    fastest = {}
    for _ in range(rounds):
        a, b = ([l.split("\t") for l in once(c)[2].decode().splitlines()] for c in ([exe], ["python3", str(HERE / "library.py")]))
        for (n, x, i), (m, y, j) in zip(a, b, strict=True):
            if n != m or i != j: sys.exit(f"{n}：结果不一致，衡 {i}，Python {j}")
            p, q = fastest.get(n, (float("inf"), float("inf")))
            fastest[n] = min(p, float(x)), min(q, float(y))
    print("| 操作 | 衡 | Python | Python ÷ 衡 |\n|---|---|---|---|")
    for n, (x, y) in fastest.items(): print(f"| {re.sub('^正则 (.*)$', '正则 `' + chr(92) + '1`', n)} | {x:.1f} ms | {y:.1f} ms | {y / x:.1f}× |")

def tables(rows, builds):
    cols = list(BUILD)
    print("| 程序 | 考察 | " + " | ".join(SHOWN[c] for c in cols) + " | Python（同规模） |\n|" + "---|" * (len(cols) + 3))
    for name, what, res, ratio, _ in rows:
        base = res["heng"][0]
        print(f"| {name} | {what} | " + " | ".join((f"{res[c][0]:.3f} s" + ("" if c == "heng" else f"（{res[c][0] / base:.2f}×）")) if c in res else "—" for c in cols) + f" | {ratio:.0f}× |")
    print("\n内存峰值（MB）\n\n| 程序 | " + " | ".join(SHOWN[c] for c in cols) + " |\n|" + "---|" * (len(cols) + 1))
    for name, _, res, _, _ in rows: print(f"| {name} | " + " | ".join(f"{res[c][1]:.0f}" if c in res else "—" for c in cols) + " |")
    print("\n编译时间（秒，优化构建，无缓存）与程序大小（KB）\n\n| 程序 | " + " | ".join(SHOWN[c] for c in cols) + " |\n|" + "---|" * (len(cols) + 1))
    for name, spent, size in builds: print(f"| {name} | " + " | ".join(f"{spent[c]:.2f} s / {size[c] // 1024}" if c in spent else "—" for c in cols) + " |")

main()
