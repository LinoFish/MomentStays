//! Batch scheduling decisions: how many workers a scan or conversion runs,
//! the memory budget admitted at once, what each item reserves, and when the
//! next item may start (a port of the Swift `BatchScheduling`, which every
//! Apple batch used through `NativeBatch.scan` / `RustCore.run`).
//!
//! Reading the host (CPU count, physical memory, thermal state) and file sizes
//! stays with the caller; `engine::batch::perform` runs the workers with these
//! rules. Request mode `batch-scheduling` answers lists of decisions in one
//! call (the parity check), and a `scan` / `batch` request carrying `host`
//! facts and no `concurrency` gets its worker count from [`worker_limit`].
use serde_json::{json, Value};

/// Smallest admission budget (Swift: `max(256 MiB, physicalMemory / 8)`).
pub const MIN_BUDGET: u64 = 256 << 20;
/// Budget of a host whose physical memory is unknown.
pub const UNKNOWN_BUDGET: u64 = 1 << 30;
/// Smallest reservation of one item.
pub const MIN_COST: u64 = 64 << 20;
/// Physical memory per worker (Swift: `physicalMemory / (2 GiB)`).
pub const MEMORY_PER_WORKER: u64 = 2 << 30;
/// Workers of a scan / a pass-through conversion / a heavy conversion
/// (pixel/HDR encode-decode, cover candidates, chosen covers) before the CPU
/// and memory limits.
pub const SCAN_WORKERS: usize = 4;
pub const CONVERT_WORKERS: usize = 4;
pub const HEAVY_CONVERT_WORKERS: usize = 2;
/// Reservation multiple of an item's size: 4 for container pass-through remux
/// (measured peak private memory is ~1.2–2.8x file size), 24 for heavy work
/// (cover candidates, chosen covers, legacy/private HDR or pixel re-encoding).
pub const COST_FACTOR: u64 = 4;
pub const HEAVY_COST_FACTOR: u64 = 24;

/// `ProcessInfo.ThermalState`; hosts that cannot read it say `Nominal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thermal {
    Nominal,
    Fair,
    Serious,
    Critical,
}

impl Thermal {
    /// Unknown names (a newer `ThermalState`) read as nominal, as Swift's
    /// `== .serious || == .critical` test did.
    pub fn from_name(name: &str) -> Thermal {
        match name {
            "fair" => Thermal::Fair,
            "serious" => Thermal::Serious,
            "critical" => Thermal::Critical,
            _ => Thermal::Nominal,
        }
    }
}

/// Facts about the machine a batch runs on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Host {
    /// Swift `activeProcessorCount`.
    pub cpus: usize,
    /// Swift `physicalMemory` in bytes; `None` when the host cannot tell.
    pub physical_memory: Option<u64>,
    pub thermal: Thermal,
}

impl Host {
    /// This process's host: `available_parallelism` (2 when unknown), the
    /// platform's physical memory, and a nominal thermal state.
    pub fn current() -> Host {
        Host {
            cpus: std::thread::available_parallelism().map_or(2, |n| n.get()),
            physical_memory: crate::platform::physical_memory(),
            thermal: Thermal::Nominal,
        }
    }

    /// `{"cpus", "physical_memory", "thermal"}`; a missing count reads as
    /// this process's.
    pub fn from_json(v: &Value) -> Host {
        let current = Host::current();
        Host {
            cpus: v["cpus"].as_u64().map_or(current.cpus, |n| n as usize),
            physical_memory: v["physical_memory"].as_u64().or(current.physical_memory),
            thermal: Thermal::from_name(v["thermal"].as_str().unwrap_or("")),
        }
    }
}

/// Workers of a scan (`scanning`) or a conversion (`heavy` for pixel/HDR
/// encode-decode, cover candidates, or chosen covers): one when the machine is
/// seriously or critically hot, else 4 (scan or pass-through convert) / 2
/// (heavy convert), at most half the CPUs and one per 2 GiB of physical memory,
/// at least one.
pub fn worker_limit_for(scanning: bool, heavy: bool, host: &Host) -> usize {
    if matches!(host.thermal, Thermal::Serious | Thermal::Critical) {
        return 1;
    }
    let cap = if scanning {
        SCAN_WORKERS
    } else if heavy {
        HEAVY_CONVERT_WORKERS
    } else {
        CONVERT_WORKERS
    };
    let mut n = cap.min(host.cpus / 2);
    if let Some(memory) = host.physical_memory {
        n = n.min(usize::try_from(memory / MEMORY_PER_WORKER).unwrap_or(usize::MAX));
    }
    n.max(1)
}

