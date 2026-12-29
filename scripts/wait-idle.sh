#!/bin/sh
# 等 Crewforge 里没有正在执行的：角色的会话（各家 CLI）、系统跑的检查和测试。退出应用会把它们一起结束。
# 应用把起的进程登记在数据目录的 children.pids（格式见 proc_registry.rs）：正在执行的行尾是 busy（旧版只有一个进程号），常驻的（网页服务、浏览器、模拟器）没有，不用等。
# 连续 3 次（间隔 5 秒）都没有才算，中间换步骤的空档不算；最多等 1 小时，等不到返回 1。
file="${CREWFORGE_HOME:-$HOME/Library/Application Support/Crewforge}/children.pids"
running() {
  pgrep -x crewforge-app >/dev/null && [ -f "$file" ] || return 0
  sed -nE 's/^([0-9]+)(.*busy)?$/\1/p' "$file" | while read -r pid; do ps -o pid=,etime=,command= -p "$pid" 2>/dev/null | cut -c1-120; done
}
idle=0; waited=0
while :; do
  now=$(running)
  if [ -z "$now" ]; then idle=$((idle+1)); else idle=0; fi
  [ $idle -ge 3 ] && exit 0
  if [ $waited -ge 720 ]; then echo "等了 1 小时还在执行，先不装："; echo "$now"; exit 1; fi
  if [ -n "$now" ] && [ $((waited % 12)) -eq 0 ]; then echo "Crewforge 正在执行，等它结束（已等 $((waited / 12)) 分钟）："; echo "$now"; fi
  waited=$((waited+1))
  sleep 5
done
