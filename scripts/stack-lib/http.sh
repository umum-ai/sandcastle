# A part of scripts/stack-lib.sh, which sources it: HTTP, the token exchange
# and the comments of the demo accounts.

# HTTP over bash's /dev/tcp: no client to install, and a token never shows in
# a process's arguments. Succeeds when the answer is 200 and, given a needle,
# its body holds it (an empty needle: any body); gives up at the deadline.
# A bare port is one on 127.0.0.1. http_is: the same for another status.
http_ok() { http_is 200 "$@"; }
http_is() { # status port|host:port needle request-command...
  local want="$1" left=$((deadline - SECONDS)) line code at="$2"
  shift
  ((left > 0)) || return 1
  [[ "$at" == *:* ]] || at="127.0.0.1:$at"
  { exec 3<>"/dev/tcp/${at%:*}/${at##*:}"; } 2>/dev/null || return 1
  "${@:3}" >&3
  read -r -t "$left" _ code _ <&3 || code=""
  if [[ "$code" == 200 && -n "$2" ]]; then
    code=""
    while left=$((deadline - SECONDS)) && ((left > 0)) && read -r -t "$left" line <&3; do
      [[ "$line" == *"$2"* ]] && code=200 && break
    done
  fi
  exec 3<&-
  [[ "$code" == "$want" ]]
}
get() { printf 'GET %s HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n' "$1"; }
tools_list() {
  local body='{"jsonrpc":"2.0","id":1,"method":"tools/list","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"stack-up","version":"0"},"io.modelcontextprotocol/clientCapabilities":{}}}}'
  printf 'POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMcp-Protocol-Version: 2026-07-28\r\nMcp-Method: tools/list\r\nContent-Length: %s\r\n\r\n%s' \
    "${#body}" "$body"
}
# Whether the stand answers, judged without any token (the printed one
# expires, and its account may be out of allow): the fake GitHub serves
# demo/hello, serve's health answers, and /mcp answers (its 401 challenge to a
# call without a token counts).
ready() { # github-port serve-port
  http_ok "$1" "" get /repos/demo/hello &&
    http_ok "$2" "" get /v1/health &&
    http_is 401 "$2" "" tools_list
}

