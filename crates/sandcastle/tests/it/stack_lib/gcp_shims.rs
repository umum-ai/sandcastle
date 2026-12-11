//! The doubles of the Google Cloud stand's tools on `PATH`, each logging its
//! calls and answering as the real tool's documented output formats do:
//! `gcloud` (its `value(...)` listings, tab-separated), `tofu` (`output
//! -raw`), `curl` (the bodies of the fake GitHub and serve, and the
//! storage JSON API's soft-deleted buckets, Cloud Monitoring's time
//! series), `bq` (the billing export), `crane` (ghcr's digests, a copy by
//! digest into Artifact Registry), `git` (the push of a stand branch, which
//! GitHub Actions builds into ghcr), `gh` (the run of that build) and the
//! `sandcastle` binary's `app-key`.

use super::*;

/// What `gcloud` answers, by the start of its arguments; a listing reads the
/// file `answers/<name>` (none: nothing listed).
const GCLOUD: &str = r#"
echo "$*" >>"$D/gcloud.log"
while IFS= read -r p; do [[ "$*" == $p ]] && { echo "ERROR: refused: $*" >&2; exit 1; }; done <"$D/fail"
answer() { cat "$D/answers/$1" 2>/dev/null || true; }
# Secret Manager answers only once its API is enabled (`services enable`
# adds each it names to the listing of `apis`), as Google refuses
# SERVICE_DISABLED; Cloud Storage too, once a test gives that listing (on by
# default in a project, it is off only where the listing lacks it)
[[ "$1" != secrets ]] || grep -qx secretmanager.googleapis.com "$D/answers/apis" 2>/dev/null ||
  { echo "ERROR: (gcloud.$1.$2) PERMISSION_DENIED: Secret Manager API has not been used in project before or it is disabled. reason: SERVICE_DISABLED" >&2; exit 1; }
[[ "$1" != storage || ! -f "$D/answers/apis" ]] || grep -qx storage.googleapis.com "$D/answers/apis" 2>/dev/null ||
  { echo "ERROR: (gcloud.$1.$2) HTTPError 403: Cloud Storage API has not been used in project before or it is disabled. reason: SERVICE_DISABLED" >&2; exit 1; }
