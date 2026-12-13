use super::*;
use crate::pool;
use std::{
    collections::HashSet,
    sync::{Condvar, mpsc},
    thread::{self, ThreadId},
    time::Duration,
};

static GATE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());
static RAN_ON: Mutex<Vec<ThreadId>> = Mutex::new(Vec::new());

fn held(_: &CStr, _: usize) -> Answer {
    RAN_ON.lock().unwrap().push(thread::current().id());
    let mut open = GATE.0.lock().unwrap();
    while !*open {
        open = GATE.1.wait(open).unwrap();
    }
    Ok(Vec::new())
}

#[test]
fn child_lookups_past_the_host_pool_queue_or_refuse_without_threads() {
    let instance = [7; 16];
    let (host, child) = UnixStream::pair().unwrap();
    let broker = Broker {
        instance,
        rules: vec![crate::ResolveRule::new("*.flood.test").unwrap()],
        endpoints: Default::default(),
        #[cfg(not(hirsel_fault_laws))]
        lookup: held,
        #[cfg(hirsel_fault_laws)]
        lookup: Arc::new(held),
    };
    thread::spawn(move || serve(host, broker));
    let client = Client::new(child, instance);
    let over = 8;
    let (sent, answers) = mpsc::channel();
    for i in 0..pool::WORKERS + pool::QUEUE + over {
        let (client, sent) = (client.clone(), sent.clone());
        thread::spawn(move || {
            let name = format!("n{i}.flood.test");
            sent.send(client.lookup(Query::Net(&name, 4))).unwrap();
        });
    }
    drop(sent);
    let mut refused = 0;
    while refused < over
        && let Ok(answer) = answers.recv_timeout(Duration::from_secs(5))
    {
        assert_eq!(answer, Err(Failure::Transport(libc::EAGAIN)));
        refused += 1;
    }
    *GATE.0.lock().unwrap() = true;
    GATE.1.notify_all();
    let answered = answers
        .iter()
        .filter(|answer| *answer == Ok(Vec::new()))
        .count();
    let threads = RAN_ON
        .lock()
        .unwrap()
        .iter()
        .copied()
        .collect::<HashSet<_>>()
        .len();
    assert!(
        threads <= pool::WORKERS,
        "{threads} threads ran lookups; the pool has {}",
        pool::WORKERS
    );
    assert_eq!((refused, answered), (over, pool::WORKERS + pool::QUEUE));
}
