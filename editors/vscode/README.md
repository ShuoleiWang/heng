# Heng 衡 for VS Code

[中文](#中文)

Support for `.heng` files:

- **Diagnostics**: the same as `heng check`, updated while you type, with quick fixes
- **Completion**: fields, methods, variants, named arguments and the standard library; picking a name that is not imported yet adds the import
- **Navigation**: go to definition, type and implementation, find references, outline and workspace symbols, including the source of the standard library
- **Rename**: across files; refuses, and says why, when the new name would cause an error or refer to something else
- **Inlay hints**: inferred types, places where a value is moved away (`own`), parameter names of literal arguments
- **Formatting**: runs `heng fmt` when you save
- **Run, debug, test**: buttons above the code, F5, and the Testing view

## Install

1. Put `heng` in your `PATH`, or set `heng.path` to its location
2. Command palette → “Install from VSIX...” → choose `heng-lang.vsix`

The messages follow the language of the editor; `heng.language` overrides it.

## Debugging

F5 works without a `launch.json`. When you need arguments:

```json
{
  "type": "heng",
  "request": "launch",
  "name": "Debug",
  "program": "${workspaceFolder}",
  "args": ["input.txt"],
  "test": "debug only the tests whose name contains this (optional)"
}
```

Debugging works on Linux x86-64 only.

## Build from source

```bash
npm ci
npm test
npm run package
```

Other editors can use `heng lsp` (language server) and `heng dap` (debug adapter), both over standard input and output.

## 中文

为 `.heng` 文件提供：

- **诊断**：与 `heng check` 完全相同，边写边更新；附带一键修复
- **补全**：字段、方法、变体、具名参数、标准库；没有 import 的名字选中后自动加上 import
- **导航**：跳转到定义 / 类型 / 实现、全部引用、大纲、全工程符号搜索；可以直接跳进标准库源码
- **改名**：跨文件；改名后会产生错误或指向别的对象时，会说明原因并拒绝
- **内嵌提示**：推断出的类型、值被移走的地方（`own`）、字面量对应的参数名
- **格式化**：保存时自动执行 `heng fmt`
- **运行、调试、测试**：代码上方的按钮、F5、测试面板

### 安装

1. 把 `heng` 放进 `PATH`，或在设置 `heng.path` 里填写它的位置
2. 命令面板 →“从 VSIX 安装……”→ 选择 `heng-lang.vsix`

### 调试配置

不写 `launch.json` 也可以直接按 F5。需要参数时：

```json
{
  "type": "heng",
  "request": "launch",
  "name": "调试",
  "program": "${workspaceFolder}",
  "args": ["输入.txt"],
  "test": "只调试名字里含有它的测试（可省略）"
}
```

调试器目前只支持 Linux x86-64。

### 从源码构建

```bash
npm ci
npm test
npm run package
```

其他编辑器可以直接使用 `heng lsp`（语言服务器）和 `heng dap`（调试适配器），两者都通过标准输入输出通信。
