#!/usr/bin/env bash
# Phase 136 — the Cline provider reaches `/login` and its key step links its own page

. "$(dirname "${BASH_SOURCE[0]}")/../lib.sh"
smoke_begin

# Cline ships as a pasted-key provider (providers.toml). It has to land in the
# API-key half of `/login` rather than the subscription half, and its key step
# has to introduce the provider and link the page where its keys are created
# (`api_key_url`) — the same shape as every other keyed provider.
S136="${S}_cline"
launch "$S136" 90 30

submit "$S136" "/login"
sleep 0.5

# The root page opens with `Sign in with an API key` already highlighted, so
# Enter walks straight in; a Down here would land on the local-models row.
keys "$S136" Enter
sleep 0.5
listing="$(tmux capture-pane -t "$S136" -p)"
dump "the API-key list carries Cline" "$listing"

expect_has "$listing" -F "Cline" 'the API-key list did not show "Cline"'
expect_lacks "$listing" -F "Cline extension" "a provider row still trails its description"

# Typing narrows to the row — by name, and by what the description says the
# provider does (providers.toml). Enter then opens the key step.
type_text "$S136" "cline"
sleep 0.4
narrowed="$(tmux capture-pane -t "$S136" -p)"
dump "the filter narrows onto Cline" "$narrowed"
expect_has "$narrowed" -F "Cline" "the filter did not keep the Cline row"

keys "$S136" Enter
sleep 0.4
step="$(tmux capture-pane -t "$S136" -p)"
dump "the key step introduces Cline" "$step"
for want in "Enter your Cline API key" "Cline extension" "Create a key at" "app.cline.bot/dashboard/account"; do
	expect_has "$step" -F "$want" "the key step did not show \"$want\""
done

# Esc returns to the provider list, as it does for every keyed provider.
keys "$S136" Escape
sleep 0.4
back="$(tmux capture-pane -t "$S136" -p)"
dump "Esc on the key step — back on the provider list" "$back"
expect_has "$back" -F "Keys are saved to" "Esc on the key step did not return to the provider list"

tmux kill-session -t "$S136" 2>/dev/null
echo "==== Phase 136: Cline is a first-class keyed provider ===="
