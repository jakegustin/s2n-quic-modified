// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

//! Experimental offload of 1-RTT packet protection to other threads (crypto-offload branch).
//!
//! The protocol thread owns the connection's [`KeySet`](crate::crypto::application::KeySet) as
//! usual. For offload, it additionally *registers* thread-safe copies of the 1-RTT keys here. The
//! IO/crypto threads read them through a [`Reader`] and seal/open short-header packets in place.
//!
//! Prototype limits:
//! * one registered connection per process (the first one to register wins; others keep using
//!   the normal inline path)
//! * only non-FIPS s2n-quic-crypto keys support offload (other providers return `None`)
//!
//! Nothing in this module is used unless [`is_enabled`] returns `true`
//! (`S2N_QUIC_CRYPTO_OFFLOAD=1`).

use crate::crypto::{packet_protection, HeaderKey};

/// A thread-safe copy of a 1-RTT packet protection key pair (sealer and opener)
///
/// Unlike [`crate::crypto::Key`], sealing takes `&self` so that several workers can share one key.
pub trait OffloadKey: Send + Sync {
    /// Seals a packet in place.
    ///
    /// `payload` holds the cleartext followed by [`Self::tag_len`] reserved bytes, which receive
    /// the authentication tag. `header` is the unprotected header including the packet number.
    fn seal(
        &self,
        packet_number: u64,
        header: &[u8],
        payload: &mut [u8],
    ) -> Result<(), packet_protection::Error>;

    /// Opens a packet in place.
    ///
    /// `payload` holds the ciphertext followed by the tag. On success, the first
    /// `payload.len() - tag_len()` bytes hold the cleartext.
    fn open(
        &self,
        packet_number: u64,
        header: &[u8],
        payload: &mut [u8],
    ) -> Result<(), packet_protection::Error>;

    fn tag_len(&self) -> usize;
}

/// A header protection key that can be shared between threads
pub trait OffloadHeaderKey: HeaderKey + Sync {}

impl<T: HeaderKey + Sync> OffloadHeaderKey for T {}

#[cfg(feature = "std")]
pub use registry::*;

