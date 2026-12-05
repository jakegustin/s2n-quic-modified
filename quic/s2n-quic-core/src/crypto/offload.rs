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

/// Per-packet information the protocol thread leaves for the TX crypto stage.
///
/// It is written into the packet's (not yet computed) authentication tag, so it travels with
/// the packet through the ring and needs no side storage. Sealing overwrites it with the
/// real tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxMeta {
    /// Full packet number, used for the nonce
    pub packet_number: u64,
    /// Key generation the packet was built for (checked against the registry)
    pub generation: u16,
    /// Length of the header up to, but not including, the packet number
    pub header_len: u8,
}

impl TxMeta {
    /// Bytes used inside the tag area
    pub const LEN: usize = 11;

    #[inline]
    pub fn encode(&self, tag_area: &mut [u8]) {
        tag_area[..8].copy_from_slice(&self.packet_number.to_be_bytes());
        tag_area[8..10].copy_from_slice(&self.generation.to_be_bytes());
        tag_area[10] = self.header_len;
        tag_area[Self::LEN..].fill(0);
    }

    #[inline]
    pub fn decode(tag_area: &[u8]) -> Self {
        let mut pn = [0u8; 8];
        pn.copy_from_slice(&tag_area[..8]);
        Self {
            packet_number: u64::from_be_bytes(pn),
            generation: u16::from_be_bytes([tag_area[8], tag_area[9]]),
            header_len: tag_area[10],
        }
    }
}

#[cfg(feature = "std")]
pub use registry::*;

