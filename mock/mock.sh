#!/bin/sh
# The real dwa in a tmux server of its own, with made-up data. Nothing of yours is read or written.
#   mock           open it as it was left, fresh the first time
#   mock reload    put the latest build into the open mock
#   mock new       start tmux empty, as on a new day: one shell, no agent
#   mock names     add windows: shop-web cloned twice, and others of that name
#   mock calm      no agent waits for you;   mock waits    one does
#   mock offline   no network;   mock refused   the login is refused;   mock online   all well
#   mock five      the 5 minutes of `+` are over
#   mock full      the circle is full in 10 seconds
#   mock away      you are away after 1 minute without input, not 5
#   mock subagents the agent in `api` gives work to one more (each time);   mock fewer    one ends
#   mock swarm     it gives work to three, two in claude and one in agy, for 30 seconds
#   mock other     an agent opens another for you, in shop-web;   mock same    in a worktree of shop-api
#   mock bypass    what claude and agy are told when an agent starts another without a route
#   mock states    add windows, so that each colour of the strip is there: working, waiting, done, none
#   mock float     the sidebar is a floating pane;   mock beside    one beside the others
#   mock text      a window full of text, to see what the float covers
#   mock reset     start over;   mock stop    close it
# In the mock the command is `mock`; from outside, the path of this file. Its data is in `.mock/`, which git ignores.
# DWA_MOCK=<name> makes a second copy beside it.
set -eu
here=$(cd "$(dirname "$0")" && pwd); repo=$(dirname "$here")
name=${DWA_MOCK:-dwa-mock}
root=${DWA_MOCK_ROOT:-$repo/.mock/$name}
export DWA="$root/bin/dwa" DWA_HOME="$root/home"
export CLAUDE_CONFIG_DIR="$root/claude"
# Whether this runs inside the very mock it is about: attached to itself, it would show itself without end.
case ${TMUX:-} in */"$name",*) inside=yes ;; *) inside= ;; esac
unset TMUX TMUX_PANE DWA_NOW 2>/dev/null || true
# A window opened from here gets the PATH of this script, not that of its tmux.
export PATH="$root/bin:$PATH"
t() { tmux -L "$name" "$@"; }

build() { mkdir -p "$repo/.mock"; echo "*" > "$repo/.mock/.gitignore"; (cd "$repo" && cargo build -q -p dwa-cli); mkdir -p "$root/bin"; cp "$repo/target/debug/dwa" "$DWA.new"; mv "$DWA.new" "$DWA"
  # So that `mock` is a command in the shells of the mock.
  printf '#!/bin/sh\nDWA_MOCK=%s exec "%s/mock.sh" "$@"\n' "$name" "$here" > "$root/bin/mock"; chmod +x "$root/bin/mock"; }

project() { # name branch
  d="$root/work/$1"; mkdir -p "$d"; cd "$d"
  git init -q -b main; git config user.email mock@example.com; git config user.name Mock
  git remote add origin "https://example.com/mock/$1.git"
  echo "$1" > README.md; git add .; git commit -qm start
  git update-ref refs/remotes/origin/main HEAD; git symbolic-ref refs/remotes/origin/HEAD refs/remotes/origin/main
  [ "$2" = main ] || { git checkout -qb "$2"; echo x > x; git add .; git commit -qm work; }
}

conf() {
  # The last line is what `dwa setup` would write into the tmux configuration of the person.
  cat > "$root/tmux.conf" <<C
set -g default-terminal "tmux-256color"
set -s focus-events on
set -g mouse on
# Not a login shell, which would set PATH anew.
set -g default-command "$SHELL"
set -g status-right "MOCK"
set-environment -g PATH "$root/bin:$PATH"
run-shell -b '$DWA sidebar auto'
C
}

data() {
  "$DWA" status >/dev/null 2>&1 || true
  now=$(date +%s)
  row() { # id repository minutes-ago length
    s=$((now - $3 * 60)); echo "INSERT INTO stretch VALUES('$1','mock','mock/$2',NULL,NULL,$s,$((s + $4 * 60)),$((s + $4 * 60)));"; }
  { row a shop-api 150 45; row b shop-web 95 25; row c notes 65 20; row d shop-api 40 25
    echo "INSERT INTO rest VALUES('r1',$((now - 105 * 60)),$((now - 96 * 60)),0),('r2',$((now - 45 * 60)),$((now - 41 * 60)),0);"; } | sqlite3 "$DWA_HOME/dwa.db"
}

