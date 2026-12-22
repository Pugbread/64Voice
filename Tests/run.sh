#!/bin/bash
# Runs the tests. With Xcode selected this is just `swift test`. The Command Line Tools ship Swift
# Testing too, but SwiftPM doesn't look for it there, so it has to be pointed at the framework.
set -euo pipefail
cd "$(dirname "$0")/.."

TOOLS=/Library/Developer/CommandLineTools
if [[ "$(xcode-select -p)" != "$TOOLS" ]]; then
  exec swift test "$@"
fi

FRAMEWORKS="$TOOLS/Library/Developer/Frameworks"
# A build folder of its own: these flags would make every other `swift build` start over.
exec swift test --scratch-path .build/tests --disable-xctest \
  -Xswiftc -F -Xswiftc "$FRAMEWORKS" \
  -Xswiftc -plugin-path -Xswiftc "$TOOLS/usr/lib/swift/host/plugins/testing" \
  -Xlinker -F -Xlinker "$FRAMEWORKS" \
  -Xlinker -rpath -Xlinker "$FRAMEWORKS" \
  -Xlinker -rpath -Xlinker "$TOOLS/Library/Developer/usr/lib" \
  "$@"
