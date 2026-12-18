//! Replication decisions are durable. Finishing a native receive never
//! publishes a recovery point by itself.
pub mod budget;
pub mod journal;
pub mod native;
pub mod stream;
