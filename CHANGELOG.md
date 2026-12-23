# Changelog

Versions follow [semantic versioning](https://semver.org/). Before 1.0, a new minor version may break compatibility of the language and the standard library.

## 0.1.0

The first public version.

* **Language**: static types with local inference, ownership and borrow checking, structs, enums, pattern matching, traits, generics, closures, `T!` and `T?` for failure and absence, thread safety checks, C interoperability
* **Compiler**: machine code through LLVM, errors that come with a fix, automatic fixes with `heng check --fix`, cost report with `heng cost`
* **Standard library**: text, containers, iterators, files, processes, networking, HTTP, JSON, regular expressions, time, random numbers, threads, command-line arguments and more
* **Debugger**: breakpoints, stepping, conditional breakpoints, watchpoints and threads, on the command line and in the editor
* **Package manager**: semantic versions, lock file and checksums; dependencies from a local path, git or a registry
* **Editors**: language server and VS Code extension

Linux x86-64 only. Compiling needs clang 15 or newer.

---

**中文**：衡的第一个公开版本，包括编译器、标准库、调试器、包管理器、语言服务器和 VS Code 扩展。只支持 Linux x86-64，编译时需要 clang 15 或更新版本。
