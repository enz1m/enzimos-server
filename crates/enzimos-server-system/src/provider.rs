//! Operation providers: the code that plans and performs one kind of change.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde_json::Value;

use crate::operation::Refusal;

/// Reports progress steps while an operation runs.
pub type ProgressFn = Arc<dyn Fn(&str) + Send + Sync>;

pub type RunFuture = Pin<Box<dyn Future<Output = Result<Value, Refusal>> + Send>>;

/// One kind of privileged change.
pub trait Provider: Send + Sync {
    /// The operation name callers use, such as `pool-create`.
    fn name(&self) -> &'static str;

    /// Validates the caller's parameters against the current system and
    /// returns the complete plan: everything the change will do, in the form
    /// the caller shows for review. Planning changes nothing.
    fn plan(&self, params: &Value) -> Result<Value, Refusal>;

    /// Performs a reviewed plan. Before changing anything it must re-check
    /// that the system still matches the plan and refuse otherwise.
    fn run(&self, plan: Value, progress: ProgressFn) -> RunFuture;
}

/// The providers a service offers.
#[derive(Default, Clone)]
pub struct Registry {
    providers: BTreeMap<&'static str, Arc<dyn Provider>>,
}

impl Registry {
    pub fn with(mut self, provider: impl Provider + 'static) -> Self {
        self.providers.insert(provider.name(), Arc::new(provider));
        self
    }

    pub fn get(&self, name: &str) -> Option<Arc<dyn Provider>> {
        self.providers.get(name).cloned()
    }

    pub fn names(&self) -> Vec<&'static str> {
        self.providers.keys().copied().collect()
    }
}