# Exchanges the GitHub token <token> at the stand's POST /oauth/token (RFC
# 8693, $SANDCASTLE_URL) and prints the Sandcastle access_token alone; on an
# OAuth error, or no answer, prints no token, says why on stderr and fails.
# Bash builtins only: it runs in an empty environment, and the GitHub token
# goes only into the request.
exchange() { # github-token
  if (($# != 1)) || [[ -z "$1" ]]; then
    echo "exchange: give one GitHub token" >&2
    return 2
  fi
  token_request exchange "grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Atoken-exchange&subject_token_type=urn%3Aietf%3Aparams%3Aoauth%3Atoken-type%3Aaccess_token&subject_token=$(urlencode "$1")"
}
# Redeems the code <code> of a demo client (its id, by default demo-client;
# the redirect URI of the demo page and the verifier of the printed
# authorization URLs) at the stand's POST /oauth/token and prints two lines,
# access_token=<token> and refresh_token=<token>; on an OAuth error, or no
# answer, prints no token, says why (the error's code first) on stderr and
# fails. Bash builtins only, as exchange.
redeem() { # code [client-id]
  if (($# < 1 || $# > 2)) || [[ -z "$1" ]]; then
    echo "redeem: give a code, as the demo page shows it, and the client's id (default $DEMO_CLIENT)" >&2
    return 2
  fi
  token_request redeem "grant_type=authorization_code&code=$(urlencode "$1")&client_id=$(urlencode "${2:-$DEMO_CLIENT}")&redirect_uri=$(urlencode "$(redirect_uri "$SANDCASTLE_GITHUB_URL")")&code_verifier=$(urlencode "$SANDCASTLE_CODE_VERIFIER")" pair
}
# Refreshes with the refresh token <token> of a demo client (its id, by
# default demo-client) at the stand's POST /oauth/token and prints the new
# pair as redeem does; fails as redeem does.
refresh() { # refresh-token [client-id]
  if (($# < 1 || $# > 2)) || [[ -z "$1" ]]; then
    echo "refresh: give a refresh token and the client's id (default $DEMO_CLIENT)" >&2
    return 2
  fi
  token_request refresh "grant_type=refresh_token&refresh_token=$(urlencode "$1")&client_id=$(urlencode "${2:-$DEMO_CLIENT}")" pair
}
# POSTs the form <body> to the stand's /oauth/token and prints the
# access_token of a 200 alone, or with `pair` the lines access_token=<token>
# and refresh_token=<token>; else says why, as <name>, and fails.
token_request() { # name body [pair]
  local name="$1" body="$2" pair="${3:-}" at="${SANDCASTLE_URL#http://}" code line json="" re='"access_token":"([^"]+)"' access
  local re_refresh='"refresh_token":"([^"]+)"' re_error='"error":"([^"]+)"'
  at="${at%%/*}"
  { exec 3<>"/dev/tcp/${at%:*}/${at##*:}"; } 2>/dev/null || {
    echo "$name: $SANDCASTLE_URL does not answer" >&2
    return 1
  }
  printf 'POST /oauth/token HTTP/1.1\r\nHost: %s\r\nContent-Type: application/x-www-form-urlencoded\r\nAccept: application/json\r\nConnection: close\r\nContent-Length: %s\r\n\r\n%s' \
    "$at" "${#body}" "$body" >&3
  read -r -t 10 _ code _ <&3 || code=""
  while IFS= read -r -t 10 line <&3 && [[ -n "${line%$'\r'}" ]]; do :; done
  IFS= read -r -d '' -t 10 json <&3 || true # the body, to the end of the connection
  exec 3<&-
  if [[ "$code" == 200 && "$json" =~ $re ]]; then
    access="${BASH_REMATCH[1]}"
    if [[ -z "$pair" ]]; then
      echo "$access"
      return 0
    elif [[ "$json" =~ $re_refresh ]]; then
      printf 'access_token=%s\nrefresh_token=%s\n' "$access" "${BASH_REMATCH[1]}"
      return 0
    fi
  fi
  if [[ "$json" =~ $re_error ]]; then
    echo "$name: ${BASH_REMATCH[1]} (${code:-no answer} from $SANDCASTLE_URL/oauth/token): $json" >&2
  else
    echo "$name: ${code:-no answer} from $SANDCASTLE_URL/oauth/token: $json" >&2
  fi
  return 1
}
# The fake GitHub's token of <account>: a demo account's or the demo bot's
# (Sandcastle's own bot has none: it writes with installation tokens alone).
account_token() { # account
  case "$1" in
    demo-agent) echo "$GITHUB_TOKEN_ALLOWED" ;;
    demo-outsider) echo "$GITHUB_TOKEN_DENIED" ;;
    "$APPROVER") echo "$GITHUB_TOKEN_APPROVER" ;;
    "$READER") echo "$GITHUB_TOKEN_READER" ;;
    "$DEMO_BOT") echo "$DEMO_BOT_TOKEN" ;;
    *) return 1 ;;
  esac
}
# Posts <body> as <account>'s comment on the demo issue or pull request
# <number> of ISSUE_REPO, or of the repository of <owner>/<repo>#<number>,
# through the fake GitHub's API (as GitHub's POST
# /repos/{owner}/{repo}/issues/{number}/comments), or with `edit
# <comment-id>` replaces that comment's body (its author only; PATCH
# /repos/{owner}/{repo}/issues/comments/{comment_id}), and prints the
# comment's JSON (its id among it); on a refusal, or no answer, says the
# status and the answer on stderr and fails. Bash builtins only, as exchange.
comment() { # account [<owner>/<repo>#]<number>|edit <comment-id> body
  local method=POST path token body out code json
  if [[ "${2:-}" == edit && $# == 4 ]]; then
    method=PATCH path="/repos/$ISSUE_REPO/issues/comments/$3" body="$4"
  elif [[ $# == 3 && "$2" =~ ^(([A-Za-z0-9_-][A-Za-z0-9._-]*/[A-Za-z0-9_-][A-Za-z0-9._-]*)#)?([0-9]+)$ ]]; then
    path="/repos/${BASH_REMATCH[2]:-$ISSUE_REPO}/issues/${BASH_REMATCH[3]}/comments" body="$3"
  else
    echo "comment: give an account, an issue or pull request number of $ISSUE_REPO ($ISSUES $PULLS), or <owner>/<repo>#<number>, and a body, or an account, edit, a comment id and a body" >&2
    return 2
  fi
  token="$(account_token "$1")" || {
    echo "comment: $1 is none of demo-agent, demo-outsider, $APPROVER, $READER, $DEMO_BOT" >&2
    return 2
  }
  out="$(github_api "$method" "$path" "$token" "{\"body\":$(json_string "$body")}")" || {
    echo "comment: $SANDCASTLE_GITHUB_URL does not answer" >&2
    return 1
  }
  code="${out%%$'\n'*}" json="${out#*$'\n'}"
  if [[ "$code" == 20[01] ]]; then
    echo "$json"
    return 0
  fi
  echo "comment: ${code:-no answer} from $SANDCASTLE_GITHUB_URL$path: $json" >&2
  return 1
}
# <method> <path> of the fake GitHub's API at SANDCASTLE_GITHUB_URL, with the
# bearer token <token> and the JSON <body> when given: prints the answer's
# status (empty when none came in 10s) on a line, then its body; fails when
# nothing listens there. Bash builtins only, as exchange.
github_api() { # method path [token] [body]
  local LC_ALL=C body="${4:-}" auth="" at code line json=""
  [[ -z "${3:-}" ]] || auth="Authorization: Bearer $3"$'\r\n'
  at="${SANDCASTLE_GITHUB_URL#http://}"
  at="${at%%/*}"
  { exec 3<>"/dev/tcp/${at%:*}/${at##*:}"; } 2>/dev/null || return 1
  printf '%s %s HTTP/1.1\r\nHost: %s\r\n%sContent-Type: application/json\r\nAccept: application/vnd.github+json\r\nConnection: close\r\nContent-Length: %s\r\n\r\n%s' \
    "$1" "$2" "$at" "$auth" "${#body}" "$body" >&3
  read -r -t 10 _ code _ <&3 || code=""
  while IFS= read -r -t 10 line <&3 && [[ -n "${line%$'\r'}" ]]; do :; done
  IFS= read -r -d '' -t 10 json <&3 || true # the body, to the end of the connection
  exec 3<&-
  printf '%s\n%s' "$code" "$json"
}
# A JSON string of <text>, byte by byte (UTF-8 passes as it is).
json_string() { # text
  local LC_ALL=C s="$1" out="" c i
  for ((i = 0; i < ${#s}; i++)); do
    c="${s:i:1}"
    case "$c" in
      '"') out+='\"' ;;
      '\') out+='\\' ;;
      $'\n') out+='\n' ;;
      $'\t') out+='\t' ;;
      $'\r') out+='\r' ;;
      *) [[ "$c" > $'\x1f' ]] || printf -v c '\\u%04x' "'$c"; out+="$c" ;;
    esac
  done
  printf '"%s"' "$out"
}
# Percent-encodes a form value byte by byte.
urlencode() { # value
  local LC_ALL=C s="$1" out="" c i
  for ((i = 0; i < ${#s}; i++)); do
    c="${s:i:1}"
    case "$c" in
      [A-Za-z0-9._~-]) out+="$c" ;;
      *) printf -v c '%%%02X' "'$c" && out+="$c" ;;
    esac
  done
  printf '%s' "$out"
}
port_of() { local p="${1#http://127.0.0.1:}"; echo "${p%%/*}"; }
