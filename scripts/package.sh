#!/bin/sh
# Compila, firma y empaqueta la versión de Cargo.toml para publicarla:
#
#   dist/SuperStream-X.Y.Z-macos-arm64.zip         la app
#   dist/SuperStream-X.Y.Z-macos-arm64.zip.sha256  su suma
#   dist/release-notes.md                       novedades desde la versión anterior
#
# Lo usan la GitHub Action de releases (.github/workflows/release.yml) y
# `./scripts/release.sh --dry-run`.
#
# Firma: con un certificado «Developer ID Application» en el llavero y un perfil de
# notarytool en SUPERSTREAM_NOTARY_PROFILE (`xcrun notarytool store-credentials`), la app
# se firma con hardened runtime, se notariza y se grapa: abre sin avisos en cualquier
# Mac. Si no, se queda con la firma de bundle.sh (ad-hoc en la Action) y las notas
# explican cómo abrirla la primera vez.
set -eu
cd "$(dirname "$0")/.."

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
APP=dist/SuperStream.app
ZIP="dist/SuperStream-$VERSION-macos-arm64.zip"
NOTES=dist/release-notes.md

# Sin Client ID de Twitch la app publicada no puede iniciar sesión en Twitch
# con un clic (las claves de emisión pegadas a mano siguen funcionando). En
# local se exige; en GitHub Actions se avisa y queda dicho en las notas.
NO_TWITCH_LOGIN=0
if [ -z "${SUPERSTREAM_TWITCH_CLIENT_ID:-}" ] && ! grep -Eq '^SUPERSTREAM_TWITCH_CLIENT_ID=.+' .env.local 2>/dev/null; then
	if [ -n "${GITHUB_ACTIONS:-}" ]; then
		echo "Aviso: sin SUPERSTREAM_TWITCH_CLIENT_ID (secreto del repositorio): esta build no inicia sesión en Twitch." >&2
		NO_TWITCH_LOGIN=1
	else
		echo "Error: falta SUPERSTREAM_TWITCH_CLIENT_ID (en el entorno o en .env.local)" >&2
		exit 1
	fi
fi

./scripts/bundle.sh --no-install

NOTARIZED=0
DEVID=$(security find-identity -v -p codesigning | sed -n 's/^ *[0-9]*) \([0-9A-F]\{40\}\) "Developer ID Application.*/\1/p' | head -1)
rm -f "$ZIP" "$ZIP.sha256"
if [ -n "$DEVID" ] && [ -n "${SUPERSTREAM_NOTARY_PROFILE:-}" ]; then
	codesign --force --options runtime --timestamp --sign "$DEVID" --entitlements resources/entitlements.plist "$APP"
	ditto -c -k --keepParent "$APP" "$ZIP"
	xcrun notarytool submit "$ZIP" --keychain-profile "$SUPERSTREAM_NOTARY_PROFILE" --wait
	xcrun stapler staple "$APP"
	rm -f "$ZIP"
	NOTARIZED=1
else
	echo "Aviso: sin Developer ID y SUPERSTREAM_NOTARY_PROFILE la app no va notarizada." >&2
fi
ditto -c -k --keepParent "$APP" "$ZIP"
(cd dist && shasum -a 256 "$(basename "$ZIP")" > "$(basename "$ZIP").sha256")

# Notas: los commits desde la versión anterior, por tipo.
PREVIOUS=$(git describe --tags --abbrev=0 --match 'v[0-9]*' --exclude "v$VERSION" HEAD 2>/dev/null || true)
RANGE=${PREVIOUS:+$PREVIOUS..}HEAD
: > "$NOTES"
section() {
	lines=$(git log --format=%s "$RANGE" | grep -E "^$1(\(|!?:)" | sed -E 's/^[a-z]+(\([^)]*\))?!?: /- /' || true)
	[ -n "$lines" ] && printf '## %s\n\n%s\n\n' "$2" "$lines" >> "$NOTES"
	return 0
}
section feat "New"
section fix "Fixes"
section perf "Performance"
if [ "$NOTARIZED" = 0 ]; then
	cat >> "$NOTES" <<'EOF'
## Install

Unzip and move **Super Stream** to Applications. This build is not notarized yet, so macOS blocks the first launch: open it once, then go to **System Settings → Privacy & Security** and click **Open Anyway**. Or, from Terminal:

```sh
xattr -dr com.apple.quarantine /Applications/SuperStream.app
```
EOF
else
	printf '## Install\n\nUnzip and move **Super Stream** to Applications.\n' >> "$NOTES"
fi
printf '\nRequires macOS 14 or later on Apple Silicon.\n' >> "$NOTES"
if [ "$NO_TWITCH_LOGIN" = 1 ]; then
	printf '\nThis build has no Twitch/YouTube one-click sign-in (add the `SUPERSTREAM_*` secrets to the repository to enable it). Stream keys pasted by hand work as usual.\n' >> "$NOTES"
fi

echo "Paquete: $ZIP"
echo "Notas: $NOTES"
