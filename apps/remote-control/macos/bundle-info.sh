#!/bin/bash
# Render the same metadata for local bundles and GitHub Actions.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
version=${1:?missing workspace version}
if [[ ! "$version" =~ ^([0-9]+\.[0-9]+\.[0-9]+)(-rc\.([1-9][0-9]{0,2}))?$ ]]; then
    echo "Invalid macOS bundle version: $version" >&2
    exit 1
fi
short=${BASH_REMATCH[1]}
candidate=${BASH_REMATCH[3]:-}
build=$short
# macOS requires a positive first build component. Keep it above the 1.4
# candidates while rcY's user-facing versions start at 0.1.1.
if [[ "$short" == 0.* ]]; then
    build="2.${short#0.}"
fi
if [[ -n "$candidate" ]]; then
    # Apple's development build suffix for a final candidate is fc1…fc255.
    if (( candidate > 255 )); then
        echo "macOS candidate build number must be in 1..255" >&2
        exit 1
    fi
    build="${build}fc${candidate}"
fi
sed -e "s/@SHORT_VERSION@/$short/g" -e "s/@BUNDLE_VERSION@/$build/g" \
    -e "s/@VERSION@/$version/g" "$here/Info.plist"
