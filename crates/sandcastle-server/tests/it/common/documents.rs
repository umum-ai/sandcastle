//! The fetcher double of client metadata documents.

use std::{collections::BTreeMap, sync::Mutex};

use async_trait::async_trait;
use sandcastle_core::providers::Documents;

/// What the fetch of a client's metadata document answers.
#[derive(Debug, Clone)]
#[allow(
    dead_code,
    reason = "only the server's tests construct its variants; the CLI's tests, which include this file, do not"
)]
pub enum Fetched {
    Body(Vec<u8>),
    Fails(String),
    /// No answer, ever: the fetch stays pending.
    Pending,
}

/// The fetcher of client metadata documents: what each URL answers, as the
/// trait defines it (the body of a 200 within the limit, or a fetch error);
/// a URL it does not know fails as an address where nothing listens.
#[derive(Default)]
pub struct FakeDocuments {
    pub answers: Mutex<BTreeMap<String, Fetched>>,
    /// Every URL fetched.
    pub fetched: Mutex<Vec<String>>,
}

impl FakeDocuments {}

#[async_trait]
impl Documents for FakeDocuments {
    async fn fetch(&self, url: &str) -> anyhow::Result<Vec<u8>> {
        self.fetched.lock().unwrap().push(url.into());
        let answer = self.answers.lock().unwrap().get(url).cloned();
        match answer {
            Some(Fetched::Body(body)) => Ok(body),
            Some(Fetched::Fails(why)) => anyhow::bail!("GET {url}: {why}"),
            Some(Fetched::Pending) => std::future::pending().await,
            None => anyhow::bail!("GET {url}: connection refused"),
        }
    }
}