# A sync repository of its own, as slow as one on the network.
synced() {
  [ ! -d "$DWA_HOME/.sync" ] || return 0
  git init -q --bare -b main "$root/remote.git"
  "$DWA" sync init "$root/remote.git" >/dev/null
  git -C "$DWA_HOME/.sync" config remote.origin.uploadpack 'sleep 1; git-upload-pack'
  git -C "$DWA_HOME/.sync" config remote.origin.receivepack 'sleep 1; git-receive-pack'
}

answers() { git -C "$DWA_HOME/.sync" config remote.origin.uploadpack "$1"; }

fresh() {
  mkdir -p "$DWA_HOME" "$root/work" "$CLAUDE_CONFIG_DIR"; build; conf
  project shop-api fix-login; project shop-web main; project notes main
  "$DWA" config set machine mock >/dev/null; "$DWA" config set auto-update off >/dev/null; "$DWA" config set route on >/dev/null; data; synced
}
size() { echo "-x $(tput cols 2>/dev/null || echo 160) -y $(tput lines 2>/dev/null || echo 45)"; }
full() {
  cd "$root/work/shop-api"
  t -f "$root/tmux.conf" new-session -d $(size) -s work -n api "'$here/claude' m1 working 'Fix the login redirect'; exec $SHELL"
  t new-window -d -n web -c "$root/work/shop-web" "'$here/claude' m2 waiting 'Choose a date picker'; exec $SHELL"
  t new-window -d -n notes -c "$root/work/notes"
  t new-window -d -n tests -c "$root/work/shop-api" "'$here/claude' m3 done 'Tests for the cart'; exec $SHELL"
  t split-window -d -h -t work:tests -c "$root/work/shop-api" "less README.md; exec $SHELL"
  t new-window -d -n readme -c "$root/work/notes" "less README.md; exec $SHELL"
}
# A subagent of the agent in `api`, as the hooks record it.
gives() { route "$1"; sql "INSERT INTO run_agent(id,run,start,agent,started_at) VALUES('s$id','$id','s$id','s$id',$(date +%s));"; }
route() { # runner
  id=$(od -An -N4 -tx1 /dev/urandom | tr -d ' \n')
  sql "INSERT INTO run(id,at,by,kind,answer,tier,model,runner,pool) VALUES('$id',$(date +%s),'m1','build','settled','sonnet','sonnet','$1','claude');"
}
sql() { sqlite3 "$DWA_HOME/dwa.db" ".timeout 3000" "$1"; }
opens() { t new-window -d -n new -c "$root/work/$1" "'$here/claude' m$(date +%s) waiting '$2'; exec $SHELL"; }
# dwa outlives tmux for some seconds, to stop the clock.
down() { up && t kill-server; for _ in 1 2 3 4 5 6 7 8 9 10 11 12; do pgrep -f "$root/bin/dwa" >/dev/null || return 0; sleep 1; done; }
up() { t has-session 2>/dev/null; }

if [ -n "$inside" ]; then
  case ${1:-open} in
    open) echo 'You are in the mock already. `mock help` lists what it can do.'; exit 0 ;;
    new|reset) echo "This closes the mock you are in. Run it from outside: $here/mock.sh $1"; exit 1 ;;
  esac
fi

