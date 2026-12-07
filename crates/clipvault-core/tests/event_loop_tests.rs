use std::cell::RefCell;
use std::rc::Rc;
use std::thread;
use std::time::Duration;

use clipvault_core::event_loop::sim::{SimBackend, SimHandle};
use clipvault_core::event_loop::EventLoop;

#[test]
fn fires_timers_in_deadline_order_and_shuts_down_gracefully() {
    let (backend, _sig) = SimBackend::new();
    let mut ev = EventLoop::new(backend);
    let order = Rc::new(RefCell::new(Vec::new()));

    let o1 = Rc::clone(&order);
    ev.schedule_once(Duration::from_millis(60), move |ctrl| {
        o1.borrow_mut().push("third");
        ctrl.request_shutdown();
    });

    let o2 = Rc::clone(&order);
    ev.schedule_once(Duration::from_millis(15), move |_| {
        o2.borrow_mut().push("first");
    });

    let o3 = Rc::clone(&order);
    ev.schedule_once(Duration::from_millis(35), move |_| {
        o3.borrow_mut().push("second");
    });

    let metrics = ev.run().expect("event loop should exit cleanly");
    assert_eq!(*order.borrow(), vec!["first", "second", "third"]);
    assert_eq!(metrics.timers_fired, 3);
    // Proves zero busy-waiting: ~3 wakeups instead of thousands of spin iterations.
    assert!(
        metrics.poll_iterations <= 10,
        "expected low poll iterations, got {}",
        metrics.poll_iterations
    );
}

#[test]
fn supports_repeating_interval_timers_and_cancellation() {
    let (backend, _sig) = SimBackend::new();
    let mut ev = EventLoop::new(backend);

    let ticks = Rc::new(RefCell::new(0u32));
    let t_clone = Rc::clone(&ticks);

    let interval_id = ev.schedule_interval(Duration::from_millis(15), move |_| {
        *t_clone.borrow_mut() += 1;
    });

    let cancel_count = Rc::new(RefCell::new(0u32));
    let c_clone = Rc::clone(&cancel_count);
    let t_snapshot = Rc::clone(&ticks);

    ev.schedule_once(Duration::from_millis(55), move |ctrl| {
        ctrl.cancel_timer(interval_id);
        *c_clone.borrow_mut() = *t_snapshot.borrow();
        ctrl.schedule_once(Duration::from_millis(45), |c| c.request_shutdown());
    });

    ev.run().expect("event loop should complete");
    let count_at_cancel = *cancel_count.borrow();
    assert!(
        count_at_cancel >= 2,
        "interval should have fired at least twice, fired {count_at_cancel}"
    );
    assert_eq!(
        *ticks.borrow(),
        count_at_cancel,
        "cancelled interval timer must not fire again"
    );
}

#[test]
fn multiplexes_multiple_event_sources_and_unregisters_cleanly() {
    let (backend, signaler) = SimBackend::new();
    let mut ev = EventLoop::new(backend);

    let log = Rc::new(RefCell::new(Vec::new()));
    let h_clip = SimHandle(1);
    let h_ipc = SimHandle(2);
    let h_stop = SimHandle(3);

    let l1 = Rc::clone(&log);
    ev.register_source(h_clip, move |_| {
        l1.borrow_mut().push("clipboard");
    });

    let l2 = Rc::clone(&log);
    let ipc_id = ev.register_source(h_ipc, move |_| {
        l2.borrow_mut().push("ipc");
    });

    let l3 = Rc::clone(&log);
    ev.register_source(h_stop, move |ctrl| {
        l3.borrow_mut().push("stop");
        ctrl.unregister_source(ipc_id);
        ctrl.request_shutdown();
    });

    let producer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(15));
        signaler.signal(h_clip);
        thread::sleep(Duration::from_millis(15));
        signaler.signal(h_ipc);
        thread::sleep(Duration::from_millis(15));
        signaler.signal(h_stop);
    });

    let metrics = ev.run().expect("event loop should run");
    producer.join().unwrap();

    assert_eq!(*log.borrow(), vec!["clipboard", "ipc", "stop"]);
    assert_eq!(metrics.events_dispatched, 3);
}

#[test]
fn source_can_schedule_timers_and_register_new_sources_from_a_callback() {
    let (backend, signaler) = SimBackend::new();
    let mut ev = EventLoop::new(backend);

    let stage = Rc::new(RefCell::new(0u8));
    let s1 = Rc::clone(&stage);
    ev.register_source(SimHandle(10), move |ctrl| {
        *s1.borrow_mut() = 1;
        let s_inner = Rc::clone(&s1);
        ctrl.schedule_once(Duration::from_millis(10), move |ctrl| {
            *s_inner.borrow_mut() = 2;
            ctrl.request_shutdown();
        });
    });

    let producer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(20));
        signaler.signal(SimHandle(10));
    });

    ev.run().expect("loop exits through the nested timer");
    producer.join().unwrap();
    assert_eq!(*stage.borrow(), 2);
}

#[cfg(windows)]
#[test]
fn win32_backend_wakes_on_native_event_and_fires_timer() {
    use clipvault_core::event_loop::win32::{Win32Backend, Win32Event};

    let backend = Win32Backend::new().expect("QPC init");
    let mut ev = EventLoop::new(backend);
    let wake_evt = Win32Event::new(true, false).expect("CreateEventW");
    let fired = Rc::new(RefCell::new(false));
    let f_clone = Rc::clone(&fired);

    ev.register_source(wake_evt.handle(), move |ctrl| {
        *f_clone.borrow_mut() = true;
        ctrl.request_shutdown();
    });

    // Signal the real Win32 event handle before waiting.
    wake_evt.set().expect("SetEvent");
    let metrics = ev.run().expect("Win32 event loop run");
    assert!(*fired.borrow());
    assert_eq!(metrics.events_dispatched, 1);
}

#[cfg(windows)]
#[test]
fn win32_backend_timer_fires_without_busy_waiting() {
    use clipvault_core::event_loop::win32::Win32Backend;

    let backend = Win32Backend::new().expect("QPC init");
    let mut ev = EventLoop::new(backend);
    let hits = Rc::new(RefCell::new(0u32));
    let h = Rc::clone(&hits);

    ev.schedule_once(Duration::from_millis(40), move |ctrl| {
        *h.borrow_mut() += 1;
        ctrl.request_shutdown();
    });

    let started = std::time::Instant::now();
    let metrics = ev.run().expect("timer-only Win32 loop");
    let elapsed = started.elapsed();
    assert_eq!(*hits.borrow(), 1);
    assert_eq!(metrics.timers_fired, 1);
    assert!(elapsed >= Duration::from_millis(35), "woke up too early: {elapsed:?}");
    assert!(
        metrics.poll_iterations <= 4,
        "expected 1-2 waits, saw {}",
        metrics.poll_iterations
    );
}