# with `live`, a removal drops the lines whose field <n> (or its last
# segment) is <name> from the listing of <kind>
drop() { # kind n name
  [[ -f "$D/live" && -f "$D/answers/$1" ]] || return 0
  awk -F'\t' -v n="$2" -v x="$3" '{f = $n; sub(/.*\//, "", f)} $n != x && f != x' "$D/answers/$1" >"$D/answers/$1.new"
  mv "$D/answers/$1.new" "$D/answers/$1"
}
case "$*" in
  'auth print-access-token') cat "$D/token" ;;
  'auth print-access-token --impersonate-service-account='*) echo "ya29.as-${3#*=}" ;;
  'services list '*) answer apis ;;
  'run services list '*) answer services ;;
  'run jobs list '*) answer jobs ;;
  'scheduler jobs list '*) answer schedules ;;
  'storage buckets list '*) answer buckets ;;
  'artifacts repositories list '*) answer repositories ;;
  'secrets list '*) answer secrets ;;
  'iam service-accounts list '*) answer accounts ;;
  'logging views list '*) answer views ;;
  'resource-manager tags keys list '*) answer tags ;;
  'resource-manager tags values list '*) echo own ;;
  'resource-manager tags keys delete '*) set -- $*; drop tags 1 "${5#*/}" ;;
  'projects get-iam-policy '*--format=json*) answer policy | jq -Rn '{bindings: [inputs | split("\t") | {role: .[0], members: [.[1]]}]}' ;;
  'projects get-iam-policy '*) answer policy ;;
  'projects remove-iam-policy-binding '*) for a; do [[ "$a" != --member=* ]] || drop policy 2 "${a#--member=}"; done ;;
  'run services delete '* | 'run jobs delete '*) set -- $*; drop "$2" 1 "$4" ;;
  'scheduler jobs delete '*) set -- $*; drop schedules 1 "$4" ;;
  # a bucket's removal takes its objects (`objects/<bucket>/<path>`) with it
  'storage rm '*) set -- $*; b="${5#gs://}"; [[ -z "$b" ]] || rm -rf "$D/objects/$b"; drop buckets 1 "$b" ;;
  # a file copied to `objects/<bucket>/<path>` (stdin's, `-`, is not kept)
  'storage cp '*) set -- $*; [[ "$3" == - ]] || { mkdir -p "$(dirname "$D/objects/${4#gs://}")" && cp "$3" "$D/objects/${4#gs://}"; } ;;
  'secrets delete '*) set -- $*; drop secrets 1 "$3" ;;
  'iam service-accounts delete '*) set -- $*; drop accounts 1 "$4" ;;
  'logging views delete '*) set -- $*; drop views 1 "$4" ;;
  # an object of `objects/<bucket>/<path>`, else gcloud's refusal
  'storage cat gs://'*) set -- $*; cat "$D/objects/${3#gs://}" 2>/dev/null ||
    { echo "ERROR: (gcloud.storage.cat) The following URLs matched no objects or files: $3" >&2; exit 1; } ;;
  'run jobs executions list '*) answer executions ;;
  'projects describe '*) echo 123456789012 ;;
  'config get account') echo stand@example.com ;;
  'iam service-accounts describe '*uniqueId*) set -- $*; echo "id-${4%%@*}" ;;
  'services enable '*) shift 2; for a; do [[ "$a" == --* ]] || echo "$a" >>"$D/answers/apis"; done ;;
  # a secret the listing of `secrets` holds: its owner (the key's label)
  'secrets describe '*--format=*) set -- $*
    awk -F'\t' -v x="$3" '{f = $1; sub(/.*\//, "", f)} f == x {print $2; found = 1} END {exit !found}' "$D/answers/secrets" 2>/dev/null || exit 1 ;;
  # a bucket the listing of `buckets` holds: its owner (the key's label)
  'storage buckets describe '*--format=*) set -- $*
    awk -F'\t' -v x="${4#gs://}" '$1 == x {print $2; found = 1} END {exit !found}' "$D/answers/buckets" 2>/dev/null || exit 1 ;;
  'iam service-accounts describe '* | 'secrets describe '* | 'storage buckets describe '*) exit 1 ;;
  'artifacts repositories delete '*) set -- $*; rm -rf "$D/ar/$4"; drop repositories 1 "$4" ;;
  'artifacts docker images describe '*) set -- $*; cat "$D/ar/${5#*/*/}" 2>/dev/null || exit 1 ;;
  'builds list '*--region=global*) answer builds ;;
  'builds list '*--region=*) answer builds-regional ;;
  # serve runs no reconciler: only a pass of the reconcile job finds the seeded config
  'run jobs execute '*) touch "$D/reconciled-$EPIC_ID" ;;
  'builds list '*) answer builds ;;
  # the control repository's config, as the key wrote it
  'secrets versions add '*-control' '*)
    # another key's gcp-up.sh, once, while this one's config waits for its upload
    if [[ -f "$D/meanwhile" ]]; then
      other="$(cat "$D/meanwhile")" && rm "$D/meanwhile"
      EPIC_ID="$other" scripts/gcp-up.sh >/dev/null 2>"$D/meanwhile.err"; echo $? >"$D/meanwhile.code"
    fi
    for a; do [[ "$a" != --data-file=* ]] || cp "${a#--data-file=}" "$D/submitted-$EPIC_ID"; done ;;
esac
exit 0
"#;

/// `tofu output -raw <name>` prints the variable `<name>` of the key's last
/// applied `-var-file` where it sets one (the size outputs echo their
/// variables), else `outputs/<name>` (the module's default), its prefix the
/// running key's own (each start has its own cloud prefix); `apply` fails
/// while `tofu-fails` exists. Each call logs its command and its token to
/// `tofu-token.log`; an apply with an image swaps in `token-after-apply`.
const TOFU: &str = r#"
echo "$*" >>"$D/tofu.log"
echo "$2 $GOOGLE_OAUTH_ACCESS_TOKEN" >>"$D/tofu-token.log"
applied="$D/applied-$EPIC_ID.json"
case "$*" in
  *' output -raw '*)
    v="$(jq -r --arg n "${*: -1}" '.[$n] // empty | strings' "$applied" 2>/dev/null)"
    if [[ -n "$v" ]]; then printf %s "$v"; else
      sed "s/sc-e4edd498/sc-$(printf %s "$EPIC_ID" | sha256sum | cut -c1-8)/g" "$D/outputs/${*: -1}"
    fi ;;
  *' apply '*)
    [[ ! -f "$D/tofu-fails" ]] || exit 1
    for a; do [[ "$a" != -var-file=* ]] || cp "${a#-var-file=}" "$applied"; done
    # the code a root's drift applied
    [[ "$*" == *-var-file=* ]] || cp "${1#-chdir=}/main.tf" "$D/applied.tf"
    # gcloud refreshes its cached token while the second step's apply runs
    [[ "$*" != *-var=image=* || ! -f "$D/token-after-apply" ]] || mv "$D/token-after-apply" "$D/token" ;;
