// SPDX-License-Identifier: GPL-3.0-or-later

use std::path::Path;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use pvault_core::{Economy, format_amount};
use pvault_proto::{ErrorCode, Request, Response};
use tracing::{error, warn};

use crate::store::Store;

// WASIp3 callbacks have separate task-local storage, but share one ledger.
static SERVICE: Mutex<Option<Service>> = Mutex::new(None);

pub struct Service {
    economy: Economy,
    store: Store,
}

pub fn init(folder: &str) -> Result<(), String> {
    let (store, economy) = Store::open(Path::new(folder))?;
    *SERVICE.lock().map_err(|_| "ledger lock poisoned")? = Some(Service { economy, store });
    Ok(())
}

pub fn with<R>(f: impl FnOnce(&mut Service) -> R) -> Option<R> {
    SERVICE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .as_mut()
        .map(f)
}

pub fn shutdown() {
    let service = SERVICE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(mut service) = service {
        service.flush();
    }
}

impl Service {
    pub fn execute(&mut self, sender: &str, request: &Request) -> Response {
        let outcome = self.economy.plan(sender, now_millis(), request);

        if let Some(entry) = &outcome.entry {
            if let Err(error) = self.store.append(entry) {
                error!("dropping a transaction from {sender}: {error}");
                return Response::error(
                    ErrorCode::StorageError,
                    "the transaction could not be written to disk, so it was not applied",
                );
            }
            self.economy.apply(entry);

            if self
                .store
                .needs_compaction(self.economy.config().log_compaction_threshold)
            {
                self.flush();
            }
        }

        outcome.response
    }

    pub fn flush(&mut self) {
        if let Err(error) = self.store.compact(&self.economy) {
            warn!("could not save the ledger: {error}");
        }
    }

    #[must_use]
    pub const fn economy(&self) -> &Economy {
        &self.economy
    }

    #[must_use]
    pub fn format(&self, amount: i64) -> String {
        let config = self.economy.config();
        format!(
            "{}{}",
            config.currency_symbol,
            format_amount(amount, config.fraction_digits)
        )
    }
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| u64::try_from(since.as_millis()).unwrap_or(0))
}
