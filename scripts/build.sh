#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
RUST_SRC_DIR="$PROJECT_ROOT/scripts/owbm"

MODE="${1:-release}"

case "$MODE" in
    release)
        BUILD_ARGS="--release"
        TARGET_DIR="$RUST_SRC_DIR/target/release"
        ;;
    debug)
        BUILD_ARGS=""
        TARGET_DIR="$RUST_SRC_DIR/target/debug"
        ;;
    clean)
        rm -rf "$RUST_SRC_DIR/target"
        echo "已清理构建产物：$RUST_SRC_DIR/target"
        exit 0
        ;;
    *)
        echo "用法: $0 [release|debug|clean]"
        exit 1
        ;;
esac

if [[ ! -f "$RUST_SRC_DIR/Cargo.toml" ]]; then
    echo "错误: 未找到 Rust 项目配置：$RUST_SRC_DIR/Cargo.toml"
    exit 1
fi

cd "$RUST_SRC_DIR"
cargo build $BUILD_ARGS -p owbm-cli -p owbmd

for bin in owbm owbmd; do
    SRC_BIN="$TARGET_DIR/$bin"
    DST_BIN="$PROJECT_ROOT/$bin"
    if [[ ! -f "$SRC_BIN" ]]; then
        echo "错误: 编译产物不存在：$SRC_BIN"
        exit 1
    fi
    install -m 0755 "$SRC_BIN" "${DST_BIN}.tmp"
    mv -f "${DST_BIN}.tmp" "$DST_BIN"
    printf '已编译并复制：%s -> %s\n' "$SRC_BIN" "$DST_BIN"
done
