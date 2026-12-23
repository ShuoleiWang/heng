# Security

[中文](#中文)

## What counts as a security problem

* A program without `unsafe` that compiles and still causes a use after free, a double free, an out-of-bounds access or a data race. Heng promises that this cannot happen, so please do tell us.
* In the package manager: bypassing a checksum, writing where it should not, or running code during installation.
* A flaw in how the standard library handles untrusted input, for example JSON, regular expressions, HTTP or paths.

A crash of the compiler on strange source code is an ordinary bug; just open an issue.

## How to report one

Please do not disclose details in public. Use **Report a vulnerability** on the **Security** page of this repository, with a program that reproduces the problem and the output of `heng --version`. If you do not see that button, open an issue that says only that you need to report a security problem in private.

Only the latest version is maintained.

## 中文

以下算安全问题：不写 `unsafe` 的程序通过了编译，却能造成释放后使用、重复释放、越界访问或数据竞争；包管理器的校验和被绕过、写到了不该写的地方、安装时执行了代码；标准库在处理不可信的输入（JSON、正则、HTTP、路径等）时出错。编译器遇到奇怪的源代码时崩溃属于普通的 bug，直接开 Issue 就好。

请不要公开细节。在仓库的 **Security** 页面选择 **Report a vulnerability**，附上能重现问题的程序和 `heng --version` 的输出。如果看不到这个按钮，就开一个只写“需要私下报告一个安全问题”的 Issue，不要附细节。目前只维护最新的版本。