case ${1:-open} in
  open) [ -d "$DWA_HOME" ] || fresh; up || full; [ -n "${NO_ATTACH:-}" ] || exec tmux -L "$name" attach ;;
  new) [ -d "$DWA_HOME" ] || fresh; down
       cd "$root/work/notes"; [ -n "${NO_ATTACH:-}" ] && exec tmux -L "$name" -f "$root/tmux.conf" new-session -d -s work; exec tmux -L "$name" -f "$root/tmux.conf" new-session -s work ;;
  reload) build; conf; synced; date > "$DWA_HOME/.sidebar/renewed"; ! up || t run-shell -b "$DWA sidebar auto"; echo reloaded ;;
  names) up || { echo 'open it first'; exit 1; }
         for r in shop:alice web:alice bob/shop-web:bob none/shop-web:; do
           d="$root/work/${r%%:*}"; who=${r#*:}
           [ -d "$d" ] || { mkdir -p "$d"; git -C "$d" init -q -b main; [ -z "$who" ] || git -C "$d" remote add origin "https://example.com/$who/shop-web.git"
             git -C "$d" -c user.name=Mock -c user.email=mock@example.com commit -q --allow-empty -m start; }
           t new-window -d -n "${d##*/}" -c "$d"
         done ;;
  calm) "$DWA" agent working --id m2 ;;
  waits) "$DWA" agent waiting --id m2 ;;
  subagents) gives claude ;;
  fewer) sqlite3 "$DWA_HOME/dwa.db" ".timeout 3000" "UPDATE run_agent SET ended_at = $(date +%s) WHERE id = (SELECT id FROM run_agent WHERE ended_at IS NULL LIMIT 1)" ;;
  swarm) for p in claude agy; do cp "$here/headless" "$root/bin/$p"; done; echo 'Write the tests' > "$root/brief.md"
         for p in claude agy claude; do route $p; t run-shell -b "cd '$root/work/shop-api' && '$DWA' run $id '$root/brief.md' > '$root/$id.out'"; done ;;
  other) opens shop-web 'Plan the checkout with you' ;;
  same) d="$root/work/shop-api__worktrees/coupons"; [ -d "$d" ] || git -C "$root/work/shop-api" worktree add -q -b coupons "$d" main
        opens shop-api__worktrees/coupons 'Coupons in the cart' ;;
  bypass) said() { env -u CLAUDE_CODE_ENTRYPOINT "$DWA" hook "$@" | sed -E 's/.*"(permissionDecision|decision)":"([a-z_]+)".*"(permissionDecisionReason|reason)":"([^"]*)".*/  \2: \4/; s/\\n/\n  /g'; echo; }
          for why in 'Look at the page' 'no route: it needs a browser'; do
            echo "claude, its Agent tool, \"$why\""; echo '{"session_id":"m1","tool_name":"Agent","tool_use_id":"b","tool_input":{"description":"'"$why"'"}}' | said PreToolUse
            echo "agy, invoke_subagent, \"$why\""; echo '{"conversationId":"m1","toolCall":{"id":"b","name":"invoke_subagent","args":{"Subagents":[{"Role":"'"$why"'"}]}}}' | said --agent agy PreToolUse
          done; "$DWA" agent waiting --id m1 ;;
  states) up || { echo 'open it first'; exit 1; }
          t new-window -d -n import -c "$root/work/shop-web" "'$here/claude' m7 done 'Import the old orders'; exec $SHELL"
          t new-window -d -n search -c "$root/work/shop-web" "'$here/claude' m8 working 'Search as you type'; exec $SHELL"
          t new-window -d -n style -c "$root/work/shop-web" "'$here/claude' m9 done 'Colours of the buttons'; exec $SHELL" ;;
  float) mkdir -p "$DWA_HOME/.sidebar"; touch "$DWA_HOME/.sidebar/float"; ! up || t run-shell -b "$DWA sidebar place" ;;
  beside) rm -f "$DWA_HOME/.sidebar/float"; ! up || t run-shell -b "$DWA sidebar place" ;;
  text) t new-window -n text -c "$root/work/notes" "less '$repo/README.md'; exec $SHELL" ;;
  offline) answers "echo 'ssh: Could not resolve hostname example.com' >&2; false" ;;
  refused) answers "echo 'git@example.com: Permission denied (publickey).' >&2; false" ;;
  online) answers 'sleep 1; git-upload-pack' ;;
  five) t run-shell -b "$DWA sidebar goodbye --again $(t show-options -sqv @dwa-sidebar-more)" ;;
  full) secs=$("$DWA" status --json | sed -E 's/.*"day":\{[^}]*"seconds":([0-9]+).*/\1/')
        n=$((2690 - secs % 2700))
        [ "$(sqlite3 "$DWA_HOME/dwa.db" 'SELECT count(*) FROM stretch WHERE ended_at IS NULL')" = 1 ] || { echo 'the clock stands still: end the break first'; exit 1; }
        [ $n -gt 0 ] || exit 0
        # All that was moves back, and the stretch that runs began earlier.
        sqlite3 "$DWA_HOME/dwa.db" ".timeout 3000" "BEGIN IMMEDIATE; UPDATE stretch SET started_at = started_at - $n, ended_at = ended_at - $n; UPDATE rest SET started_at = started_at - $n, ended_at = ended_at - $n; COMMIT;" ;;
  away) "$DWA" config set away-after 1 ;;
  reset) down; rm -rf "$root"; exec "$0" open ;;
  stop) down ;;
  *) sed -n '2,21p' "$0"; exit 1 ;;
esac
