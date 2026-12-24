#!/bin/sh
set -eu

cd "$(dirname "$0")/.."
hash=$(./scripts/source-hash.sh)
has_target() {
	libdir=$(rustc --print target-libdir --target x86_64-unknown-linux-musl 2>/dev/null) || return 1
	for lib in "$libdir"/libstd-*.rlib; do
		[ -f "$lib" ] && return 0
	done
	return 1
}

if ! has_target; then
	echo 'Install the Linux target: rustup target add x86_64-unknown-linux-musl (or use devenv shell)' >&2
	exit 1
fi
mkdir -p bin
tmp=$(mktemp "bin/blog-linux-amd64.XXXXXX")
trap 'rm -f "$tmp"' EXIT HUP INT TERM
target_dir=${CARGO_TARGET_DIR:-target}

BLOG_SOURCE_HASH="$hash" RUSTFLAGS="-C linker=rust-lld -C linker-flavor=ld.lld -C link-self-contained=yes -C strip=symbols" \
	cargo build --release --locked --target x86_64-unknown-linux-musl
cp "$target_dir/x86_64-unknown-linux-musl/release/blog" "$tmp"
chmod 755 "$tmp"
mv "$tmp" bin/blog-linux-amd64
