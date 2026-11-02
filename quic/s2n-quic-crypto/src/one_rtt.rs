// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

use s2n_quic_core::crypto;

header_key!(OneRttHeaderKey);
negotiated_crypto!(OneRttKey, OneRttHeaderKey);

impl crypto::OneRttKey for OneRttKey {
    #[inline]
    fn derive_next_key(&self) -> Self {
        Self(self.0.update())
    }

    #[cfg(not(feature = "fips"))]
    #[inline]
    fn offload_key(&self) -> Option<std::sync::Arc<dyn crypto::offload::OffloadKey>> {
        Some(std::sync::Arc::new(self.0.offload()))
    }
}

impl crypto::OneRttHeaderKey for OneRttHeaderKey {
    #[inline]
    fn offload_header_key(&self) -> Option<std::sync::Arc<dyn crypto::offload::OffloadHeaderKey>> {
        Some(std::sync::Arc::new(self.0.clone()))
    }
}

#[cfg(test)]
mod tests {
    use crate::{cipher_suite::TLS_CHACHA20_POLY1305_SHA256, hkdf};
    use hex_literal::hex;
    use s2n_codec::{encoder::scatter, EncoderBuffer};
    use s2n_quic_core::crypto::Key;

    //= https://www.rfc-editor.org/rfc/rfc9001#appendix-A.5
    //# In this example, TLS produces an application write secret from which
    //# a server uses HKDF-Expand-Label to produce four values: a key, an IV,
    //# a header protection key, and the secret that will be used after keys
    //# are updated (this last value is not used further in this example).
    //#
    //# secret
    //#     = 9ac312a7f877468ebe69422748ad00a1
    //#       5443f18203a07d6060f688f30f21632b
    //#
    //# key = HKDF-Expand-Label(secret, "quic key", "", 32)
    //#     = c6d98ff3441c3fe1b2182094f69caa2e
    //#       d4b716b65488960a7a984979fb23e1c8
    //#
    //# iv  = HKDF-Expand-Label(secret, "quic iv", "", 12)
    //#     = e0459b3474bdd0e44a41c144
    //#
    //# hp  = HKDF-Expand-Label(secret, "quic hp", "", 32)
    //#     = 25a282b9e82f06f21f488917a4fc8f1b
    //#       73573685608597d0efcb076b0ab7a7a4
    //#
    //# ku  = HKDF-Expand-Label(secret, "quic ku", "", 32)
    //#     = 1223504755036d556342ee9361d25342
    //#       1a826c9ecdf3c7148684b36b714881f9
    const SECRET: [u8; 32] =
        hex!("9ac312a7f877468ebe69422748ad00a15443f18203a07d6060f688f30f21632b");
    const KU_SECRET: [u8; 32] =
        hex!("1223504755036d556342ee9361d253421a826c9ecdf3c7148684b36b714881f9");

    // Prevent trivial success
    const INVALID_SECRET: [u8; 32] =
        hex!("0000000000000000000000000000000000000000000000000000000000000000");

    /// Return ChaCha20 ciphers because these are the ciphers given in the RFC. The other cipher
    /// implementations don't have RFC values we can test.
    /// This is not exhaustive, but it does show that we are using the KDF and label correctly.
    fn generate_ciphers(
        secret: &[u8],
        next_secret: &[u8],
    ) -> (TLS_CHACHA20_POLY1305_SHA256, TLS_CHACHA20_POLY1305_SHA256) {
        // Create a cipher based on the initial secret
        let key = hkdf::Prk::new_less_safe(hkdf::HKDF_SHA256, secret);
        let cipher = TLS_CHACHA20_POLY1305_SHA256::new(key);

        // Create the cipher after a Key Update has occurred
        let next_cipher = cipher.0.update();

        // Create a cipher based on the expected post-update secret
        let next_key = hkdf::Prk::new_less_safe(hkdf::HKDF_SHA256, next_secret);
        let expected_next_cipher = TLS_CHACHA20_POLY1305_SHA256::new(next_key);

        (next_cipher, expected_next_cipher.0)
    }

    #[test]
    fn test_key_update() {
        let tests = [
            (&SECRET, &KU_SECRET, true),
            (&INVALID_SECRET, &KU_SECRET, false),
        ];

        for (secret, ku_secret, should_match) in tests {
            let (mut next_cipher, mut expected_next_cipher) = generate_ciphers(secret, ku_secret);

            // Encrypt two empty blocks to verify the ciphers are the same
            let mut next_cipher_output = [0; 32];
            let mut expected_cipher_output = [0; 32];

            {
                let next_cipher_output = EncoderBuffer::new(&mut next_cipher_output);
                let mut next_cipher_output = scatter::Buffer::new(next_cipher_output);

                let expected_cipher_output = EncoderBuffer::new(&mut expected_cipher_output);
                let mut expected_cipher_output = scatter::Buffer::new(expected_cipher_output);

                next_cipher
                    .encrypt(0, &[], &mut next_cipher_output)
                    .unwrap();
                expected_next_cipher
                    .encrypt(0, &[], &mut expected_cipher_output)
                    .unwrap();
            }

            if should_match {
                assert_eq!(next_cipher_output, expected_cipher_output);
            } else {
                assert_ne!(next_cipher_output, expected_cipher_output);
            }
        }
    }
}

