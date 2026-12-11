terraform {
  required_version = ">= 1.13"
  required_providers {
    google = {
      source  = "hashicorp/google"
      version = "~> 7.0"
    }
    random = {
      source  = "hashicorp/random"
      version = "~> 3.7"
    }
  }
}

# default_labels puts var.labels on every resource that takes labels.
provider "google" {
  project        = var.project
  region         = var.region
  default_labels = var.labels
}
