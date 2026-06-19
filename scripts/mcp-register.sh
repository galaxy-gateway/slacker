#!/usr/bin/env bash
# Register the slacker MCP server with whichever supported clients are present
# (Claude Code and/or opencode). Scope can be a local project or the global user.
#
# Usage:
#   scripts/mcp-register.sh [scope] [mcp_bin]
#     scope    project | user   (default: user)
#     mcp_bin  path to slacker-mcp; defaults to one on PATH, else the release build
#
# Env:
#   SLACKER_AGENT_NAME   if set, recorded for audit attribution (#88)
set -euo pipefail

SCOPE="${1:-user}"
FALLBACK_BIN="${2:-}"

case "$SCOPE" in
  project|user) ;;
  *) echo "error: scope must be 'project' or 'user' (got '$SCOPE')" >&2; exit 2 ;;
esac

# Resolve the MCP binary: prefer an installed slacker-mcp on PATH, else the fallback.
if command -v slacker-mcp >/dev/null 2>&1; then
  MCP_BIN="$(command -v slacker-mcp)"
elif [ -n "$FALLBACK_BIN" ] && [ -x "$FALLBACK_BIN" ]; then
  MCP_BIN="$FALLBACK_BIN"
else
  echo "error: slacker-mcp not found on PATH and no usable fallback given." >&2
  echo "       run 'make install' first, or 'make release' and pass the binary path." >&2
  exit 1
fi

AGENT_NAME="${SLACKER_AGENT_NAME:-}"
registered=0

# ---- Claude Code ----
if command -v claude >/dev/null 2>&1; then
  # claude scopes: 'project' writes shared .mcp.json; 'user' is the global config.
  claude_scope="$SCOPE"
  # Remove any prior registration so re-running is idempotent.
  claude mcp remove -s "$claude_scope" slacker >/dev/null 2>&1 || true
  if [ -n "$AGENT_NAME" ]; then
    claude mcp add -s "$claude_scope" slacker --env "SLACKER_AGENT_NAME=$AGENT_NAME" -- "$MCP_BIN"
  else
    claude mcp add -s "$claude_scope" slacker -- "$MCP_BIN"
  fi
  echo "claude: registered slacker ($claude_scope) -> $MCP_BIN"
  registered=1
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
  mkdir -p "$(dirname "$cfg")"
  [ -f "$cfg" ] || printf '{\n  "$schema": "https://opencode.ai/config.json"\n}\n' >"$cfg"

  # opencode mcp config: { mcp: { slacker: { type: local, command: [...], enabled } } }
  env_obj='{}'
  if [ -n "$AGENT_NAME" ]; then
    env_obj=$(jq -n --arg v "$AGENT_NAME" '{SLACKER_AGENT_NAME: $v}')
  fi
  tmp=$(mktemp)
  jq --arg bin "$MCP_BIN" --argjson env "$env_obj" '
    .["$schema"] //= "https://opencode.ai/config.json"
    | .mcp = (.mcp // {})
    | .mcp.slacker = ({type: "local", command: [$bin], enabled: true}
        + (if ($env | length) > 0 then {environment: $env} else {} end))
  ' "$cfg" >"$tmp" && mv "$tmp" "$cfg"
  echo "opencode: registered slacker -> $cfg"
  registered=1
else
  echo "opencode: not found, skipping"
fi

if [ "$registered" -eq 0 ]; then
  echo "error: neither claude nor opencode found on PATH; nothing registered." >&2
  exit 1
fi
