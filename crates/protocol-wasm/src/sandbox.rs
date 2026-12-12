use std::{
    fmt,
    num::NonZeroUsize,
    sync::mpsc::{self, RecvTimeoutError, Sender},
    thread::{self, JoinHandle},
    time::Duration,
};

use wasmtime::{Config, Engine, Module, ResourceLimiter, Store};

use crate::{
    InvocationBudget, InvocationError, ModuleAdmissionError, ModuleAdmissionPolicy,
    SandboxCreationError, error::classify_invocation_error,
};

const MAX_TABLES_PER_MODULE: u32 = 1;
// A componentized WIT guest contains its package module and a canonical ABI adapter.
const MAX_INSTANCES_PER_INVOCATION: usize = 2;

/// Host runtime configured for fuel consumption and epoch interruption.
pub struct WasmSandbox {
    engine: Engine,
    epoch_tick: Duration,
    max_wasm_stack_bytes: NonZeroUsize,
    stop_ticker: Option<Sender<()>>,
    ticker: Option<JoinHandle<()>>,
}

impl WasmSandbox {
    /// Creates a sandbox with an explicit guest stack limit and starts its ticker.
    ///
    /// The ticker advances the sandbox engine's epoch after each tick interval.
    /// Invocation wall times round up to a whole number of ticks on this shared
    /// clock. The elapsed time to interruption is approximate and depends on
    /// the tick phase at invocation start, thread scheduling, and when the guest
    /// reaches an epoch check. A shorter tick improves precision and wakes the
    /// ticker more often. Dropping the sandbox wakes and joins its ticker.
    ///
    /// The stack limit is approximate and applies to WebAssembly execution
    /// across every store using this engine.
    ///
    /// # Errors
    ///
    /// Returns [`SandboxCreationError::ZeroEpochTick`] for a zero tick,
    /// [`SandboxCreationError::Engine`] when Wasmtime rejects the configuration,
    /// or [`SandboxCreationError::Ticker`] when the ticker thread cannot start.
    pub fn new(
        epoch_tick: Duration,
        max_wasm_stack_bytes: NonZeroUsize,
    ) -> Result<Self, SandboxCreationError> {
        Self::configured(epoch_tick, max_wasm_stack_bytes, false)
    }

    /// Replay runs inside a two-GiB process ceiling. Wasmtime's default four-GiB
    /// linear-memory reservation cannot fit, even for a tiny bounded guest.
    pub(crate) fn for_replay() -> Result<Self, SandboxCreationError> {
        Self::configured(
            Duration::from_millis(10),
            const { NonZeroUsize::new(64 * 1024).unwrap() },
            true,
        )
    }

