#!/usr/bin/env bash
set -euo pipefail

APP=${1:?usage: notarize_macos_app.sh <app>}
: "${APPLE_NOTARY_KEY_PATH:?path to the App Store Connect API .p8 key}"
: "${APPLE_NOTARY_KEY_ID:?App Store Connect API key id}"
: "${APPLE_NOTARY_ISSUER_ID:?App Store Connect API issuer id}"

WORK=$(mktemp -d)
trap 'rm -rf "${WORK}"' EXIT

ditto -c -k --keepParent "${APP}" "${WORK}/notarize.zip"
RESULT=$(xcrun notarytool submit "${WORK}/notarize.zip" \
  --key "${APPLE_NOTARY_KEY_PATH}" --key-id "${APPLE_NOTARY_KEY_ID}" --issuer "${APPLE_NOTARY_ISSUER_ID}" \
  --wait --timeout 80m --output-format json) || true
ID=$(plutil -extract id raw - <<<"${RESULT}" 2>/dev/null || true)
STATUS=$(plutil -extract status raw - <<<"${RESULT}" 2>/dev/null || true)
if [ "${STATUS}" != "Accepted" ]; then
  echo "notarization ${ID:+${ID} }ended with status '${STATUS:-unknown}': ${RESULT}" >&2
  if [ -n "${ID}" ]; then
    xcrun notarytool log "${ID}" \
      --key "${APPLE_NOTARY_KEY_PATH}" --key-id "${APPLE_NOTARY_KEY_ID}" --issuer "${APPLE_NOTARY_ISSUER_ID}" >&2
  fi
  exit 1
fi

xcrun stapler staple "${APP}"
xcrun stapler validate "${APP}"
spctl --assess --type execute --verbose=2 "${APP}"
echo "notarized ${APP} (${ID})"
