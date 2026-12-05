// Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
// SPDX-License-Identifier: Apache-2.0

// Use keys backed by FIPs-approved cryptography if the `fips` flag is set.
macro_rules! key {
    ($name:ident, $ring_cipher:path, $key_size:expr, $tag_len:expr) => {
        pub mod $name {
            use super::super::$name::{KEY_LEN, NONCE_LEN, TAG_LEN};
            use crate::aws_lc_aead::{self as aead};
            use s2n_quic_core::crypto::scatter;
            use zeroize::Zeroize;

            pub struct Key {
                #[cfg(feature = "fips")]
                key: crate::aead::fips::FipsKey,
                #[cfg(not(feature = "fips"))]
                key: aead::LessSafeKey,
            }

            impl Key {
                pub fn new(secret: &[u8; KEY_LEN]) -> Self {
                    cfg_if::cfg_if! {
                        if #[cfg(feature = "fips")] {
                            let key = crate::aead::fips::FipsKey::new(&$ring_cipher, secret)
                                .expect("key successfully created");
                        } else {
                            let unbound_key =
                                aead::UnboundKey::new(&$ring_cipher, secret).expect("key size verified");
                            let key = aead::LessSafeKey::new(unbound_key);
                        }
                    }

                    Self { key }
                }
            }

            key_impl!($name, $ring_cipher, $key_size, $tag_len);
        }
    };
}

macro_rules! key_no_fips_support {
    ($name:ident, $ring_cipher:path, $key_size:expr, $tag_len:expr) => {
        pub mod $name {
            use super::super::$name::{KEY_LEN, NONCE_LEN, TAG_LEN};
            use crate::aws_lc_aead::{self as aead};
            use s2n_quic_core::crypto::scatter;
            use zeroize::Zeroize;

            pub struct Key {
                key: aead::LessSafeKey,
            }

            impl Key {
                pub fn new(secret: &[u8; KEY_LEN]) -> Self {
                    let unbound_key =
                        aead::UnboundKey::new(&$ring_cipher, secret).expect("key size verified");
                    let key = aead::LessSafeKey::new(unbound_key);
                    Self { key }
                }
            }

            key_impl!($name, $ring_cipher, $key_size, $tag_len);
        }
    };
}

macro_rules! key_impl {
    ($name:ident, $ring_cipher:path, $key_size:expr, $tag_len:expr) => {
        impl Key {
            #[inline]
            #[allow(dead_code)] // this is to maintain compatibility between implementations
            pub fn update(&self, secret: &[u8; KEY_LEN]) -> Self {
                // no state to persist
                Self::new(secret)
            }

            /// crypto-offload: seals `in_out` in place and returns the tag. Takes `&self`, so
            /// one key can be shared by several threads.
            #[inline]
            #[cfg(not(feature = "fips"))]
            pub fn seal_shared(
                &self,
                nonce: &[u8; NONCE_LEN],
                aad: &[u8],
                in_out: &mut [u8],
            ) -> crate::aead::Result<[u8; TAG_LEN]> {
                let nonce = aead::Nonce::assume_unique_for_key(*nonce);
                let tag = self
                    .key
                    .seal_in_place_separate_tag(nonce, aead::Aad::from(aad), in_out)
                    .map_err(|_| s2n_quic_core::crypto::packet_protection::Error::INTERNAL_ERROR)?;
                let mut out = [0u8; TAG_LEN];
                out.copy_from_slice(tag.as_ref());
                Ok(out)
            }
        }

        impl Zeroize for Key {
            fn zeroize(&mut self) {
                // ring doesn't provide a way to zeroize keys currently
                // https://github.com/briansmith/ring/issues/15
            }
        }

        impl crate::aead::Aead for Key {
            type Nonce = [u8; NONCE_LEN];
            type Tag = [u8; TAG_LEN];

            #[inline]
            fn encrypt(
                &mut self,
                nonce: &[u8; NONCE_LEN],
                aad: &[u8],
                payload: &mut scatter::Buffer,
            ) -> crate::aead::Result {
                self.key.encrypt(nonce, aad, payload)
            }

            #[inline]
            fn decrypt(
                &self,
                nonce: &[u8; NONCE_LEN],
                aad: &[u8],
                input: &mut [u8],
                tag: &[u8; TAG_LEN],
            ) -> crate::aead::Result {
                self.key.decrypt(nonce, aad, input, tag)
            }
        }
    };
}

key!(aes128_gcm, aead::AES_128_GCM, 128 / 8, 16);
key!(aes256_gcm, aead::AES_256_GCM, 256 / 8, 16);
// FipsKey is backed by TlsRecordSealingKey/TlsRecordOpeningKey which doesn't
// support CHACHA20_POLY1305.
//
// https://docs.rs/aws-lc-rs/latest/aws_lc_rs/aead/struct.TlsRecordSealingKey.html
// https://docs.rs/aws-lc-rs/latest/aws_lc_rs/aead/struct.TlsRecordOpeningKey.html
key_no_fips_support!(chacha20_poly1305, aead::CHACHA20_POLY1305, 256 / 8, 16);
