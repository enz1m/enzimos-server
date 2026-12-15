//! The API's view of the root service: read-only queries for now.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;
use tokio::sync::OnceCell;

use crate::error::{Error, Result};

pub type QueryFuture<'a> = Pin<Box<dyn Future<Output = Result<Value>> + Send + 'a>>;

/// Answers read-only system queries; tests substitute a fixture.
pub trait SystemClient: Send + Sync {
    fn query<'a>(&'a self, name: &'a str) -> QueryFuture<'a>;
}

/// `dev.enzim.ServerSystem1` on the system bus, connected on first use.
#[derive(Default)]
pub struct BusSystem {
    connection: OnceCell<zbus::Connection>,
}

impl SystemClient for BusSystem {
    fn query<'a>(&'a self, name: &'a str) -> QueryFuture<'a> {
        Box::pin(async move {
            let connection = self
                .connection
                .get_or_try_init(zbus::Connection::system)
                .await
                .map_err(|e| Error::internal(format_args!("system bus: {e}")))?;
            let proxy = enzimos_server_system::ServerSystemProxy::new(connection)
                .await
                .map_err(|e| Error::internal(format_args!("system service: {e}")))?;
            let answer = proxy
                .query(name, "{}")
                .await
                .map_err(|e| Error::internal(format_args!("query {name}: {e}")))?;
            serde_json::from_str(&answer).map_err(Error::internal)
        })
    }
}

/// Fixed answers, for tests and for running the API without the root service.
#[derive(Default)]
pub struct FixedSystem {
    pub answers: std::sync::Mutex<std::collections::HashMap<String, Value>>,
}

impl FixedSystem {
    pub fn with(self, name: &str, answer: Value) -> Arc<Self> {
        self.answers
            .lock()
            .expect("fixture lock")
            .insert(name.to_owned(), answer);
        Arc::new(self)
    }

    pub fn set(&self, name: &str, answer: Value) {
        self.answers
            .lock()
            .expect("fixture lock")
            .insert(name.to_owned(), answer);
    }
}

impl SystemClient for FixedSystem {
    fn query<'a>(&'a self, name: &'a str) -> QueryFuture<'a> {
        let answer = self
            .answers
            .lock()
            .expect("fixture lock")
            .get(name)
            .cloned();
        Box::pin(async move {
            answer.ok_or_else(|| Error::internal(format_args!("no fixture for {name}")))
        })
    }
}