/// crypto-offload: the offload copies must produce and accept exactly the same bytes as the
/// normal keys, for every cipher suite and across key updates.
#[cfg(all(test, not(feature = "fips")))]
mod offload_tests {
    use super::*;
    use crate::{aws_lc_aead as aead, hkdf, SecretPair};
    use s2n_codec::{encoder::scatter, EncoderBuffer};
    use s2n_codec::Encoder as _;
    use s2n_quic_core::crypto::{HeaderKey, Key, OneRttHeaderKey as _, OneRttKey as _};

    const HEADER: &[u8] = &[0x41, 1, 2, 3, 4, 5, 6, 7, 8, 0x12, 0x34];
    const PAYLOAD_LEN: usize = 1200;
    const TAG_LEN: usize = 16;

    fn pairs(
        algorithm: &'static aead::Algorithm,
    ) -> (
        (OneRttKey, OneRttHeaderKey),
        (OneRttKey, OneRttHeaderKey),
    ) {
        let digest = if algorithm == &aead::AES_256_GCM {
            hkdf::HKDF_SHA384
        } else {
            hkdf::HKDF_SHA256
        };
        let secrets = SecretPair {
            server: hkdf::Prk::new_less_safe(digest, &[1u8; 48]),
            client: hkdf::Prk::new_less_safe(digest, &[2u8; 48]),
        };
        let client = OneRttKey::new_client(algorithm, secrets.clone()).unwrap();
        let server = OneRttKey::new_server(algorithm, secrets).unwrap();
        (client, server)
    }

    fn cleartext() -> Vec<u8> {
        (0..PAYLOAD_LEN).map(|i| i as u8).collect()
    }

    /// normal inline seal (what the endpoint does today)
    fn seal_inline(key: &mut OneRttKey, pn: u64) -> Vec<u8> {
        let mut buf = cleartext();
        buf.resize(PAYLOAD_LEN + TAG_LEN, 0);
        let mut encoder = EncoderBuffer::new(&mut buf);
        encoder.advance_position(PAYLOAD_LEN);
        let mut payload = scatter::Buffer::new(encoder);
        key.encrypt(pn, HEADER, &mut payload).unwrap();
        buf
    }

    fn seal_offload(key: &OneRttKey, pn: u64) -> Vec<u8> {
        let offload = key.offload_key().unwrap();
        let mut buf = cleartext();
        buf.resize(PAYLOAD_LEN + TAG_LEN, 0);
        offload.seal(pn, HEADER, &mut buf).unwrap();
        buf
    }

    fn check(algorithm: &'static aead::Algorithm) {
        let ((mut client, client_hk), (mut server, server_hk)) = pairs(algorithm);

        for generation in 0..3 {
            for pn in [0u64, 1, 1000, (1 << 40) + 7] {
                // offload seal == inline seal, and the peer's normal key accepts it
                let offload = seal_offload(&client, pn);
                assert_eq!(offload, seal_inline(&mut client, pn), "gen {generation} pn {pn}");
                let mut received = offload.clone();
                server.decrypt(pn, HEADER, &mut received).unwrap();
                assert_eq!(&received[..PAYLOAD_LEN], &cleartext()[..]);

                // offload open accepts what the peer's normal key sealed
                let mut sealed = seal_inline(&mut server, pn);
                client
                    .offload_key()
                    .unwrap()
                    .open(pn, HEADER, &mut sealed)
                    .unwrap();
                assert_eq!(&sealed[..PAYLOAD_LEN], &cleartext()[..]);

                // tampering is detected
                let mut tampered = seal_inline(&mut server, pn);
                tampered[10] ^= 1;
                assert!(client
                    .offload_key()
                    .unwrap()
                    .open(pn, HEADER, &mut tampered)
                    .is_err());
                // wrong packet number is detected
                let mut sealed = seal_inline(&mut server, pn);
                assert!(client
                    .offload_key()
                    .unwrap()
                    .open(pn + 1, HEADER, &mut sealed)
                    .is_err());
            }

            client = client.derive_next_key();
            server = server.derive_next_key();
        }

        // header protection: the shared header key gives the same masks
        let sample = [0x5au8; 16];
        let shared = client_hk.offload_header_key().unwrap();
        assert_eq!(
            shared.sealing_header_protection_mask(&sample),
            client_hk.sealing_header_protection_mask(&sample)
        );
        assert_eq!(
            shared.opening_header_protection_mask(&sample),
            client_hk.opening_header_protection_mask(&sample)
        );
        assert_eq!(
            shared.sealing_header_protection_mask(&sample),
            server_hk.opening_header_protection_mask(&sample)
        );
    }

