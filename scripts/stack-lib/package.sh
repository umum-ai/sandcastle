# A part of scripts/stack-lib.sh, which sources it: the stand's private
# package, which the demo's web service fetches at its build with the build
# secret pkg_token (the config's build_secrets: {pkg_token: PKG_TOKEN}).

# The package's server: one container per EPIC_ID of busybox's httpd,
# labelled with the instance, so that stack-down removes it with the
# instance's other labelled objects. It serves PACKAGE_FILE's content (made
# once per stand, random) at /package.txt behind HTTP basic auth, user pkg,
# its password the token PKG_TOKEN of the instance's env file (env_secret);
# both reach the container in its environment, never in its arguments. Its
# port is published on every address of the daemon's host, so that a build
# reaches it at the publish host (package_host), never at the loopback of
# the stand's machine, which no build's container shares.
PACKAGE_NAME="sandcastle-package-$EPIC_ID"
PACKAGE_IMAGE=mirror.gcr.io/library/busybox:1.37
PACKAGE_FILE="$STACK_DIR/package.txt"
PKG_TOKEN=pkg-token
package_run() { # host-port, empty: one the daemon picks
  (
    export PKG_TOKEN_VALUE PACKAGE
    PKG_TOKEN_VALUE="$(env_value "$PKG_TOKEN")" && PACKAGE="$(cat "$PACKAGE_FILE")" || exit 1
    stand_docker run -d --name "$PACKAGE_NAME" --label "$INSTANCE_LABEL" --restart unless-stopped \
      -e PKG_TOKEN_VALUE -e PACKAGE -p "${1:+$1:}8080" "$PACKAGE_IMAGE" sh -c \
      'mkdir -p /www && echo "$PACKAGE" >/www/package.txt && echo "/:pkg:$PKG_TOKEN_VALUE" >/etc/httpd.conf && exec httpd -f -p 8080 -h /www -c /etc/httpd.conf' >/dev/null
  )
}
package_port() { stand_docker port "$PACKAGE_NAME" 8080/tcp | sed -n 's/^0\.0\.0\.0:\([0-9]*\)$/\1/p' | head -n 1; }

# Where a build reaches the daemon's published ports: the publish host,
# unless it names this machine's loopback, which a build's container does
# not reach; then the gateway of docker's bridge network, the daemon's host.
package_host() { # publish-host
  case "$1" in
    localhost | 127.* | ::1 | "[::1]") stand_docker network inspect bridge -f '{{(index .IPAM.Config 0).Gateway}}' ;;
    *) echo "$1" ;;
  esac
}

# Starts the package's server of a fresh stand, its token and content made
# first, and prints the package's URL for the publish host <host>, which
# the stand's config gives web as the build arg PKG_URL: a port the daemon
# picks, then the container created again bound to it, so that its restart
# (with the daemon's) keeps the address the config holds. Fails at the
# first step that fails.
package_up() { # publish-host
  local host port
  env_secret "$PKG_TOKEN" && [[ -n "$(env_value "$PKG_TOKEN")" ]] || return 1
  [[ -s "$PACKAGE_FILE" ]] || { od -An -N16 -tx1 /dev/urandom | tr -d ' \n' >"$PACKAGE_FILE"; } || return 1
  host="$(package_host "$1")" && [[ -n "$host" ]] || return 1
  package_run "" && port="$(package_port)" && [[ -n "$port" ]] &&
    stand_docker rm -f "$PACKAGE_NAME" >/dev/null && package_run "$port" || return 1
  echo "http://$host:$port/package.txt"
}
