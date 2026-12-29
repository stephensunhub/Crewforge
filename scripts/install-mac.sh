#!/bin/sh
# 构建并安装到 /Applications。Tauri 打出来的包只有链接器的临时签名，Info.plist 没绑定，
# macOS 的权限授权不会稳定生效，所以安装后要重新做完整签名。
set -e
cd "$(dirname "$0")/.."
npm run tauri build -- --bundles app
# 退出旧应用会打断正在执行的，等到空闲再装。放在构建之后，构建期间又开始的也算。CREWFORGE_FORCE=1 不等。
if [ -z "$CREWFORGE_FORCE" ] && ! scripts/wait-idle.sh; then
  echo "没有安装。已构建好，可稍后重跑"
  exit 1
fi
osascript -e 'quit app "Crewforge"' 2>/dev/null || true
sleep 3
rm -rf /Applications/Crewforge.app
cp -R target/release/bundle/macos/Crewforge.app /Applications/
codesign --force --deep --sign - --identifier com.crewforge.app /Applications/Crewforge.app
codesign --verify --deep --strict /Applications/Crewforge.app
open -a /Applications/Crewforge.app