#[cfg(feature = "std")]
mod registry {
    use super::*;
    use crate::packet::KeyPhase;
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, OnceLock,
    };

    /// Name of the environment variable that enables offload
    pub const ENV_VAR: &str = "S2N_QUIC_CRYPTO_OFFLOAD";

    /// Returns `true` if `S2N_QUIC_CRYPTO_OFFLOAD=1`. Read once per process.
    pub fn is_enabled() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        *ENABLED.get_or_init(|| std::env::var(ENV_VAR).is_ok_and(|v| v == "1"))
    }

    /// The key installed for one key phase
    #[derive(Clone)]
    pub struct PhaseKey {
        /// Key-update generation, as counted by the `KeySet` (0 for the initial 1-RTT key).
        ///
        /// Lets the crypto stage check that a slot still holds the generation a packet was
        /// built for.
        pub generation: u16,
        pub key: Arc<dyn OffloadKey>,
    }

    /// An immutable view of the registered keys. Replaced as a whole on every change.
    pub struct Snapshot {
        owner: u64,
        pub header_key: Arc<dyn OffloadHeaderKey>,
        keys: [Option<PhaseKey>; 2],
    }

    impl Snapshot {
        #[inline]
        pub fn key(&self, phase: KeyPhase) -> Option<&PhaseKey> {
            self.keys[phase as u8 as usize].as_ref()
        }
    }

    /// Process-wide slot for one connection's offload keys
    pub struct Registry {
        /// Incremented after every change, so readers can skip the lock when nothing changed
        version: AtomicU64,
        next_owner: AtomicU64,
        slot: Mutex<Option<Arc<Snapshot>>>,
    }

    impl Default for Registry {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Registry {
        pub const fn new() -> Self {
            Self {
                version: AtomicU64::new(0),
                next_owner: AtomicU64::new(1),
                slot: Mutex::new(None),
            }
        }

        /// The registry used by the endpoint and the socket tasks
        pub fn global() -> &'static Self {
            static GLOBAL: Registry = Registry::new();
            &GLOBAL
        }

        /// Registers a connection's keys.
        ///
        /// Returns `None` if another connection is already registered. Dropping the returned
        /// [`Handle`] removes the keys again.
        pub fn register(
            &'static self,
            header_key: Arc<dyn OffloadHeaderKey>,
            keys: [Option<PhaseKey>; 2],
        ) -> Option<Handle> {
            let mut slot = self.lock();
            if slot.is_some() {
                return None;
            }

            let owner = self.next_owner.fetch_add(1, Ordering::Relaxed);
            *slot = Some(Arc::new(Snapshot {
                owner,
                header_key,
                keys,
            }));
            self.version.fetch_add(1, Ordering::Release);

            Some(Handle {
                registry: self,
                owner,
            })
        }

        /// Creates a reader for a crypto/IO thread
        pub fn reader(&'static self) -> Reader {
            Reader {
                registry: self,
                version: 0,
                snapshot: None,
            }
        }

        #[inline]
        fn lock(&self) -> std::sync::MutexGuard<'_, Option<Arc<Snapshot>>> {
            // a panic while holding the lock can't leave the slot half-updated, since the
            // snapshot is replaced as a whole
            self.slot.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// Replaces the snapshot if it still belongs to `owner`
        fn update(&self, owner: u64, f: impl FnOnce(&Snapshot) -> Option<Snapshot>) {
            let mut slot = self.lock();
            let Some(current) = slot.as_ref() else {
                return;
            };
            if current.owner != owner {
                return;
            }
            *slot = f(current).map(Arc::new);
            self.version.fetch_add(1, Ordering::Release);
        }
    }

    /// Owned by the registered connection. Dropping it removes the keys.
    pub struct Handle {
        registry: &'static Registry,
        owner: u64,
    }

    impl Handle {
        /// Installs (or replaces) the key for `phase`, e.g. after a key update
        pub fn set_key(&self, phase: KeyPhase, key: PhaseKey) {
            self.registry.update(self.owner, |current| {
                let mut keys = current.keys.clone();
                keys[phase as u8 as usize] = Some(key);
                Some(Snapshot {
                    owner: current.owner,
                    header_key: current.header_key.clone(),
                    keys,
                })
            });
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            self.registry.update(self.owner, |_| None);
        }
    }

    impl core::fmt::Debug for Handle {
        fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
            f.debug_struct("offload::Handle")
                .field("owner", &self.owner)
                .finish()
        }
    }

    /// Per-thread cached view of the registry
    pub struct Reader {
        registry: &'static Registry,
        version: u64,
        snapshot: Option<Arc<Snapshot>>,
    }

    impl Reader {
        /// Returns the current keys, if a connection is registered.
        ///
        /// Costs one atomic load when nothing changed since the last call. Call it once per
        /// batch of packets, not per packet.
        #[inline]
        pub fn snapshot(&mut self) -> Option<&Snapshot> {
            let version = self.registry.version.load(Ordering::Acquire);
            if version != self.version {
                self.snapshot = self.registry.lock().clone();
                self.version = version;
            }
            self.snapshot.as_deref()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::crypto::HeaderProtectionMask;

        struct TestKey(u8);

        impl OffloadKey for TestKey {
            fn seal(
                &self,
                _packet_number: u64,
                _header: &[u8],
                payload: &mut [u8],
            ) -> Result<(), packet_protection::Error> {
                payload.fill(self.0);
                Ok(())
            }

            fn open(
                &self,
                _packet_number: u64,
                _header: &[u8],
                _payload: &mut [u8],
            ) -> Result<(), packet_protection::Error> {
                Ok(())
            }

            fn tag_len(&self) -> usize {
                16
            }
        }

        struct TestHeaderKey;

        impl HeaderKey for TestHeaderKey {
            fn opening_header_protection_mask(&self, _: &[u8]) -> HeaderProtectionMask {
                [0; 5]
            }
            fn opening_sample_len(&self) -> usize {
                16
            }
            fn sealing_header_protection_mask(&self, _: &[u8]) -> HeaderProtectionMask {
                [0; 5]
            }
            fn sealing_sample_len(&self) -> usize {
                16
            }
        }

        fn registry() -> &'static Registry {
            Box::leak(Box::new(Registry::new()))
        }

        fn phase_key(generation: u16, marker: u8) -> PhaseKey {
            PhaseKey {
                generation,
                key: Arc::new(TestKey(marker)),
            }
        }

        fn marker(snapshot: &Snapshot, phase: KeyPhase) -> Option<(u16, u8)> {
            let key = snapshot.key(phase)?;
            let mut buf = [0u8; 1];
            key.key.seal(0, &[], &mut buf).unwrap();
            Some((key.generation, buf[0]))
        }

        #[test]
        fn register_update_drop() {
            let registry = registry();
            let mut reader = registry.reader();
            assert!(reader.snapshot().is_none());

            let handle = registry
                .register(Arc::new(TestHeaderKey), [Some(phase_key(0, 10)), None])
                .unwrap();

            let snapshot = reader.snapshot().unwrap();
            assert_eq!(marker(snapshot, KeyPhase::Zero), Some((0, 10)));
            assert_eq!(marker(snapshot, KeyPhase::One), None);

            handle.set_key(KeyPhase::One, phase_key(1, 11));
            let snapshot = reader.snapshot().unwrap();
            assert_eq!(marker(snapshot, KeyPhase::Zero), Some((0, 10)));
            assert_eq!(marker(snapshot, KeyPhase::One), Some((1, 11)));

            // a key update replaces the old phase-0 key
            handle.set_key(KeyPhase::Zero, phase_key(2, 12));
            let snapshot = reader.snapshot().unwrap();
            assert_eq!(marker(snapshot, KeyPhase::Zero), Some((2, 12)));

            drop(handle);
            assert!(reader.snapshot().is_none());
        }

        #[test]
        fn single_connection() {
            let registry = registry();
            let first = registry
                .register(Arc::new(TestHeaderKey), [Some(phase_key(0, 1)), None])
                .unwrap();

            // a second connection can't take the slot while the first is registered
            assert!(registry
                .register(Arc::new(TestHeaderKey), [Some(phase_key(0, 2)), None])
                .is_none());

            // once the first is gone, the slot is free again
            drop(first);
            let second = registry
                .register(Arc::new(TestHeaderKey), [Some(phase_key(0, 3)), None])
                .unwrap();

            let mut reader = registry.reader();
            assert_eq!(
                marker(reader.snapshot().unwrap(), KeyPhase::Zero),
                Some((0, 3))
            );
            drop(second);
        }

        #[test]
        fn stale_handle_does_not_touch_new_owner() {
            let registry = registry();
            let first = registry
                .register(Arc::new(TestHeaderKey), [Some(phase_key(0, 1)), None])
                .unwrap();
            // simulate a handle whose registration was replaced
            let stale = Handle {
                registry,
                owner: first.owner + 100,
            };
            stale.set_key(KeyPhase::Zero, phase_key(5, 5));
            drop(stale);

            let mut reader = registry.reader();
            assert_eq!(
                marker(reader.snapshot().unwrap(), KeyPhase::Zero),
                Some((0, 1))
            );
            drop(first);
        }

        #[test]
        fn readers_on_other_threads() {
            let registry = registry();
            let handle = registry
                .register(Arc::new(TestHeaderKey), [Some(phase_key(0, 7)), None])
                .unwrap();

            let threads: Vec<_> = (0..2)
                .map(|_| {
                    std::thread::spawn(move || {
                        let mut reader = registry.reader();
                        marker(reader.snapshot().unwrap(), KeyPhase::Zero)
                    })
                })
                .collect();

            for t in threads {
                assert_eq!(t.join().unwrap(), Some((0, 7)));
            }
            drop(handle);
        }
    }
}
