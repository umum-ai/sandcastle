variable "project" {
  description = "The Google Cloud project of the instance."
  type        = string
}

variable "region" {
  description = "The region of the instance's Cloud Run, buckets and repositories."
  type        = string
  default     = "europe-west1"
}

variable "prefix" {
  description = "The start of every name the module creates, e.g. sc-1a2b3c4d."
  type        = string
  validation {
    # a service account id takes 6-30 characters: the longest is <prefix>-deployer
    condition     = can(regex("^[a-z][a-z0-9-]{1,20}$", var.prefix))
    error_message = "prefix: 2-21 characters of a-z, 0-9 and -, starting with a letter."
  }
}

variable "labels" {
  description = "The labels of every resource that takes labels; a service account carries them as its description (k=v, comma-separated)."
  type        = map(string)
  default     = {}
}

variable "image" {
  description = "The sandcastle image by digest (...@sha256:...); null in the first step, which creates no Cloud Run service or job."
  type        = string
  default     = null
  validation {
    condition     = var.image == null || can(regex("@sha256:[0-9a-f]{64}$", var.image))
    error_message = "image: an image by digest, <repository>@sha256:<64 hex>."
  }
}

variable "github_url" {
  description = "The GitHub REST API's base URL (settings github.url)."
  type        = string
}

variable "github_web" {
  description = "GitHub's web base URL (settings github.web)."
  type        = string
}

variable "github_client_id" {
  description = "The GitHub App's client id (settings github.client_id)."
  type        = string
}

variable "github_bot" {
  description = "The GitHub App's bot login, <app-slug>[bot] (settings github.bot)."
  type        = string
}

variable "clients" {
  description = "The OAuth clients pre-registered for the authorization code flow (settings clients)."
  type = list(object({
    id            = string
    name          = string
    redirect_uris = list(string)
  }))
  default = []
}

variable "allow_http_client_ids" {
  description = "Whether a client id may be a plain http:// URL of its metadata document (settings allow_http_client_ids)."
  type        = bool
  default     = false
}

variable "control_repo" {
  description = "The control repository, owner/name (settings control.repo)."
  type        = string
}

variable "control_path" {
  description = "The config file's path in the control repository (settings control.path)."
  type        = string
}

variable "approvers" {
  description = "serve's SANDCASTLE_APPROVERS: the GitHub logins of the approvers."
  type        = string
}

variable "env_secrets" {
  description = "The adopter's Secret Manager secrets in var.project (their ids) that a staging's env_secrets may name: the deployer reads their values, serve their metadata. The module makes none of them; the instance's own secrets are refused (identities.tf)."
  type        = list(string)
  default     = []
  validation {
    condition     = alltrue([for s in var.env_secrets : can(regex("^[A-Za-z0-9_-]{1,255}$", s))])
    error_message = "env_secrets: each a secret id, 1-255 characters of letters, digits, _ and -."
  }
}

variable "build_secrets" {
  description = "The adopter's Secret Manager secrets in var.project (their ids) that a config's build_secrets may name: the builder reads their values, the deployer and serve their metadata. The module makes none of them; the instance's own secrets are refused (identities.tf)."
  type        = list(string)
  default     = []
  validation {
    condition     = alltrue([for s in var.build_secrets : can(regex("^[A-Za-z0-9_-]{1,255}$", s))])
    error_message = "build_secrets: each a secret id, 1-255 characters of letters, digits, _ and -."
  }
}

variable "read_state" {
  description = "The shared states a config's read_state may name, each gs://<bucket>/<prefix> (the gcs backend's <prefix>/default.tfstate): serve and the deployer read that object alone (read_state.tf). A bucket of the instance's own is refused."
  type        = list(string)
  default     = []
  validation {
    condition = alltrue([for s in var.read_state :
      can(regex("^gs://[a-z0-9][a-z0-9._-]{1,61}[a-z0-9](/[^/\"\\\\]+)+$", s)) && !can(regex("/\\.\\.?(/|$)", s))
    ])
    error_message = "read_state: each gs://<bucket>/<prefix>, a bucket's name and /-separated segments, none empty, . or .., with no \" or \\."
  }
}

variable "root_states" {
  description = "The states of the long-lived roots, each gs://<bucket>/<prefix> (the gcs backend's bucket and prefix): the roots identity reads and writes everything under <prefix>/, the backend's lock included (roots.tf). A bucket of the instance's own and a read_state source inside one are refused."
  type        = list(string)
  default     = []
  validation {
    condition = alltrue([for s in var.root_states :
      can(regex("^gs://[a-z0-9][a-z0-9._-]{1,61}[a-z0-9](/[^/\"\\\\]+)+$", s)) && !can(regex("/\\.\\.?(/|$)", s))
    ])
    error_message = "root_states: each gs://<bucket>/<prefix>, a bucket's name and /-separated segments, none empty, . or .., with no \" or \\, no / at the end."
  }
}

variable "github_app_id" {
  description = "The GitHub App's id."
  type        = string
  sensitive   = true
}

variable "github_app_key" {
  description = "The GitHub App's private key, RSA in PEM: PKCS#1, as GitHub gives it, or PKCS#8."
  type        = string
  sensitive   = true
}

variable "github_app_client_secret" {
  description = "The GitHub App's client secret."
  type        = string
  sensitive   = true
}

variable "github_webhook_secret" {
  description = "The secret GitHub signs webhook deliveries with."
  type        = string
  sensitive   = true
}

variable "link_password" {
  description = "The password a link to full output asks for, over HTTP Basic under any user name; null: links open without one."
  type        = string
  default     = null
  sensitive   = true
  validation {
    # serve does not start on an empty one
    condition     = var.link_password == null ? true : trimspace(var.link_password) != ""
    error_message = "link_password: not empty; leave it out (null) for links that open without a password."
  }
}

# The sizes, as Cloud Run takes them (a CPU such as 1 or 1000m, a memory such
# as 512Mi or 1Gi); the stand overrides each from SANDCASTLE_GCP_<SIZE>, the
# roots job's always.

variable "serve_cpu" {
  description = "serve's vCPU."
  type        = string
  default     = "1"
}

variable "serve_memory" {
  description = "serve's memory."
  type        = string
  default     = "512Mi"
}

variable "reconcile_cpu" {
  description = "The reconcile job's vCPU."
  type        = string
  default     = "1"
}

variable "reconcile_memory" {
  description = "The reconcile job's memory."
  type        = string
  default     = "512Mi"
}

variable "converge_cpu" {
  description = "The converge job's vCPU."
  type        = string
  default     = "1"
}

variable "converge_memory" {
  description = "The converge job's memory: an execution waits on Cloud Build and runs tofu with the google provider."
  type        = string
  default     = "1Gi"
}

variable "roots_cpu" {
  description = "The roots job's vCPU; null: the converge job's."
  type        = string
  default     = null
}

variable "roots_memory" {
  description = "The roots job's memory; null: the converge job's."
  type        = string
  default     = null
}
