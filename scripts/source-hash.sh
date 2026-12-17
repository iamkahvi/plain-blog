#!/bin/sh
set -eu

cd "$(dirname "$0")/.."

hash() {
	if command -v sha256sum >/dev/null 2>&1; then
		sha256sum | cut -d ' ' -f 1
	else
		shasum -a 256 | cut -d ' ' -f 1
	fi
}

{
	find ./src -type f -name '*.rs' -print
	printf '%s\n' ./Cargo.toml ./Cargo.lock ./scripts/build-linux.sh
} | LC_ALL=C sort | while IFS= read -r file; do
	printf '%s\000' "$file"
	hash < "$file"
done | hash
