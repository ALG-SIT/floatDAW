//! Off-callback wake fan-out. Publication never enters the kernel.
//!
//! Publications set pending flags. One explicit end-of-callback flush kicks
//! the worker; its parker latches notifications delivered while it scans.
//! Periodic servicing remains a backstop for callers without a flush boundary.
use super::{DOORBELL_BASE, SandboxTransport};
use memmap2::MmapMut;
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::{
    Arc, Mutex, OnceLock, Weak,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::time::Duration;

const CAPACITY: usize = 1024;
const INTERVAL: Duration = Duration::from_micros(50);
static WORK: AtomicBool = AtomicBool::new(false);
static REGISTRY: OnceLock<Registry> = OnceLock::new();

#[repr(align(64))]
struct Pending(AtomicBool);

pub(super) struct Target {
    pending: Pending,
    primitive: Arc<super::audio_wait::Primitive>,
    mapping: Arc<MmapMut>,
    service: Option<Arc<Service>>,
}

impl Target {
    pub(super) fn publish(&self) {
        self.pending.0.store(true, Ordering::Release);
        WORK.store(true, Ordering::Release);
    }

    /// Wakes the child now from a non-RT caller instead of waiting for the
    /// fan-out service. Offline rendering waits for each block's output, so
    /// the service backstop would otherwise add its interval (rounded up to
    /// the OS timer resolution on Windows) to every block.
    pub(super) fn wake_now(&self) {
        self.drain();
    }

    fn drain(&self) {
        if self.pending.0.load(Ordering::Relaxed) && self.pending.0.swap(false, Ordering::Acquire) {
            // Acquire input BEFORE ringing the shared bell. Clear pending BEFORE
            // waking, so a publication behind this scan survives for the next pass.
            super::audio_wait::publish(
                &self.primitive,
                SandboxTransport::mapping_atomic_u32(&self.mapping, DOORBELL_BASE),
                SandboxTransport::mapping_atomic_u32(&self.mapping, super::WAITER_OFFSET),
            );
        }
    }
}

impl Drop for Target {
    fn drop(&mut self) {
        if let Some(service) = &self.service {
            service.users.fetch_sub(1, Ordering::Release);
        }
    }
}

struct Service {
    // Only OFF-RT registrants lock the producer. The worker owns the bounded
    // consumer and preallocated table, so its scan never locks registration.
    registrations: Mutex<Producer<Weak<Target>>>,
    users: AtomicUsize,
    thread: OnceLock<std::thread::Thread>,
    shutdown: AtomicBool,
    #[cfg(target_os = "macos")]
    kick: Option<super::audio_wait::LocalWake>,
}

impl Service {
    fn new() -> (Arc<Self>, Consumer<Weak<Target>>) {
        let (producer, consumer) = RingBuffer::new(CAPACITY);
        (
            Arc::new(Self {
                registrations: Mutex::new(producer),
                users: AtomicUsize::new(0),
                thread: OnceLock::new(),
                shutdown: AtomicBool::new(false),
                #[cfg(target_os = "macos")]
                kick: super::audio_wait::LocalWake::new(),
            }),
            consumer,
        )
    }

    fn reserve(&self) -> Result<(), usize> {
        self.users
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |users| {
                (users < CAPACITY).then(|| users + 1)
            })
            .map(|_| ())
    }

    fn notify(&self) {
        #[cfg(target_os = "macos")]
        if let Some(kick) = &self.kick {
            kick.notify();
            return;
        }
        if let Some(thread) = self.thread.get() {
            // Pinned Rust 1.97: an eagerly initialized atomic parker using
            // WaitOnAddress/WakeByAddressSingle on Windows and private futex
            // on Linux. No allocation, user mutex, or lazy initialization.
            thread.unpark();
        }
    }

    fn run(self: Arc<Self>, mut registrations: Consumer<Weak<Target>>) {
        let mut targets: Vec<Weak<Target>> = Vec::with_capacity(CAPACITY);
        #[cfg(target_os = "macos")]
        let _qos = super::request_macos_worker_qos(super::MacRequestedQos::UserInteractive);
        #[cfg(windows)]
        let _priority = super::AudioWorkerScheduling::enter_mmcss();
        loop {
            #[cfg(target_os = "macos")]
            if let Some(kick) = &self.kick {
                kick.begin_pass();
            }
            if self.shutdown.load(Ordering::Acquire) {
                return;
            }
            targets.retain(|entry| entry.strong_count() != 0);
            for _ in targets.len()..CAPACITY {
                let Ok(target) = registrations.pop() else {
                    break;
                };
                targets.push(target);
            }
            for entry in &targets {
                if let Some(target) = entry.upgrade() {
                    // Retain the mapping and primitive through in-flight wakes.
                    target.drain();
                }
            }
            // A notification during the scan stays latched until another pass.
            // The private address wait also enrolls/rechecks before sleeping.
            // Empty services use a bounded macOS idle wait or park elsewhere;
            // registration always notifies them off RT.
            #[cfg(target_os = "macos")]
            if let Some(kick) = &self.kick {
                kick.wait(if self.users.load(Ordering::Acquire) == 0 {
                    super::audio_wait::TIMEOUT
                } else {
                    INTERVAL
                });
                continue;
            }
            if self.users.load(Ordering::Acquire) == 0 {
                std::thread::park();
            } else {
                std::thread::park_timeout(INTERVAL);
            }
        }
    }
}

