#!/bin/sh
# Installs cuilo from https://dl.cuilo.dev
#
#   curl --proto '=https' --tlsv1.2 -fsSL https://dl.cuilo.dev/install.sh | sh
#   curl --proto '=https' --tlsv1.2 -fsSL https://dl.cuilo.dev/install.sh | sh -s -- 2.0.0
#
# Environment:
#   CUILO_VERSION             the version (default: the newest stable release, or the newest
#                               pre-release while there is no stable one)
#   CUILO_INSTALL             the folder (default ~/.cuilo)
#   CUILO_REQUIRE_SIGNATURE=1 refuse to install unless OpenSSL checks the signature
#   CUILO_OPENSSL             the OpenSSL that checks it, 3.5 or later (default: openssl, else Homebrew's
#                               openssl@3)
#
# Everything runs inside `main`, so a download cut short never runs half of this script.
set -eu

download_url="https://dl.cuilo.dev"
repo="TuentyFaiv/cuilo"
release_key="ml-dsa-87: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"

fail() {
	printf 'error: %s\n' "$1" >&2
	exit 1
}

# HTTPS only, TLS 1.2 or newer, no redirects.
download() {
	curl --proto '=https' --tlsv1.2 --fail --silent --show-error --output "$2" "$1" ||
		fail "could not download $1"
}

is_version() {
	printf '%s\n' "$1" | grep -Eqx '[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?'
}

# The version a channel file names, or nothing when the channel has no release yet.
channel() {
	if curl --proto '=https' --tlsv1.2 --fail --silent --max-filesize 1024 --output "$tmp/$1" "$download_url/$1"; then
		head -n 1 "$tmp/$1" | tr -d '[:space:]'
	fi
}

sha256() {
	if command -v sha256sum >/dev/null 2>&1; then
		sha256sum "$1" | awk '{ print $1 }'
	elif command -v shasum >/dev/null 2>&1; then
		shasum -a 256 "$1" | awk '{ print $1 }'
	else
		fail "sha256sum or shasum is required to check the download"
	fi
}

# An OpenSSL that checks ML-DSA-87 signatures, 3.5 or later: CUILO_OPENSSL, else the first that can of openssl and
# Homebrew's openssl@3, since macOS's own openssl is LibreSSL, which cannot.
find_openssl() {
	if [ -n "${CUILO_OPENSSL:-}" ]; then
		set -- "$CUILO_OPENSSL"
	else
		set -- openssl /opt/homebrew/opt/openssl@3/bin/openssl /usr/local/opt/openssl@3/bin/openssl
	fi
	for candidate in "$@"; do
		if command -v "$candidate" >/dev/null 2>&1 &&
			"$candidate" list -signature-algorithms 2>/dev/null | grep -q 'ML-DSA-87'; then
			printf '%s\n' "$candidate"
			return 0
		fi
	done
	return 1
}

# Checks the signature file $1.sig with $openssl: the release key signed the file $1 with the comment $2. The key
# signs the file's first three lines followed by the signed file.
check_signature() {
	signature="$1.sig"
	[ "$(sed -n 1p "$signature")" = "cuilo signature 1" ] || fail "$1.sig is not a cuilo signature"
	[ "$(sed -n 2p "$signature")" = "key $release_key" ] || fail "${1##*/} is not signed by the cuilo release key"
	signed="$(sed -n 3p "$signature")"
	[ "$signed" = "comment $2" ] || fail "${1##*/} is signed as \`${signed#comment }\`, not as $2"
	{ head -n 3 "$signature"; cat "$1"; } >"$tmp/message"
	sed -n 4p "$signature" | sed 's/^signature //' | "$openssl" base64 -d -A >"$tmp/signature"
	# The release key as DER: the SubjectPublicKeyInfo header of an ML-DSA-87 key, then the key.
	{
		printf '\060\202\012\062\060\013\006\011\140\206\110\001\145\003\004\003\023\003\202\012\041'
		dd if=/dev/zero bs=1 count=1 2>/dev/null
		printf '%s' "${release_key#ml-dsa-87:}" | "$openssl" base64 -d -A
	} >"$tmp/release-key.der"
	"$openssl" pkeyutl -verify -pubin -keyform DER -inkey "$tmp/release-key.der" -rawin -in "$tmp/message" \
		-sigfile "$tmp/signature" >/dev/null 2>&1 || fail "${1##*/} is not signed by the cuilo release key"
}

