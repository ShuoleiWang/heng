#!/bin/bash
# 生成发布用的文件：out/ 里的 heng-linux-x86_64.tar.gz、heng-lang.vsix 和 SHA256SUMS
set -euo pipefail
cd "$(dirname "$0")/.."

# 静态链接，不挑发行版
target=x86_64-unknown-linux-musl
rustup target add $target
cargo build --locked --release --target $target
(cd editors/vscode && npm ci && npm test && npm run package)

rm -rf out
mkdir -p out/heng
cp -r target/$target/release/heng examples LICENSE CHANGELOG.md out/heng/
strip out/heng/heng
cp editors/vscode/heng-lang.vsix out/
cd out
# 文件名里不带版本号，README 里“最新版本”的下载地址才能一直不变
tar --owner=0 --group=0 -czf heng-linux-x86_64.tar.gz heng
sha256sum heng-linux-x86_64.tar.gz heng-lang.vsix | tee SHA256SUMS
