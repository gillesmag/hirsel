//! Simulated host allowances and OS capability profile.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SimOsProfile {
    #[default]
    Linux,
    Darwin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SimAllowances {
    pub dedicated_cores: u32,
    pub tcp_kernel_bytes: u64,
    pub udp_kernel_bytes: u64,
    pub busy_poll_us: u32,
    pub hw_timestamps: bool,
    pub hw_nic_stamping: bool,
    pub tx_stamp_queue: usize,
    pub os_profile: SimOsProfile,
    pub tcp_reserved_bytes: u64,
    pub udp_reserved_bytes: u64,
}

impl Default for SimAllowances {
    fn default() -> Self {
        Self {
            dedicated_cores: 0,
            tcp_kernel_bytes: 64 << 20,
            udp_kernel_bytes: 64 << 20,
            busy_poll_us: 0,
            hw_timestamps: false,
            hw_nic_stamping: true,
            tx_stamp_queue: 256,
            os_profile: SimOsProfile::Linux,
            tcp_reserved_bytes: 0,
            udp_reserved_bytes: 0,
        }
    }
}

impl SimAllowances {
    pub const fn new(
        tcp_kernel_bytes: u64,
        udp_kernel_bytes: u64,
        busy_poll_us: u32,
        hw_timestamps: bool,
        os_profile: SimOsProfile,
    ) -> Self {
        Self {
            dedicated_cores: 0,
            tcp_kernel_bytes,
            udp_kernel_bytes,
            busy_poll_us,
            hw_timestamps,
            hw_nic_stamping: true,
            tx_stamp_queue: 256,
            os_profile,
            tcp_reserved_bytes: 0,
            udp_reserved_bytes: 0,
        }
    }

    pub const fn with_hw_nic_stamping(mut self, enabled: bool) -> Self {
        self.hw_nic_stamping = enabled;
        self
    }

    pub const fn with_tx_stamp_queue(mut self, cap: usize) -> Self {
        self.tx_stamp_queue = cap;
        self
    }

    pub const fn tcp_available_bytes(&self) -> u64 {
        self.tcp_kernel_bytes
            .saturating_sub(self.tcp_reserved_bytes)
    }

    pub const fn udp_available_bytes(&self) -> u64 {
        self.udp_kernel_bytes
            .saturating_sub(self.udp_reserved_bytes)
    }

    pub fn reserve_tcp(&mut self, bytes: u64) -> bool {
        let Some(next) = self.tcp_reserved_bytes.checked_add(bytes) else {
            return false;
        };
        if next > self.tcp_kernel_bytes {
            return false;
        }
        self.tcp_reserved_bytes = next;
        true
    }

    pub fn release_tcp(&mut self, bytes: u64) {
        self.tcp_reserved_bytes = self.tcp_reserved_bytes.saturating_sub(bytes);
    }

    pub fn reserve_udp(&mut self, bytes: u64) -> bool {
        let Some(next) = self.udp_reserved_bytes.checked_add(bytes) else {
            return false;
        };
        if next > self.udp_kernel_bytes {
            return false;
        }
        self.udp_reserved_bytes = next;
        true
    }

    pub fn release_udp(&mut self, bytes: u64) {
        self.udp_reserved_bytes = self.udp_reserved_bytes.saturating_sub(bytes);
    }

    pub const fn admits_busy_poll(&self, requested_us: u32) -> bool {
        if requested_us == 0 {
            return true;
        }
        matches!(self.os_profile, SimOsProfile::Linux) && requested_us <= self.busy_poll_us
    }

    pub const fn admits_hw_timestamps(&self) -> bool {
        matches!(self.os_profile, SimOsProfile::Linux) && self.hw_timestamps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowances_enforce_tcp_udp_and_os_profile_refusals() {
        let mut a = SimAllowances::new(4096, 2048, 50, true, SimOsProfile::Linux);
        assert!(a.reserve_tcp(3000));
        assert!(!a.reserve_tcp(2000));
        assert_eq!(a.tcp_available_bytes(), 1096);
        a.release_tcp(3000);
        assert!(a.reserve_tcp(4096));

        assert!(a.reserve_udp(2048));
        assert!(!a.reserve_udp(1));
        a.release_udp(1024);
        assert_eq!(a.udp_available_bytes(), 1024);

        assert!(a.admits_busy_poll(50));
        assert!(!a.admits_busy_poll(51));
        assert!(a.admits_hw_timestamps());

        let darwin = SimAllowances::new(4096, 2048, 50, true, SimOsProfile::Darwin);
        assert!(!darwin.admits_busy_poll(10));
        assert!(darwin.admits_busy_poll(0));
        assert!(!darwin.admits_hw_timestamps());
    }
}
