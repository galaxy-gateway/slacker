#!/usr/bin/env bash
# Remove the slacker MCP server registration from whichever supported clients
# have it (Claude Code and/or opencode). Reverse of scripts/mcp-register.sh.
#
# Safe and reversible: only edits client MCP config. Does NOT touch the SQLite
# DB, daemon, launchd service, or installed binaries. Re-add with mcp-register.
#
# Usage:
#   scripts/mcp-unregister.sh [scope]
#     scope    project | user   (default: user)
set -euo pipefail

SCOPE="${1:-user}"

case "$SCOPE" in
  project|user) ;;
  *) echo "error: scope must be 'project' or 'user' (got '$SCOPE')" >&2; exit 2 ;;
esac

# ---- Claude Code ----
if command -v claude >/dev/null 2>&1; then
  if claude mcp remove -s "$SCOPE" slacker >/dev/null 2>&1; then
    echo "claude: removed slacker ($SCOPE)"
  else
    echo "claude: no slacker registration in $SCOPE scope (nothing to do)"
  fi
else
  echo "claude: not found, skipping"
fi

# ---- opencode ----
if command -v opencode >/dev/null 2>&1; then
  if [ "$SCOPE" = "project" ]; then
    cfg="$PWD/opencode.json"
  else
    cfg="${XDG_CONFIG_HOME:-$HOME/.config}/opencode/opencode.json"
  fi
  if [ -f "$cfg" ] && command -v jq >/dev/null 2>&1 \
     && [ "$(jq 'has("mcp") and (.mcp | has("slacker"))' "$cfg" 2>/dev/null)" = "true" ]; then
    tmp=$(mktemp)
    jq 'del(.mcp.slacker) | if (.mcp == {}) then del(.mcp) else . end' "$cfg" >"$tmp" \
      && mv "$tmp" "$cfg"
    echo "opencode: removed slacker -> $cfg"
  else
    echo "opencode: no slacker registration in $cfg (nothing to do)"
  fi
else
  echo "opencode: not found, skipping"
fi