#[derive(Default)]
struct Registry {
    setup: Mutex<()>,
    // Process-lifetime ownership makes RT lookup a borrow, not an Arc clone,
    // weak upgrade, lock or reclamation operation. The thread is detached;
    // process exit never joins it. Non-static test registries stop at drop.
    service: OnceLock<Arc<Service>>,
}

impl Drop for Registry {
    fn drop(&mut self) {
        if let Some(service) = self.service.get() {
            service.shutdown.store(true, Ordering::Release);
            service.notify();
        }
    }
}

impl Registry {
    fn register(
        &self,
        primitive: Arc<super::audio_wait::Primitive>,
        mapping: Arc<MmapMut>,
    ) -> std::io::Result<Arc<Target>> {
        let _setup = self.setup.lock().unwrap();
        let service = if let Some(service) = self.service.get() {
            service.clone()
        } else {
            let (service, consumer) = Service::new();
            let worker_service = service.clone();
            let worker = std::thread::Builder::new()
                .name("sandbox-wake-fanout".into())
                .spawn(move || worker_service.run(consumer))?;
            service
                .thread
                .set(worker.thread().clone())
                .expect("new fan-out handle");
            assert!(self.service.set(service.clone()).is_ok());
            service
        };
        service
            .reserve()
            .map_err(|_| std::io::Error::other("sandbox wake registry is full"))?;
        let target = Arc::new(Target {
            pending: Pending(AtomicBool::new(false)),
            primitive,
            mapping,
            service: Some(service.clone()),
        });
        service
            .registrations
            .lock()
            .unwrap()
            .push(Arc::downgrade(&target))
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "sandbox wake registration queue is full",
                )
            })?;
        service.notify();
        Ok(target)
    }
}

pub(super) fn register(
    primitive: Arc<super::audio_wait::Primitive>,
    mapping: Arc<MmapMut>,
) -> std::io::Result<Arc<Target>> {
    REGISTRY
        .get_or_init(Registry::default)
        .register(primitive, mapping)
}

