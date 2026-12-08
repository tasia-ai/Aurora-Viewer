//! Browser WebGPU does not expose driver memory budgets or Vulkan heaps.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoMemory {
    pub budget: u64,
    pub usage: u64,
    pub allocated: u64,
    pub shared_budget: u64,
}

pub const SMALL_MAPPABLE_MB: u64 = 1024;
pub const BUDGET_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

pub fn heap_sizes_mb(_adapter: &wgpu::Adapter) -> Option<(Option<u64>, Option<u64>)> {
    None
}

pub fn mappable_mb(_adapter: &wgpu::Adapter) -> Option<u64> {
    None
}

#[derive(Debug)]
pub struct SlidingMin<T> {
    readings: std::collections::VecDeque<(std::time::Instant, T)>,
}

impl<T> Default for SlidingMin<T> {
    fn default() -> Self {
        Self {
            readings: std::collections::VecDeque::new(),
        }
    }
}

impl<T: Ord + Copy> SlidingMin<T> {
    pub fn update(&mut self, raw: T, now: std::time::Instant) -> T {
        while self.readings.back().is_some_and(|&(_, value)| value >= raw) {
            self.readings.pop_back();
        }
        self.readings.push_back((now, raw));
        while self
            .readings
            .front()
            .is_some_and(|&(time, _)| now.saturating_duration_since(time) > BUDGET_WINDOW)
        {
            self.readings.pop_front();
        }
        self.readings.front().map_or(raw, |&(_, value)| value)
    }
}

pub type BudgetFloor = SlidingMin<u64>;

/// No sampling thread or fabricated readings on WebGPU.
pub struct VideoMemoryProbe;

impl VideoMemoryProbe {
    pub fn new(_adapter: wgpu::Adapter) -> Self {
        Self
    }

    pub fn read(&self, _device: &wgpu::Device) -> Option<VideoMemory> {
        None
    }

    pub fn tightest_headroom(&self) -> Option<i64> {
        None
    }

    pub fn card(&self) -> Option<(u64, u64, bool)> {
        None
    }
}