esac
"#;

/// `bq ls` (the project's datasets, a dataset's tables) and `bq query`
/// answer `answers/bq-datasets`, `answers/bq-tables-<dataset>` and
/// `answers/bq-query` (`--format=csv`: a header, then the rows, at most
/// `--max_rows`, 100 when it is not given, as `bq` does), failing where
/// there is none, as with no billing export or no right to read it.
const BQ: &str = r#"
echo "$*" >>"$D/bq.log"
case "$1" in
  ls) last="${*: -1}"; f=bq-datasets; [[ "$last" != *:* ]] || f="bq-tables-${last#*:}"
      cat "$D/answers/$f" 2>/dev/null || exit 1 ;;
  query) [[ -f "$D/answers/bq-query" ]] || exit 1
    max=100; for a; do [[ "$a" != --max_rows=* ]] || max="${a#--max_rows=}"; done
    head -n "$((max + 1))" "$D/answers/bq-query" ;;
  *) exit 2 ;;
esac
"#;

/// The fake GitHub's and serve's answers by the URL's path; logs the URL,
/// the arguments and what came on stdin (the body or a `-K -` config).
/// With `github`, the URL of a fake GitHub in the test's process, a request
/// for the stand's is made of it, and one for a `serve` on loopback is made
/// too, by the host's curl.
const CURL: &str = r#"
body="$(cat)"
url="${*: -1}"
echo "$url args: $* stdin: $body" >>"$D/curl.log"
printf '%q ' "$@" >>"$D/curl.argv" && echo >>"$D/curl.argv"
while IFS= read -r p; do [[ "$url" == $p ]] && exit 22; done <"$D/fail"
if [[ -f "$D/github" ]]; then
  to=""
  case "$url" in
    https://sc-*-github-*.run.app/*) to="$(cat "$D/github")/${url#https://*/}" ;;
    http://127.0.0.1:*) to="$url" ;;
  esac
  if [[ -n "$to" ]]; then
    PATH="${PATH//"$D/bin:"/}"
    exec curl "${@:1:$#-1}" "$to" < <(printf %s "$body")
  fi
