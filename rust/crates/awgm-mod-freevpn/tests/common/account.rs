//! Аккаунт WARP для тестов — и интеграционных, и `src/api/tests.rs`.

use awgm_mod_freevpn::warp::{TokenOrigin, WARP_PEER_PUBLIC_KEY, WarpAccount, keypair_from_secret_bytes};

pub fn sample_acct(id: &str, token: &str, seed: [u8; 32]) -> WarpAccount {
    let (priv_k, pub_k) = keypair_from_secret_bytes(seed);
    WarpAccount {
        id: id.to_owned(),
        token: token.to_owned(),
        private_key: priv_k,
        public_key: pub_k,
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        address_v6: String::new(),
        client_id: "AQID".to_owned(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: String::new(),
        created_at_unix: 100,
        token_origin: TokenOrigin::Official,
    }
}
