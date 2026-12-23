# 断点、单步、取值
b 39
c
p t
p zoo
p zoo[0].name
p zoo[1].wings
p t.left.key
p t.left.right.key + 1
p len
s
s
s
bt
finish
info
d
# 条件只在看得到变量的闭包里生效
b 44 if x > 10
b 45 if nope
c
bt
locals
d
# 递归中的条件断点
b fib if n == 1
c
bt
finish
finish
d
# 日志断点与多线程
log 29 n={n} 平方={n*n}
b 56
c
p s2
bt
d
b 59
c
p shared
p c
p set
p r
p xs[0..2]
p ys[-1] == 16 and total > 5
p "x" in name
set total = total * 7
p total
set total = "x"
thread 9
threads
c
bt
locals
up
p mut_ref
bt all
c
p total