/// Workers of a scan (`scanning`) or a pass-through conversion (`heavy = false`).
pub fn worker_limit(scanning: bool, host: &Host) -> usize {
    worker_limit_for(scanning, false, host)
}

/// Memory admitted at once across workers: physical memory / 8, at least
/// 256 MiB; 1 GiB when the host cannot tell.
pub fn memory_budget(physical_memory: Option<u64>) -> u64 {
    physical_memory.map_or(UNKNOWN_BUDGET, |bytes| (bytes / 8).max(MIN_BUDGET))
}

/// What one item reserves: its size (the whole budget when unreadable),
/// capped at the budget, times 4 (24 when heavy), at least 64 MiB and at
/// most the budget, so a large item runs alone rather than never.
pub fn item_cost(size: Option<u64>, budget: u64, heavy: bool) -> u64 {
    let factor = if heavy {
        HEAVY_COST_FACTOR
    } else {
        COST_FACTOR
    };
    size.unwrap_or(budget)
        .min(budget)
        .saturating_mul(factor)
        .max(MIN_COST)
        .min(budget)
}

/// Whether the next item may start while `used` bytes are reserved. An idle
/// scheduler always admits (an item never costs more than the budget, see
/// [`item_cost`]; Swift would have waited forever for one that did).
pub fn admits(used: u64, cost: u64, budget: u64) -> bool {
    used == 0 || used.saturating_add(cost) <= budget
}

/// Worker threads started for `items` items under `limit`.
pub fn workers(limit: usize, items: usize) -> usize {
    limit.min(items).max(1)
}

/// The outcome of a simulated batch (see [`simulate`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Simulation {
    /// When each item started; `None` for an item never started.
    pub starts: Vec<Option<u64>>,
    pub peak: usize,
    pub peak_bytes: u64,
}

/// The schedule `engine::batch::perform` produces for items with these
/// reservations and run times: items start in order, each when a worker is
/// free and [`admits`] allows it (a waiting item holds back the ones after
/// it); results arrive in completion order (ties by index), each releases
/// its reservation, and cancelling after `cancel_after` results starts
/// nothing more. Used to check the admission rules, not by the engine.
pub fn simulate(
    costs: &[u64],
    durations: &[u64],
    budget: u64,
    limit: usize,
    cancel_after: Option<usize>,
) -> Simulation {
    let n = costs.len();
    let mut out = Simulation {
        starts: vec![None; n],
        peak: 0,
        peak_bytes: 0,
    };
    if n == 0 {
        return out;
    }
    let workers = workers(limit, n);
    let (mut now, mut next, mut used, mut received) = (0u64, 0usize, 0u64, 0usize);
    let mut cancelled = cancel_after == Some(0);
    let mut running: Vec<(u64, usize)> = Vec::new();
    loop {
        while running.len() < workers && next < n && !cancelled && admits(used, costs[next], budget)
        {
            out.starts[next] = Some(now);
            used += costs[next];
            running.push((now + durations.get(next).copied().unwrap_or(1), next));
            out.peak = out.peak.max(running.len());
            out.peak_bytes = out.peak_bytes.max(used);
            next += 1;
        }
        let Some(end) = running.iter().map(|r| r.0).min() else {
            break;
        };
        now = end;
        running.sort_unstable();
        while running.first().is_some_and(|r| r.0 == end) {
            let (_, index) = running.remove(0);
            used -= costs[index];
            received += 1;
            if cancel_after.is_some_and(|k| received >= k) {
                cancelled = true;
            }
        }
    }
    out
}

fn opt(v: &Value) -> Option<u64> {
    v.as_u64()
}

