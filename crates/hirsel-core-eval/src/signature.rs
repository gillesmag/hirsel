use super::Host;
use super::Machine;

impl<'m, H: Host<'m>> Machine<'m, H> {
    pub(super) fn verify_mldsa65(&self, a: &[u64]) -> bool {
        use hirsel_core_net as net;
        let range = |index: usize| {
            let (data, len) = (a[index], a[index + 1] as usize);
            if len == 0 { &[] } else { self.get(data, len) }
        };
        let (key, msg, sig) = (range(0), range(2), range(4));
        super::task_stack::on_host(|| net::verify_mldsa65(key, msg, sig))
    }
}