    /// Step 2: a packet encoded with deferred sealing and then sealed by the TX stage
    /// (`seal_short_packet`) must equal the packet the inline encoder produces.
    fn check_deferred_packet(algorithm: &'static aead::Algorithm) {
        use s2n_quic_core::{
            crypto::offload::{seal_short_packet, PhaseKey, Registry},
            packet::{
                encoding::{DeferredSeal, PacketEncoder},
                number::PacketNumberSpace,
                short::{Short, SpinBit},
                KeyPhase,
            },
            varint::VarInt,
        };

        let ((key0, header_key), _) = pairs(algorithm);
        let key1 = key0.derive_next_key();
        let dcid = [7u8; 8];
        let payload: Vec<u8> = (0..1100u32).map(|i| (i * 7) as u8).collect();

        let registry: &'static Registry = Box::leak(Box::new(Registry::new()));
        let _handle = registry
            .register(
                header_key.offload_header_key().unwrap(),
                [
                    Some(PhaseKey {
                        generation: 0,
                        key: key0.offload_key().unwrap(),
                    }),
                    Some(PhaseKey {
                        generation: 1,
                        key: key1.offload_key().unwrap(),
                    }),
                ],
            )
            .unwrap();
        let mut reader = registry.reader();

        let mut keys = [key0, key1];

        // packet numbers far from the largest acked give 1..4 byte truncated packet numbers
        for (pn, largest_acked) in [(5u32, 0u32), (300, 10), (70_000, 100), (20_000_000, 1)] {
            for (phase, generation) in [(KeyPhase::Zero, 0u16), (KeyPhase::One, 1)] {
                let packet = || Short {
                    spin_bit: SpinBit::Zero,
                    key_phase: phase,
                    destination_connection_id: &dcid[..],
                    packet_number: PacketNumberSpace::ApplicationData
                        .new_packet_number(VarInt::from_u32(pn)),
                    payload: &payload[..],
                };
                let largest =
                    PacketNumberSpace::ApplicationData.new_packet_number(VarInt::from_u32(largest_acked));
                let key = &mut keys[phase as u8 as usize];

                let mut inline = vec![0u8; 1500];
                let inline_len = {
                    let (_, remaining) = packet()
                        .encode_packet(key, &header_key, largest, None, EncoderBuffer::new(&mut inline))
                        .unwrap();
                    1500 - remaining.capacity()
                };

                let mut deferred = vec![0u8; 1500];
                let deferred_len = {
                    let (_, remaining) = packet()
                        .encode_packet_with(
                            key,
                            &header_key,
                            largest,
                            None,
                            EncoderBuffer::new(&mut deferred),
                            Some(DeferredSeal { generation }),
                        )
                        .unwrap();
                    1500 - remaining.capacity()
                };

                assert_eq!(inline_len, deferred_len);
                // the deferred packet must not already look like the sealed one
                assert_ne!(inline[..inline_len], deferred[..deferred_len]);

                let snapshot = reader.snapshot().unwrap();
                seal_short_packet(snapshot, &mut deferred[..deferred_len]).unwrap();
                assert_eq!(
                    inline[..inline_len],
                    deferred[..deferred_len],
                    "pn {pn} largest_acked {largest_acked} phase {phase:?}"
                );
            }
        }

        // a packet built for a generation the registry doesn't hold is refused
        let mut deferred = vec![0u8; 1500];
        let len = {
            let (_, remaining) = Short {
                spin_bit: SpinBit::Zero,
                key_phase: KeyPhase::Zero,
                destination_connection_id: &dcid[..],
                packet_number: PacketNumberSpace::ApplicationData.new_packet_number(VarInt::from_u32(9)),
                payload: &payload[..],
            }
            .encode_packet_with(
                &mut keys[0],
                &header_key,
                PacketNumberSpace::ApplicationData.new_packet_number(VarInt::from_u32(0)),
                None,
                EncoderBuffer::new(&mut deferred),
                Some(DeferredSeal { generation: 2 }),
            )
            .unwrap();
            1500 - remaining.capacity()
        };
        assert!(seal_short_packet(reader.snapshot().unwrap(), &mut deferred[..len]).is_err());
    }

    #[test]
    fn deferred_packet_matches_inline_aes128() {
        check_deferred_packet(&aead::AES_128_GCM);
    }

    #[test]
    fn deferred_packet_matches_inline_aes256() {
        check_deferred_packet(&aead::AES_256_GCM);
    }

    #[test]
    fn deferred_packet_matches_inline_chacha20() {
        check_deferred_packet(&aead::CHACHA20_POLY1305);
    }

    #[test]
    fn offload_matches_inline_aes128() {
        check(&aead::AES_128_GCM);
    }

    #[test]
    fn offload_matches_inline_aes256() {
        check(&aead::AES_256_GCM);
    }

    #[test]
    fn offload_matches_inline_chacha20() {
        check(&aead::CHACHA20_POLY1305);
    }
}