/// Request mode `batch-scheduling`: any of the lists `limits`
/// (`{scanning, host, heavy?}`), `budgets` (`{physical_memory}`), `costs`
/// (`{size, budget, heavy}`), `admits` (`{used, cost, budget}`), `workers`
/// (`{limit, items}`) and `simulations` (`{costs, durations, budget, limit,
/// cancel_after}`), answered in order under the same keys.
pub fn request(req: &Value) -> Value {
    let list = |key: &str, f: &dyn Fn(&Value) -> Value| -> Value {
        Value::Array(
            req[key]
                .as_array()
                .map(|a| a.iter().map(f).collect())
                .unwrap_or_default(),
        )
    };
    json!({
        "limits": list("limits", &|c| json!(worker_limit_for(
            c["scanning"].as_bool().unwrap_or(false),
            c["heavy"].as_bool().unwrap_or(false),
            &Host::from_json(&c["host"])
        ))),
        "budgets": list("budgets", &|c| json!(memory_budget(opt(&c["physical_memory"])))),
        "costs": list("costs", &|c| json!(item_cost(
            opt(&c["size"]),
            c["budget"].as_u64().unwrap_or(0),
            c["heavy"].as_bool().unwrap_or(false)
        ))),
        "admits": list("admits", &|c| json!(admits(
            c["used"].as_u64().unwrap_or(0),
            c["cost"].as_u64().unwrap_or(0),
            c["budget"].as_u64().unwrap_or(0)
        ))),
        "workers": list("workers", &|c| json!(workers(
            c["limit"].as_u64().unwrap_or(0) as usize,
            c["items"].as_u64().unwrap_or(0) as usize
        ))),
        "simulations": list("simulations", &|c| {
            let nums = |k: &str| -> Vec<u64> {
                c[k].as_array().map(|a| a.iter().filter_map(Value::as_u64).collect()).unwrap_or_default()
            };
            let s = simulate(
                &nums("costs"),
                &nums("durations"),
                c["budget"].as_u64().unwrap_or(0),
                c["limit"].as_u64().unwrap_or(0) as usize,
                c["cancel_after"].as_u64().map(|k| k as usize),
            );
            json!({"starts": s.starts, "peak": s.peak, "peak_bytes": s.peak_bytes})
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const GIB: u64 = 1 << 30;

    fn host(cpus: usize, memory: Option<u64>, thermal: Thermal) -> Host {
        Host {
            cpus,
            physical_memory: memory,
            thermal,
        }
    }

    #[test]
    fn worker_limit_follows_cpus_memory_and_heat() {
        let mac = host(10, Some(16 * GIB), Thermal::Nominal);
        assert_eq!(worker_limit(true, &mac), 4);
        assert_eq!(worker_limit(false, &mac), 4);
        assert_eq!(worker_limit_for(false, true, &mac), 2);
        let mac_8g_4t = host(4, Some(8 * GIB), Thermal::Nominal);
        assert_eq!(worker_limit(false, &mac_8g_4t), 2);
        assert_eq!(worker_limit_for(false, true, &mac_8g_4t), 2);
        let mac_8g_8c = host(8, Some(8 * GIB), Thermal::Nominal);
        assert_eq!(worker_limit(false, &mac_8g_8c), 4);
        assert_eq!(worker_limit_for(false, true, &mac_8g_8c), 2);
        assert_eq!(
            worker_limit(true, &host(6, Some(16 * GIB), Thermal::Fair)),
            3
        );
        assert_eq!(
            worker_limit(false, &host(6, Some(16 * GIB), Thermal::Fair)),
            3
        );
        assert_eq!(
            worker_limit_for(false, true, &host(6, Some(16 * GIB), Thermal::Fair)),
            2
        );
        assert_eq!(
            worker_limit(true, &host(10, Some(5 * GIB), Thermal::Nominal)),
            2
        );
        assert_eq!(
            worker_limit(false, &host(10, Some(5 * GIB), Thermal::Nominal)),
            2
        );
        assert_eq!(
            worker_limit(true, &host(1, Some(16 * GIB), Thermal::Nominal)),
            1
        );
        assert_eq!(
            worker_limit(true, &host(10, Some(GIB), Thermal::Nominal)),
            1
        );
        assert_eq!(worker_limit(true, &host(10, Some(0), Thermal::Nominal)), 1);
        assert_eq!(worker_limit(true, &host(64, None, Thermal::Nominal)), 4);
        assert_eq!(worker_limit(false, &host(64, None, Thermal::Nominal)), 4);
        assert_eq!(
            worker_limit_for(false, true, &host(64, None, Thermal::Nominal)),
            2
        );
        for t in [Thermal::Serious, Thermal::Critical] {
            assert_eq!(worker_limit(true, &host(64, Some(64 * GIB), t)), 1);
            assert_eq!(worker_limit(false, &host(64, Some(64 * GIB), t)), 1);
            assert_eq!(
                worker_limit_for(false, true, &host(64, Some(64 * GIB), t)),
                1
            );
        }
        assert_eq!(Thermal::from_name("someday"), Thermal::Nominal);
    }

    #[test]
    fn budget_and_costs() {
        assert_eq!(memory_budget(Some(16 * GIB)), 2 * GIB);
        assert_eq!(memory_budget(Some(GIB)), MIN_BUDGET);
        assert_eq!(memory_budget(Some(0)), MIN_BUDGET);
        assert_eq!(memory_budget(None), UNKNOWN_BUDGET);
        let b = 2 * GIB;
        assert_eq!(item_cost(Some(1 << 20), b, false), MIN_COST);
        assert_eq!(item_cost(Some(10 << 20), b, false), MIN_COST);
        assert_eq!(item_cost(Some(20 << 20), b, false), 80 << 20);
        assert_eq!(item_cost(Some(10 << 20), b, true), 240 << 20);
        assert_eq!(item_cost(Some(1 << 40), b, false), b);
        assert_eq!(item_cost(None, b, false), b);
        assert!(admits(0, b, b) && admits(b - MIN_COST, MIN_COST, b) && !admits(1, b, b));
        assert_eq!((workers(4, 2), workers(2, 8), workers(0, 3)), (2, 2, 1));
    }

    #[test]
    fn large_passthrough_items_run_concurrently_while_heavy_stays_conservative() {
        let size_51m = 51 << 20;
        let budget_8g = memory_budget(Some(8 * GIB));
        assert_eq!(budget_8g, GIB);
        // On an 8 GiB / 4-thread host, 51 MiB pass-through reserves 204 MiB
        // (4x), so 2 workers run in parallel instead of being serialized to 1.
        let light_cost = item_cost(Some(size_51m), budget_8g, false);
        assert_eq!(light_cost, 204 << 20);
        let sim_8g_4t = simulate(&[light_cost; 4], &[10; 4], budget_8g, 2, None);
        assert_eq!(sim_8g_4t.peak, 2);
        // On an 8 GiB / 8-core host, up to 4 pass-through items fit in 1 GiB.
        let sim_8g_8c = simulate(&[light_cost; 4], &[10; 4], budget_8g, 4, None);
        assert_eq!(sim_8g_8c.peak, 4);
        // Heavy work (24x) still saturates the 1 GiB budget and runs alone.
        let heavy_cost = item_cost(Some(size_51m), budget_8g, true);
        assert_eq!(heavy_cost, budget_8g);
        let sim_heavy = simulate(&[heavy_cost; 4], &[10; 4], budget_8g, 2, None);
        assert_eq!(sim_heavy.peak, 1);

        // Request mode keeps backward-compatible `{scanning, host}` and accepts optional `heavy`.
        let reply = request(&json!({
            "limits": [
                {"scanning": false, "host": {"cpus": 8, "physical_memory": 16 * GIB, "thermal": "nominal"}},
                {"scanning": false, "heavy": true, "host": {"cpus": 8, "physical_memory": 16 * GIB, "thermal": "nominal"}},
                {"scanning": false, "heavy": false, "host": {"cpus": 8, "physical_memory": 16 * GIB, "thermal": "serious"}}
            ]
        }));
        assert_eq!(reply["limits"], json!([4, 2, 1]));
    }

    #[test]
    fn a_large_item_runs_alone_and_cancellation_stops_admission() {
        let b = 1000;
        let s = simulate(&[100, 1000, 100, 100], &[5, 1, 1, 1], b, 3, None);
        assert_eq!(s.starts, vec![Some(0), Some(5), Some(6), Some(6)]);
        assert_eq!((s.peak, s.peak_bytes), (2, 1000));
        let s = simulate(&[100; 8], &[2; 8], b, 2, Some(1));
        assert_eq!(s.starts.iter().filter(|s| s.is_some()).count(), 2);
        assert_eq!(s.peak, 2);
        assert_eq!(simulate(&[], &[], b, 2, None).peak, 0);
    }
}