fi
case "$url" in
  # the roots example's PRs, open since an earlier start, and their replies
  */repos/demo/platform/pulls'?'*) printf '[{"number":2},{"number":1}]\n200' ;;
  */repos/demo/platform/pulls/1) printf '{"number":1,"head":{"ref":"network-change"}}\n200' ;;
  */repos/demo/platform/pulls/2) printf '{"number":2,"head":{"ref":"network-app-change"}}\n200' ;;
  */repos/demo/platform/issues/*/comments'?'*) n="${url#*/issues/}"
    printf '[{"body":"approve it under the id `0123456789abcdef`\\n<!-- sandcastle-reply: roots-demo.%s.platform -->"}]\n200' "${n%%/*}" ;;
  https://storage.googleapis.com/storage/v1/b) cat "$D/answers/soft-deleted" 2>/dev/null || echo '{}' ;;
  */oauth/token) echo "{\"access_token\":\"sc-${body##*subject_token=}\",\"token_type\":\"Bearer\"}" ;;
  */v1/config) [[ -f "$D/reconciled-$EPIC_ID" ]] || { touch "$D/config-before-a-pass"; exit 22; }
    echo '{"current":null,"pending":{"id":"0123456789abcdef","commit":"c0","link":"l","problems":[]}}' ;;
  */v1/config/*) echo '{"id":"0123456789abcdef","commit":"c0"}' ;;
  # a seq's events, as `answers/logs` holds them; 404 before
  *'/logs?seq='*) cat "$D/answers/logs" 2>/dev/null || exit 22 ;;
  # the vCPU-seconds of `answers/monitoring`, the GiB-seconds of `answers/monitoring-memory`
  https://monitoring.googleapis.com/*) [[ ! -f "$D/monitoring-fails" ]] || exit 22
    m=monitoring; [[ "$*" != *memory/allocation_time* ]] || m=monitoring-memory
    cat "$D/answers/$m" 2>/dev/null || echo '{}' ;;
esac
"#;

/// `crane digest <ghcr image:tag>` answers `ghcr/<tag>`, else ghcr's
/// manifest unknown (refused while `ghcr-denied` exists, as ghcr refuses
/// an anonymous read of a private package); `crane copy <ghcr image@digest>
/// <image:tag>` makes the tag's image exist with that digest.
const CRANE: &str = r#"
echo "$* auth: $(cat "$DOCKER_CONFIG/config.json")" >>"$D/crane.log"
case "$1" in
  digest) [[ ! -f "$D/ghcr-denied" ]] || { echo "Error: GET https://ghcr.io/token: DENIED: requested access to the resource is denied" >&2; exit 1; }
    cat "$D/ghcr/${2##*:}" 2>/dev/null || { echo "Error: GET https://ghcr.io/v2/: MANIFEST_UNKNOWN: manifest unknown" >&2; exit 1; } ;;
  copy) ref="${3#*/*/}"; mkdir -p "$D/ar/${ref%%/*}" && echo "${2##*@}" >"$D/ar/$ref" ;;
  *) exit 2 ;;
esac
"#;

/// `git`: `status` answers `dirty` (none: a clean tree), `ls-remote` finds
/// the branch only while `stand-branch` exists, `push origin
/// HEAD:refs/heads/stand/<tag>` has GitHub Actions build ghcr's `<tag>` (its
/// digest the tag's own), refused as without a credential while
/// `push-refused` exists; the rest is the real git's, which reads the
/// repository `tree` names ([`Shims::tree`]), else this one.
const GIT: &str = r#"
case "$1" in
  status) cat "$D/dirty" 2>/dev/null; exit 0 ;;
  ls-remote) echo "$*" >>"$D/git.log"; [[ -f "$D/stand-branch" ]] || exit 2; echo "0123 ${*: -1}"; exit 0 ;;
  push) echo "$*" >>"$D/git.log"; tag="${3##*/}"
    [[ ! -f "$D/push-refused" ]] || { echo "fatal: could not read Username for 'https://github.com': No such device or address" >&2; exit 128; }
    # gcloud refreshes its cached token while GitHub Actions builds
    [[ ! -f "$D/token-after-build" ]] || mv "$D/token-after-build" "$D/token"
    mkdir -p "$D/ghcr" && echo "sha256:$(printf %s "$tag" | sha256sum | cut -c1-64)" >"$D/ghcr/$tag"; exit 0 ;;
esac
[[ ! -f "$D/tree" ]] || set -- -C "$(cat "$D/tree")" "$@"
IFS=: read -ra dirs <<<"$PATH"
for d in "${dirs[@]}"; do [[ "$d" == "$D/bin" || ! -x "$d/git" ]] || exec "$d/git" "$@"; done
exit 127
"#;

/// `gh run list` (its `--jq` applied) gives the status and URL of the
/// Actions run of the image's build: `answers/gh-run` (empty: none), else
/// one in progress; while `gh-blind` exists it fails, as without a
/// credential, and GitHub Actions builds ghcr's `<tag>` of its `--branch`.
const GH: &str = r#"
echo "$*" >>"$D/gh.log"
[[ "$1 $2" == 'run list' ]] || exit 2
if [[ -f "$D/gh-blind" ]]; then
  a="$*" && tag="${a##*--branch stand/}" && tag="${tag%% *}"
  mkdir -p "$D/ghcr" && echo "sha256:$(printf %s "$tag" | sha256sum | cut -c1-64)" >"$D/ghcr/$tag"; exit 4
fi
cat "$D/answers/gh-run" 2>/dev/null || echo in_progress https://github.com/umum-ai/sandcastle/actions/runs/1
"#;

/// `sleep` returns at once: a wait of the scripts passes no real time.
const SLEEP: &str = r#"echo "$*" >>"$D/sleep.log""#;

/// `sandcastle app-key --data <dir>`: the private key there, the public
/// key on stdout.
const SANDCASTLE: &str = r#"
[[ "$1 $2" == 'app-key --data' ]] || exit 2
printf 'the-shims-app-key\n' >"$3/github-app-key"
printf 'the-shims-public-key\n'
"#;

