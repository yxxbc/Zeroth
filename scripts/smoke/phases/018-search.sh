#!/usr/bin/env bash
# Phase 18 — Ctrl+R reverse history search

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Ctrl+R 反向历史搜索（docs/input/history-search.md）。先造两条历史：一条
# 已提交的回合，外加一条被 Ctrl+C 清掉的草稿（清空会记入历史，省掉第二次
# 慢回合）。然后依次验证：Ctrl+R 在页脚位置拉开 reverse-i-search 行；输入
# 查询词时最新的匹配项预览在输入框；再按一次 Ctrl+R 跳到更旧的一条；Enter
# 接受（搜索行关闭、会话页脚回来、文本留作可编辑草稿）；查不到时显示
# "no match" 并恢复草稿；Esc 只关闭搜索，不退出程序。
SESSION="${S}_search"
visible_screen() { tmux capture-pane -t "$SESSION" -p; }
recent_screen() { tmux capture-pane -t "$SESSION" -p -S -60; }

launch "$SESSION" 80 24
submit "$SESSION" "alpha bravo"
wait_for 20 "$SESSION" -E "^$SUMMARY_RE" # 最多 ~20s：回合必须先跑完
tmux send-keys -t "$SESSION" -l "charlie alpha"
sleep 0.2
tmux send-keys -t "$SESSION" C-c
sleep 0.2
tmux send-keys -t "$SESSION" C-r
sleep 0.3
SEARCH_OPEN="$(visible_screen)"
echo "==== captured visible screen (Ctrl+R pressed — search open, idle) ===="
printf '%s\n' "$SEARCH_OPEN"
tmux send-keys -t "$SESSION" -l "alpha"
sleep 0.3
SEARCH_MATCH="$(recent_screen)"
echo "==== captured pane (query 'alpha' typed — newest match previews) ===="
printf '%s\n' "$SEARCH_MATCH"
tmux send-keys -t "$SESSION" C-r
sleep 0.3
SEARCH_OLDER="$(recent_screen)"
echo "==== captured pane (Ctrl+R again — older match) ===="
printf '%s\n' "$SEARCH_OLDER"
tmux send-keys -t "$SESSION" Enter
sleep 0.3
SEARCH_ACCEPT="$(recent_screen)"
echo "==== captured pane (Enter — match accepted as a draft) ===="
printf '%s\n' "$SEARCH_ACCEPT"
tmux send-keys -t "$SESSION" C-r
sleep 0.2
tmux send-keys -t "$SESSION" -l "zzz"
sleep 0.3
SEARCH_NOMATCH="$(recent_screen)"
echo "==== captured pane (query 'zzz' — no match) ===="
printf '%s\n' "$SEARCH_NOMATCH"
tmux send-keys -t "$SESSION" Escape
sleep 0.3
SEARCH_CANCEL="$(recent_screen)"
echo "==== captured visible screen (Esc — search cancelled, app still alive) ===="
printf '%s\n' "$SEARCH_CANCEL"
tmux kill-session -t "$SESSION" 2>/dev/null

expect_has "$SEARCH_OPEN" -F "reverse-i-search:" "Ctrl+R did not open the reverse-i-search line"
expect_has "$SEARCH_MATCH" -F "reverse-i-search: alpha" "the search line does not show the typed query"
if [ "$(count_msg_lines "$SEARCH_MATCH" "charlie alpha")" != "1" ]; then
	fail "the newest match (the Ctrl+C-cleared draft) did not preview in the composer"
fi
if [ "$(count_msg_lines "$SEARCH_OLDER" "alpha bravo")" != "2" ]; then
	fail "Ctrl+R again did not step the preview to the older match"
fi
expect_lacks "$SEARCH_ACCEPT" -F "reverse-i-search:" "accepting with Enter did not close the search line"
if [ "$(count_msg_lines "$SEARCH_ACCEPT" "alpha bravo")" != "2" ]; then
	fail "the accepted match did not stay in the composer as a draft"
fi
expect_has "$SEARCH_ACCEPT" -F "dummy_model_name ·" "the session footer did not return once the search closed"
expect_has "$SEARCH_NOMATCH" -F "no match" "a hopeless query does not show 'no match'"
if [ "$(count_msg_lines "$SEARCH_NOMATCH" "alpha bravo")" != "2" ]; then
	fail "the draft was not restored while the query has no match"
fi
expect_lacks "$SEARCH_CANCEL" -F "reverse-i-search:" "Esc did not close the search"
expect_has "$SEARCH_CANCEL" -F "dummy_model_name ·" "the app quit on Esc instead of only closing the search"
if [ "$(count_msg_lines "$SEARCH_CANCEL" "alpha bravo")" != "2" ]; then
	fail "Esc-cancel did not keep the restored draft"
fi