    fn configured(
        epoch_tick: Duration,
        max_wasm_stack_bytes: NonZeroUsize,
        compact_memory: bool,
    ) -> Result<Self, SandboxCreationError> {
        if epoch_tick.is_zero() {
            return Err(SandboxCreationError::ZeroEpochTick);
        }

        let mut config = Config::new();
        config.consume_fuel(true);
        config.epoch_interruption(true);
        config.max_wasm_stack(max_wasm_stack_bytes.get());
        config.wasm_memory64(false);
        if compact_memory {
            // Keep resource limiting separate from virtual reservation. Wasmtime
            // emits the necessary bounds checks for the smaller guarded mapping.
            config.memory_reservation(16 * 1024 * 1024);
            config.memory_guard_size(64 * 1024);
            config.memory_reservation_for_growth(0);
        }
        let engine = Engine::new(&config).map_err(SandboxCreationError::Engine)?;
        let (stop_ticker, shutdown) = mpsc::channel();
        let ticker_engine = engine.clone();
        let ticker = thread::Builder::new()
            .name("fleetiq-wasm-epoch".to_owned())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = shutdown.recv_timeout(epoch_tick) {
                    ticker_engine.increment_epoch();
                }
            })
            .map_err(SandboxCreationError::Ticker)?;

        Ok(Self {
            engine,
            epoch_tick,
            max_wasm_stack_bytes,
            stop_ticker: Some(stop_ticker),
            ticker: Some(ticker),
        })
    }

    /// Returns the approximate guest stack limit configured for this sandbox.
    pub const fn max_wasm_stack_bytes(&self) -> NonZeroUsize {
        self.max_wasm_stack_bytes
    }

    pub(crate) const fn engine(&self) -> &Engine {
        &self.engine
    }

    pub(crate) fn admit_module(
        &self,
        wasm: &[u8],
        policy: ModuleAdmissionPolicy,
    ) -> Result<Module, ModuleAdmissionError> {
        let actual = wasm.len();
        let limit = policy.max_module_bytes().get();
        if actual > limit {
            return Err(ModuleAdmissionError::ModuleTooLarge { limit, actual });
        }

        let module = Module::new(&self.engine, wasm).map_err(ModuleAdmissionError::Compilation)?;
        let import_count = module.imports().len();
        if import_count > 0 {
            return Err(ModuleAdmissionError::HostImportsNotAllowed {
                count: import_count,
            });
        }

        let table_count = module.resources_required().num_tables;
        if table_count > MAX_TABLES_PER_MODULE {
            return Err(ModuleAdmissionError::TooManyTables {
                limit: MAX_TABLES_PER_MODULE,
                actual: table_count,
            });
        }

        Ok(module)
    }

    pub(crate) fn prepare_store(
        &self,
        budget: InvocationBudget,
    ) -> Result<Store<InvocationLimiter>, InvocationError> {
        let mut store = Store::new(
            &self.engine,
            InvocationLimiter::new(
                budget.max_linear_memory_bytes().get(),
                budget.max_table_elements().get(),
            ),
        );
        store.limiter(|limiter| limiter);
        store
            .set_fuel(budget.fuel().get())
            .map_err(InvocationError::Runtime)?;
        store.epoch_deadline_trap();
        store.set_epoch_deadline(self.deadline_ticks(budget.wall_time()));
        Ok(store)
    }

    pub(crate) fn complete_invocation<T>(
        &self,
        store: &Store<InvocationLimiter>,
        budget: InvocationBudget,
        result: Result<T, wasmtime::Error>,
    ) -> Result<(T, InvocationReport), InvocationError> {
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                if let Some(attempted) = store.data().denied_memory_size {
                    return Err(InvocationError::LinearMemoryLimitExceeded {
                        limit: budget.max_linear_memory_bytes().get(),
                        attempted,
                    });
                }
                if let Some(attempted) = store.data().denied_table_elements {
                    return Err(InvocationError::TableElementLimitExceeded {
                        limit: budget.max_table_elements().get(),
                        attempted,
                    });
                }
                return Err(classify_invocation_error(
                    error,
                    self.max_wasm_stack_bytes.get(),
                ));
            }
        };

        let remaining = store.get_fuel().map_err(InvocationError::Runtime)?;
        Ok((
            value,
            InvocationReport {
                fuel_consumed: budget.fuel().get().saturating_sub(remaining),
            },
        ))
    }

    fn deadline_ticks(&self, wall_time: Duration) -> u64 {
        let ticks = wall_time.as_nanos().div_ceil(self.epoch_tick.as_nanos());
        u64::try_from(ticks).unwrap_or(u64::MAX).max(1)
    }
}

pub(crate) struct InvocationLimiter {
    max_linear_memory_bytes: usize,
    max_table_elements: usize,
    denied_memory_size: Option<usize>,
    denied_table_elements: Option<usize>,
}

impl InvocationLimiter {
    const fn new(max_linear_memory_bytes: usize, max_table_elements: usize) -> Self {
        Self {
            max_linear_memory_bytes,
            max_table_elements,
            denied_memory_size: None,
            denied_table_elements: None,
        }
    }
}

impl ResourceLimiter for InvocationLimiter {
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> Result<bool, wasmtime::Error> {
        if desired > self.max_linear_memory_bytes {
            self.denied_memory_size = Some(desired);
            return Err(wasmtime::Error::msg("guest linear-memory limit exceeded"));
        }
        Ok(true)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> Result<bool, wasmtime::Error> {
        if desired > self.max_table_elements {
            self.denied_table_elements = Some(desired);
            return Err(wasmtime::Error::msg("guest table-element limit exceeded"));
        }
        Ok(true)
    }

    fn tables(&self) -> usize {
        MAX_TABLES_PER_MODULE as usize
    }

    fn memories(&self) -> usize {
        1
    }

    fn instances(&self) -> usize {
        MAX_INSTANCES_PER_INVOCATION
    }
}

impl fmt::Debug for WasmSandbox {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WasmSandbox")
            .field("epoch_tick", &self.epoch_tick)
            .field("max_wasm_stack_bytes", &self.max_wasm_stack_bytes)
            .finish_non_exhaustive()
    }
}

impl Drop for WasmSandbox {
    fn drop(&mut self) {
        // Disconnect the channel to wake the ticker before waiting for it.
        drop(self.stop_ticker.take());
        if let Some(ticker) = self.ticker.take() {
            // Wait for the ticker to stop even during unwinding.
            drop(ticker.join());
        }
    }
}

/// Resource usage reported after a completed bounded invocation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvocationReport {
    fuel_consumed: u64,
}

impl InvocationReport {
    /// Returns the Wasmtime fuel consumed by instantiation and execution.
    pub const fn fuel_consumed(&self) -> u64 {
        self.fuel_consumed
    }
}
