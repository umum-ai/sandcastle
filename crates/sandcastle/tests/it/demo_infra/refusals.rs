//! Expected trust failures for the stand fixtures, checked through the real handler.

pub(super) const STACK: [(&str, &str); 5] = [
    (
        "remote-module",
        "stack/remote.tf: module \"remote\" has the source \
         \"git::https://github.com/demo/modules.git//notice?ref=v1\": its ref must be a full \
         commit SHA (?ref=<40 hex digits> and no other parameter), not a branch, a tag or \
         a short SHA",
    ),
    (
        "escaping-module",
        "stack/escaping.tf: module \"escaping\" has the source \"../../outside\", which leaves \
         the repository",
    ),
    (
        "remote-unlisted",
        "stack/remote.tf: module \"banner\" has the source \
         \"github.com/demo/unlisted//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9\": \
         the repository demo/unlisted is not in repos, so no module is fetched from it",
    ),
    (
        "remote-registry",
        "stack/remote.tf: module \"banner\" has the source \"terraform-aws-modules/vpc/aws\": \
         only a local source (./…, ../…) or a GitHub git source pinned to a full commit \
         SHA is accepted: \
         git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or \
         github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>",
    ),
    (
        "remote-other-host",
        "stack/remote.tf: module \"banner\" has the source \
         \"git::https://gitlab.com/demo/modules.git//banner?ref=e8efb9872c480e38a336180aa1ca138f06f706f9\": \
         only a local source (./…, ../…) or a GitHub git source pinned to a full commit \
         SHA is accepted: \
         git::https://github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA> or \
         github.com/<owner>/<repo>[.git][//<dir>]?ref=<commit SHA>",
    ),
];

pub(super) const WEB: [(&str, &str); 2] = [
    (
        "escaping-module",
        "the service web (demo/web): deploy/escaping.tf: module \"outside\" has the source \
         \"../../outside\", which leaves the repository",
    ),
    (
        "remote-module",
        "the service web (demo/web): deploy/remote.tf: module \"remote\" has the source \
         \"git::https://github.com/demo/modules.git//page?ref=v1\": its ref must be a full \
         commit SHA (?ref=<40 hex digits> and no other parameter), not a branch, a tag or \
         a short SHA",
    ),
];