#[cfg(feature = "std")]
mod registry {
    use super::*;
    use crate::{
        packet::{
            number::{PacketNumber, PacketNumberSpace},
            KeyPhase,
        },
        varint::VarInt,
    };
    use s2n_codec::DecoderBuffer;
    use std::sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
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
        /// Destination connection ID the peer currently uses for this connection (RX side)
        rx_cid: Option<Arc<[u8]>>,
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
        /// Set by the platform's TX socket task when it is able to seal deferred packets.
        /// The endpoint only defers sealing while this is set, so a platform without offload
        /// support can never put a cleartext packet on the wire.
        tx_ready: AtomicBool,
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
                tx_ready: AtomicBool::new(false),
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
                rx_cid: None,
            }));
            self.version.fetch_add(1, Ordering::Release);

            Some(Handle {
                registry: self,
                owner,
            })
        }

        /// Called by a TX socket task that seals deferred packets (see [`seal_short_packet`])
        pub fn set_tx_ready(&self, ready: bool) {
            self.tx_ready.store(ready, Ordering::Release);
        }

        /// Returns `true` if a TX socket task will seal deferred packets
        #[inline]
        pub fn is_tx_ready(&self) -> bool {
            self.tx_ready.load(Ordering::Acquire)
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
                    rx_cid: current.rx_cid.clone(),
                })
            });
        }

        /// Sets the destination connection ID that the RX stage matches packets against
        pub fn set_rx_cid(&self, cid: &[u8]) {
            let cid: Arc<[u8]> = cid.into();
            self.registry.update(self.owner, |current| {
                Some(Snapshot {
                    owner: current.owner,
                    header_key: current.header_key.clone(),
                    keys: current.keys.clone(),
                    rx_cid: Some(cid),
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

        /// Like [`Self::snapshot`], but returns a handle that can be sent to another thread
        #[inline]
        pub fn snapshot_arc(&mut self) -> Option<Arc<Snapshot>> {
            self.snapshot();
            self.snapshot.clone()
        }
    }

    /// Why a deferred packet could not be sealed
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum SealError {
        /// No connection is registered (e.g. it closed while packets were queued)
        NoKeys,
        /// The key for the packet's phase is missing or has another generation
        KeyMismatch,
        /// The packet is too short or its metadata is inconsistent
        Malformed,
        /// The AEAD failed
        Crypto,
    }

    const SHORT_HEADER_MASK: u8 = 0x1f;
    const KEY_PHASE_BIT: u8 = 0x04;
    const PN_LEN_MASK: u8 = 0x03;
    const PN_SAMPLE_OFFSET: usize = 4;

    /// Seals and header-protects one deferred short-header packet in place.
    ///
    /// `packet` is exactly one datagram (one GSO segment) holding one cleartext short packet whose
    /// last `tag_len` bytes carry a [`TxMeta`]. The result is byte-for-byte what the inline path
    /// (`crypto::encrypt` + `crypto::protect`) produces.
    ///
    /// On error the packet is left unchanged; the caller must not send it as is (see [`poison`]).
    pub fn seal_short_packet(snapshot: &Snapshot, packet: &mut [u8]) -> Result<(), SealError> {
        let first = *packet.first().ok_or(SealError::Malformed)?;
        let phase = if first & KEY_PHASE_BIT == 0 {
            KeyPhase::Zero
        } else {
            KeyPhase::One
        };
        let phase_key = snapshot.key(phase).ok_or(SealError::KeyMismatch)?;
        let tag_len = phase_key.key.tag_len();

        let len = packet.len();
        let meta_offset = len.checked_sub(tag_len).ok_or(SealError::Malformed)?;
        if tag_len < TxMeta::LEN {
            return Err(SealError::Malformed);
        }
        let meta = TxMeta::decode(&packet[meta_offset..]);

        if meta.generation != phase_key.generation {
            return Err(SealError::KeyMismatch);
        }

        let header_len = meta.header_len as usize;
        let pn_len = (first & PN_LEN_MASK) as usize + 1;
        let header_with_pn_len = header_len + pn_len;
        let sample_len = snapshot.header_key.sealing_sample_len();
        let sample_offset = header_len + PN_SAMPLE_OFFSET;

        if header_with_pn_len > meta_offset || sample_offset + sample_len > len {
            return Err(SealError::Malformed);
        }

        // AEAD seal; the tag replaces the metadata
        {
            let (header, payload) = packet.split_at_mut(header_with_pn_len);
            phase_key
                .key
                .seal(meta.packet_number, header, payload)
                .map_err(|_| SealError::Crypto)?;
        }

        // header protection (RFC 9001 section 5.4.1)
        let mask = snapshot
            .header_key
            .sealing_header_protection_mask(&packet[sample_offset..sample_offset + sample_len]);
        packet[0] ^= mask[0] & SHORT_HEADER_MASK;
        for (byte, mask) in packet[header_len..header_with_pn_len]
            .iter_mut()
            .zip(&mask[1..])
        {
            *byte ^= mask;
        }

        Ok(())
    }

    /// Why the RX stage left a packet for the inline path
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum OpenError {
        /// No connection registered, or its connection ID is not known yet
        NoKeys,
        /// Not a short-header packet
        NotShort,
        /// The destination connection ID doesn't match the registered one
        OtherConnection,
        /// Too short to hold a header, sample and tag
        Malformed,
        /// No key for the packet's key phase
        KeyMismatch,
        /// The AEAD rejected the packet (bad packet, or a wrong packet number expansion).
        /// The payload may have been modified.
        Crypto,
    }

    /// Per-thread state of the RX stage
    #[derive(Clone, Copy, Debug, Default)]
    pub struct RxState {
        /// Largest packet number this stage has authenticated (reference for expansion)
        largest_packet_number: Option<PacketNumber>,
    }

    impl RxState {
        /// Merges the state of a worker that opened packets of the same connection
        #[inline]
        pub fn merge(&mut self, other: &Self) {
            if let Some(other) = other.largest_packet_number {
                if self.largest_packet_number.is_none_or(|largest| other > largest) {
                    self.largest_packet_number = Some(other);
                }
            }
        }
    }

    /// Removes header protection from and opens one short-header packet in place.
    ///
    /// `packet` is one datagram (one GRO segment). On success the header is unprotected, the
    /// payload is cleartext, and the first 8 bytes of the freed tag space hold the
    /// authenticated full packet number (big endian). The caller must then tell the endpoint
    /// out of band (never through packet bytes) that the packet was opened.
    ///
    /// On any error before the AEAD step the packet is unchanged. On [`OpenError::Crypto`]
    /// the header protection is re-applied, but the payload may have been modified.
    pub fn open_short_packet(
        snapshot: &Snapshot,
        state: &mut RxState,
        packet: &mut [u8],
    ) -> Result<(), OpenError> {
        let cid = snapshot.rx_cid.as_deref().ok_or(OpenError::NoKeys)?;
        let protected_first = *packet.first().ok_or(OpenError::Malformed)?;

        // long header bit clear, fixed bit set
        if protected_first & 0xc0 != 0x40 {
            return Err(OpenError::NotShort);
        }

        let header_len = 1 + cid.len();
        if packet.get(1..header_len) != Some(cid) {
            return Err(OpenError::OtherConnection);
        }

        let sample_len = snapshot.header_key.opening_sample_len();
        let sample_offset = header_len + PN_SAMPLE_OFFSET;
        if packet.len() < sample_offset + sample_len {
            return Err(OpenError::Malformed);
        }

        let mask = snapshot
            .header_key
            .opening_header_protection_mask(&packet[sample_offset..sample_offset + sample_len]);

        let first = protected_first ^ (mask[0] & SHORT_HEADER_MASK);
        let pn_len = (first & PN_LEN_MASK) as usize + 1;
        let header_with_pn_len = header_len + pn_len;

        let phase = if first & KEY_PHASE_BIT == 0 {
            KeyPhase::Zero
        } else {
            KeyPhase::One
        };
        let key = &snapshot.key(phase).ok_or(OpenError::KeyMismatch)?.key;
        let tag_len = key.tag_len();
        if packet.len() < header_with_pn_len + tag_len || tag_len < 8 {
            return Err(OpenError::Malformed);
        }

        // remove header protection in place (the AEAD's associated data is the clear header)
        packet[0] = first;
        for (byte, mask) in packet[header_len..header_with_pn_len]
            .iter_mut()
            .zip(&mask[1..])
        {
            *byte ^= mask;
        }

        // expand the truncated packet number (RFC 9000 appendix A.3)
        let space = PacketNumberSpace::ApplicationData;
        let packet_number = {
            let pn_len = space.new_packet_number_len(first);
            let (truncated, _) = pn_len
                .decode_truncated_packet_number(DecoderBuffer::new(
                    &packet[header_len..header_with_pn_len],
                ))
                .map_err(|_| OpenError::Malformed)?;
            let largest = state
                .largest_packet_number
                .unwrap_or_else(|| space.new_packet_number(VarInt::from_u8(0)));
            truncated.expand(largest)
        };

        let result = {
            let (header, payload) = packet.split_at_mut(header_with_pn_len);
            key.open(packet_number.as_crypto_nonce(), header, payload)
        };

        if result.is_err() {
            // put the header protection back so the inline path sees the original header
            packet[0] = protected_first;
            for (byte, mask) in packet[header_len..header_with_pn_len]
                .iter_mut()
                .zip(&mask[1..])
            {
                *byte ^= mask;
            }
            return Err(OpenError::Crypto);
        }

        let tag_offset = packet.len() - tag_len;
        packet[tag_offset..tag_offset + 8]
            .copy_from_slice(&packet_number.as_crypto_nonce().to_be_bytes());

        if state
            .largest_packet_number
            .is_none_or(|largest| packet_number > largest)
        {
            state.largest_packet_number = Some(packet_number);
        }

        Ok(())
    }

    /// Overwrites a packet that could not be sealed, so its cleartext never reaches the wire.
    ///
    /// An all-zero datagram has the "fixed bit" cleared and is discarded by any QUIC receiver; the
    /// loss is then repaired by normal retransmission.
    #[inline]
    pub fn poison(packet: &mut [u8]) {
        packet.fill(0);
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