pub(super) fn flush() {
    if let Some(registry) = REGISTRY.get()
        && let Some(service) = registry.service.get()
        && WORK.swap(false, Ordering::AcqRel)
    {
        service.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flush_before_parking_is_latched() {
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let other = barrier.clone();
        let (sent, received) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            other.wait();
            std::thread::park();
            sent.send(()).unwrap();
        });
        worker.thread().unpark();
        barrier.wait();
        received.recv_timeout(Duration::from_secs(2)).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn registration_capacity_is_bounded() {
        let (service, _consumer) = Service::new();
        for _ in 0..CAPACITY {
            assert_eq!(service.reserve(), Ok(()));
        }
        assert_eq!(service.reserve(), Err(CAPACITY));
    }

    fn target() -> Arc<Target> {
        let transport = SandboxTransport::anonymous(0).unwrap();
        Arc::new(Target {
            pending: Pending(AtomicBool::new(false)),
            primitive: transport.wait_primitive.clone(),
            mapping: transport.mmap.clone(),
            service: None,
        })
    }

    #[test]
    fn notifications_coalesce_and_publication_after_scan_survives() {
        let target = target();
        let bell = SandboxTransport::mapping_atomic_u32(&target.mapping, DOORBELL_BASE);
        for _ in 0..64 {
            target.publish();
        }
        target.drain();
        assert_eq!(bell.load(Ordering::SeqCst), 1);
        target.drain();
        assert_eq!(bell.load(Ordering::SeqCst), 1);
        // Deterministically put a publication between clearing pending and
        // completing the shared publication (the drain's critical ordering).
        target.publish();
        assert!(target.pending.0.swap(false, Ordering::Acquire));
        target.publish();
        super::super::audio_wait::publish(
            &target.primitive,
            bell,
            SandboxTransport::mapping_atomic_u32(&target.mapping, super::super::WAITER_OFFSET),
        );
        target.drain();
        assert_eq!(bell.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn proxy_publication_covers_each_child_enrollment_boundary() {
        for boundary in 0..4 {
            let target = target();
            let bell = SandboxTransport::mapping_atomic_u32(&target.mapping, DOORBELL_BASE);
            let waiter =
                SandboxTransport::mapping_atomic_u32(&target.mapping, super::super::WAITER_OFFSET);
            let sequence = std::sync::atomic::AtomicU64::new(0);
            let publish = || {
                sequence.store(1, Ordering::Release);
                target.publish();
                target.drain();
            };
            if boundary == 0 {
                publish();
            }
            let expected = bell.load(Ordering::SeqCst);
            if boundary == 1 {
                publish();
            }
            waiter.store(1, Ordering::SeqCst);
            if boundary == 2 {
                publish();
            }
            let seen = sequence.load(Ordering::Acquire);
            if boundary == 3 {
                publish();
            }
            assert!(seen == 1 || bell.load(Ordering::SeqCst) != expected);
        }
    }

    #[test]
    fn host_publication_defers_shared_bell_and_waiter_work() {
        let mut transport = SandboxTransport::anonymous(0).unwrap();
        let target = target();
        // Use the same mapping for host and proxy, without starting a service.
        transport.mmap = target.mapping.clone();
        transport.wake_target = Some(target.clone());
        let bell = transport.atomic_u32(DOORBELL_BASE);
        let waiter = transport.atomic_u32(super::super::WAITER_OFFSET);
        waiter.store(1, Ordering::SeqCst);
        transport.input_sequence().store(1, Ordering::Release);
        assert!(transport.ring_audio_doorbell());
        assert_eq!(bell.load(Ordering::SeqCst), 0);
        assert_eq!(waiter.load(Ordering::SeqCst), 1);
        target.drain();
        assert_eq!(bell.load(Ordering::SeqCst), 1);
        assert_eq!(waiter.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn offline_publication_wakes_without_the_service() {
        let mut transport = SandboxTransport::anonymous(0).unwrap();
        let target = target();
        // No service runs here, so only the direct non-RT wake can ring.
        transport.mmap = target.mapping.clone();
        transport.wake_target = Some(target.clone());
        let bell = transport.atomic_u32(DOORBELL_BASE);
        let waiter = transport.atomic_u32(super::super::WAITER_OFFSET);
        waiter.store(1, Ordering::SeqCst);
        transport.input_sequence().store(1, Ordering::Release);
        assert!(transport.ring_audio_doorbell());
        assert_eq!(bell.load(Ordering::SeqCst), 0);
        transport.wake_audio_worker_now();
        assert_eq!(bell.load(Ordering::SeqCst), 1);
        assert_eq!(waiter.load(Ordering::SeqCst), 0);
        assert!(!target.pending.0.load(Ordering::SeqCst));
        // Nothing pending: a second direct wake must not ring again.
        transport.wake_audio_worker_now();
        assert_eq!(bell.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn concurrent_registration_and_unregistration_while_servicing() {
        let registry = Arc::new(Registry::default());
        let transport = SandboxTransport::anonymous(0).unwrap();
        std::thread::scope(|scope| {
            for _ in 0..4 {
                let registry = registry.clone();
                let transport = &transport;
                scope.spawn(move || {
                    for _ in 0..32 {
                        let target = registry
                            .register(transport.wait_primitive.clone(), transport.mmap.clone())
                            .unwrap();
                        target.publish();
                        std::thread::yield_now();
                        drop(target);
                    }
                });
            }
        });
        let service = Arc::downgrade(registry.service.get().unwrap());
        drop(registry);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while service.upgrade().is_some() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn service_starts_lazily_reuses_idle_thread_and_stops_without_join() {
        let registry = Arc::new(Registry::default());
        assert!(registry.service.get().is_none());
        let transport = SandboxTransport::anonymous(0).unwrap();
        let first = registry
            .register(transport.wait_primitive.clone(), transport.mmap.clone())
            .unwrap();
        let service = Arc::downgrade(registry.service.get().unwrap());
        drop(first);
        for _ in 0..3 {
            let target = registry
                .register(transport.wait_primitive.clone(), transport.mmap.clone())
                .unwrap();
            target.publish();
            assert!(Weak::ptr_eq(
                &service,
                &Arc::downgrade(registry.service.get().unwrap())
            ));
            drop(target);
        }
        drop(registry);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while service.upgrade().is_some() {
            assert!(
                std::time::Instant::now() < deadline,
                "service failed to stop"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