main() {
	version="${CUILO_VERSION:-}"
	if [ $# -gt 0 ]; then
		version="$1"
	fi
	version="${version#v}"
	install_dir="${CUILO_INSTALL:-$HOME/.cuilo}"
	require_signature="${CUILO_REQUIRE_SIGNATURE:-0}"

	case "$(uname -s)" in
	Darwin) os="apple-darwin" ;;
	Linux) os="unknown-linux-musl" ;;
	*) fail "this script installs cuilo on macOS and Linux; on Windows, use install.ps1" ;;
	esac
	case "$(uname -m)" in
	x86_64 | amd64) arch="x86_64" ;;
	arm64 | aarch64) arch="aarch64" ;;
	*) fail "cuilo has no build for $(uname -m)" ;;
	esac
	# An x86_64 shell under Rosetta still gets the native Apple silicon build.
	if [ "$os" = "apple-darwin" ] && [ "$arch" = "x86_64" ] && [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || true)" = "1" ]; then
		arch="aarch64"
	fi
	target="$arch-$os"
	binary="cuilo-$target"

	command -v curl >/dev/null 2>&1 || fail "curl is required"
	tmp="$(mktemp -d)"
	trap 'rm -rf "$tmp"' EXIT INT TERM

	if [ -z "$version" ]; then
		version="$(channel latest)"
		if [ -z "$version" ]; then
			version="$(channel latest-pre)"
			[ -n "$version" ] || fail "could not find the latest release at $download_url"
			printf 'No stable release yet; installing the pre-release %s.\n' "$version"
		fi
	fi
	is_version "$version" || fail "\`$version\` is not a cuilo version"
	base="$download_url/v$version"

	download "$base/$binary" "$tmp/$binary"
	download "$base/SHA256SUMS" "$tmp/SHA256SUMS"
	expected="$(awk -v name="$binary" '$2 == name || $2 == "*" name { print $1; exit }' "$tmp/SHA256SUMS")"
	[ -n "$expected" ] || fail "SHA256SUMS does not list $binary"
	actual="$(sha256 "$tmp/$binary")"
	[ "$actual" = "$expected" ] || fail "$binary does not match SHA256SUMS (expected $expected, got $actual)"

	openssl="$(find_openssl || true)"
	if [ -n "$release_key" ] && [ -n "$openssl" ]; then
		download "$base/$binary.sig" "$tmp/$binary.sig"
		check_signature "$tmp/$binary" "cuilo $version $binary"
		checked="ML-DSA-87 signature and SHA-256 checked"
	elif [ "$require_signature" = "1" ]; then
		if [ -z "$release_key" ]; then
			fail "this install script has no release key, so it cannot check the signature"
		fi
		fail "CUILO_REQUIRE_SIGNATURE=1 needs OpenSSL 3.5 or later, which checks ML-DSA-87 signatures"
	else
		checked="SHA-256 checked; with OpenSSL 3.5 or later it checks the signature too"
	fi

	mkdir -p "$install_dir/bin"
	chmod 755 "$tmp/$binary"
	mv -f "$tmp/$binary" "$install_dir/bin/cuilo"
	printf '{\n  "installer": "install.sh",\n  "version": "%s",\n  "target": "%s"\n}\n' "$version" "$target" \
		>"$install_dir/bin/cuilo-install.json"

	installed="$("$install_dir/bin/cuilo" --version)" || fail "the installed binary does not run"
	printf 'Installed %s to %s/bin (%s).\n' "$installed" "$install_dir" "$checked"
	# shellcheck disable=SC2016
	case ":$PATH:" in
	*":$install_dir/bin:"*) ;;
	*) printf 'Add it to your PATH, e.g. in ~/.zshrc or ~/.bashrc:\n  export PATH="%s/bin:$PATH"\n' "$install_dir" ;;
	esac
	printf 'Check where it was built with:\n  gh attestation verify %s/bin/cuilo --repo %s\n' "$install_dir" "$repo"
}

main "$@"
