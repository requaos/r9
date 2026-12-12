use std::sync::Arc;
use std::thread;
use std::time::Duration;

use r9_gpui::{R9Semaphore, Rendezvous, WakeHandle};

#[test]
fn semaphore_counts_permits_and_times_out() {
    let sem = R9Semaphore::new(1);
    assert_eq!(sem.available(), 1);
    assert!(sem.try_acquire());
    assert!(!sem.try_acquire());
    assert!(!sem.acquire_timeout(Duration::from_millis(10)));

    sem.release(2);
    assert_eq!(sem.available(), 2);
    assert!(sem.acquire_timeout(Duration::from_millis(10)));
    sem.acquire();
    assert_eq!(sem.available(), 0);

    let waking = Arc::clone(&sem);
    let handle = thread::spawn(move || waking.acquire());
    thread::sleep(Duration::from_millis(10));
    sem.release(1);
    handle.join().unwrap();
    assert_eq!(sem.available(), 0);
}

#[test]
fn rendezvous_hands_one_value_between_parties() {
    let rendezvous = Arc::new(Rendezvous::new());
    rendezvous.send(7);
    assert_eq!(rendezvous.recv(), 7);
    assert_eq!(rendezvous.try_recv(), None);

    let receiver = Arc::clone(&rendezvous);
    let handle = thread::spawn(move || receiver.recv());
    thread::sleep(Duration::from_millis(10));
    rendezvous.send(11);
    assert_eq!(handle.join().unwrap(), 11);
}

#[test]
fn wake_handle_wakes_a_sleeping_main_loop() {
    let wake = WakeHandle::new();
    assert!(!wake.wait(Duration::from_millis(5)));
    wake.wake();
    assert!(wake.wait(Duration::from_millis(5)));
    assert!(!wake.consume());

    let sleeping = WakeHandle::new();
    let waiter = sleeping.clone();
    let handle = thread::spawn(move || waiter.wait_indefinite());
    thread::sleep(Duration::from_millis(10));
    sleeping.wake();
    handle.join().unwrap();
    assert!(!sleeping.is_stopped());
}

#[test]
fn stop_releases_an_indefinite_wait() {
    let wake = WakeHandle::new();
    let waiter = wake.clone();
    let handle = thread::spawn(move || waiter.wait_indefinite());
    thread::sleep(Duration::from_millis(10));
    wake.stop();
    handle.join().unwrap();
    assert!(wake.is_stopped());
}