/// The bootstrap's outputs for the prefix of A and B.
pub(super) const OUTPUTS: [(&str, &str); 23] = [
    (
        "public_url",
        "https://sc-e4edd498-serve-123456789012.europe-west1.run.app",
    ),
    (
        "instance_repository",
        "europe-west1-docker.pkg.dev/fixmate-r0/sc-e4edd498-instance",
    ),
    ("source_bucket", "sc-e4edd498-source-123456789012"),
    (
        "builder_account",
        "sc-e4edd498-builder@fixmate-r0.iam.gserviceaccount.com",
    ),
    (
        "deployer_account",
        "sc-e4edd498-deployer@fixmate-r0.iam.gserviceaccount.com",
    ),
    ("store_bucket", "sc-e4edd498-store-123456789012"),
    ("app_key_secret", "sc-e4edd498-github-app-key"),
    (
        "runtime_account",
        "sc-e4edd498-runtime@fixmate-r0.iam.gserviceaccount.com",
    ),
    ("state_bucket", "sc-e4edd498-state-123456789012"),
    (
        "images_repository",
        "europe-west1-docker.pkg.dev/fixmate-r0/sc-e4edd498-images",
    ),
    ("converge_job", "sc-e4edd498-converge"),
    ("reconcile_job", "sc-e4edd498-reconcile"),
    ("scheduler_job", "sc-e4edd498-tick"),
    ("serve_cpu", "1"),
    ("serve_memory", "512Mi"),
    ("reconcile_cpu", "1"),
    ("reconcile_memory", "512Mi"),
    ("converge_cpu", "1"),
    ("converge_memory", "1Gi"),
    ("roots_job", "sc-e4edd498-roots"),
    (
        "roots_account",
        "sc-e4edd498-roots@fixmate-r0.iam.gserviceaccount.com",
    ),
    ("roots_cpu", "1"),
    ("roots_memory", "1Gi"),
];

/// A state directory and a directory of the shims, which log to it.
pub(super) struct Shims {
    pub(super) dir: tempfile::TempDir,
}

impl Shims {
    /// While the next gcp-up.sh uploads its control repository's config,
    /// the gcp-up.sh of `other` runs to its end (once).
    pub(super) fn meanwhile(&self, other: &str) {
        std::fs::write(self.dir.path().join("meanwhile"), other).unwrap();
    }

    /// The control repository's main config `id`'s gcp-up.sh uploaded, as
    /// it was when the upload began.
    pub(super) fn submitted(&self, id: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(format!("submitted-{id}"))).unwrap()
    }

    /// The digests Artifact Registry holds in the repository `name` (its
    /// last segment), by `<image>:<tag>`.
    pub(super) fn images(&self, name: &str) -> std::collections::BTreeMap<String, String> {
        let dir = self.dir.path().join("ar").join(name);
        let Ok(entries) = std::fs::read_dir(dir) else {
            return std::collections::BTreeMap::default();
        };
        entries
            .map(|e| {
                let e = e.unwrap();
                let digest = std::fs::read_to_string(e.path()).unwrap();
                (
                    e.file_name().into_string().unwrap(),
                    digest.trim().to_owned(),
                )
            })
            .collect()
    }

    /// `gcloud auth print-access-token` prints `token` (nothing when empty).
    pub(super) fn new(token: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for sub in ["bin", "answers", "outputs"] {
            std::fs::create_dir(d.join(sub)).unwrap();
        }
        std::fs::write(d.join("token"), token).unwrap();
        std::fs::write(d.join("fail"), "").unwrap();
        for (name, value) in OUTPUTS {
            std::fs::write(d.join("outputs").join(name), value).unwrap();
        }
        for (name, text) in [
            ("gcloud", GCLOUD),
            ("tofu", TOFU),
            ("curl", CURL),
            ("crane", CRANE),
            ("git", GIT),
            ("gh", GH),
            ("bq", BQ),
            ("sleep", SLEEP),
            ("sandcastle", SANDCASTLE),
        ] {
            let path = d.join("bin").join(name);
            let script = format!("#!/usr/bin/env bash\nD='{}'\n{text}", d.display());
            std::fs::write(&path, script).unwrap();
            let mode = std::os::unix::fs::PermissionsExt::from_mode(0o755);
            std::fs::set_permissions(&path, mode).unwrap();
        }
        Self { dir }
    }

    /// What `gcloud` lists for `name` (`apis`, a kind of `GCP_KINDS`,
    /// `policy`): `value(...)` lines, tab-separated.
    pub(super) fn answer(&self, name: &str, lines: &str) {
        std::fs::write(self.dir.path().join("answers").join(name), lines).unwrap();
    }

    /// From now on a removal by `gcloud` drops what it removed from the
    /// listings, as the cloud would.
    pub(super) fn live(&self) {
        std::fs::write(self.dir.path().join("live"), "").unwrap();
    }

    /// ghcr refuses every read, as of a private package.
    pub(super) fn ghcr_denied(&self) {
        std::fs::write(self.dir.path().join("ghcr-denied"), "").unwrap();
    }

    /// The branch `stand/<tag>` is on origin (`git ls-remote` finds it).
    pub(super) fn stand_branch(&self) {
        std::fs::write(self.dir.path().join("stand-branch"), "").unwrap();
    }

    /// `gh` finds no run, as with no credential for GitHub, while GitHub
    /// Actions builds the image it is asked about.
    pub(super) fn gh_blind(&self) {
        std::fs::write(self.dir.path().join("gh-blind"), "").unwrap();
    }

    /// `git push` is refused, as with no credential for GitHub.
    pub(super) fn push_refused(&self) {
        std::fs::write(self.dir.path().join("push-refused"), "").unwrap();
    }

    /// `git status` reports `lines` (porcelain) as uncommitted.
    pub(super) fn dirty(&self, lines: &str) {
        std::fs::write(self.dir.path().join("dirty"), lines).unwrap();
    }

    /// The commit whose files the image's tag names is HEAD of the git
    /// repository `repo`, in place of this one's.
    pub(super) fn tree(&self, repo: &std::path::Path) {
        std::fs::write(self.dir.path().join("tree"), repo.to_str().unwrap()).unwrap();
    }

    /// `gcloud` fails each call whose arguments, and `curl` each whose URL,
    /// match the glob `pattern`.
    pub(super) fn fail(&self, pattern: &str) {
        let file = self.dir.path().join("fail");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(file, format!("{text}{pattern}\n")).unwrap();
    }

    /// Runs `script` in the repository as `EPIC_ID` `id` in the project
    /// `project` (unset for `None`): its code, stdout and stderr.
    pub(super) fn run(
        &self,
        id: &str,
        project: Option<&str>,
        script: &str,
    ) -> (i32, String, String) {
        let bin = self.dir.path().join("bin");
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let mut bash = Command::new("bash");
        bash.arg("-c")
            .arg(format!("set -euo pipefail; {script}"))
            .current_dir(ROOT)
            .env("PATH", path)
            .env("XDG_STATE_HOME", self.dir.path())
            .env("EPIC_ID", id)
            .env("SANDCASTLE_BIN", bin.join("sandcastle"))
            .env_remove("GOOGLE_OAUTH_ACCESS_TOKEN")
            .env_remove("SANDCASTLE_GCP_TEST_PROJECT");
        if let Some(project) = project {
            bash.env("SANDCASTLE_GCP_TEST_PROJECT", project);
        }
        let out = bash.output().unwrap();
        let text = |b: Vec<u8>| String::from_utf8(b).unwrap().trim().to_owned();
        (
            out.status.code().unwrap(),
            text(out.stdout),
            text(out.stderr),
        )
    }

    /// Runs `script` after stack-lib.sh and gcp.sh in `fixmate-r0`.
    pub(super) fn lib(&self, id: &str, script: &str) -> String {
        let (code, out, err) = self.run(
            id,
            Some("fixmate-r0"),
            &format!("source scripts/stack-lib.sh; source scripts/stack-lib/gcp.sh; {script}"),
        );
        assert_eq!(code, 0, "{err}");
        out
    }

    /// The calls of `tool` (`gcloud`, `tofu`, `curl`, `crane`, `git`, `gh`),
    /// one per line.
    pub(super) fn log(&self, tool: &str) -> String {
        std::fs::read_to_string(self.dir.path().join(format!("{tool}.log"))).unwrap_or_default()
    }

    /// The stand's directory of `id` in `project`.
    pub(super) fn stand(&self, project: &str, id: &str) -> std::path::PathBuf {
        self.dir
            .path()
            .join("sandcastle/gcp")
            .join(project)
            .join(id)
    }
}
