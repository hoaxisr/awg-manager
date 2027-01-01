//! Закрытый ключ и PSK из дампа.

use super::*;

const PRIVATE: [u8; 32] = [0x11; 32];
const PSK: [u8; 32] = [0x22; 32];

// Мутации: нули приняты за ключ; PSK не того пира; продолжение пира — новый пир или стирает PSK: красный.
#[test]
fn keys_private_and_preshared_from_the_dump() {
    for o in [LE, BE] {
        let first = genl(o, FAMILY, &[
            attr(o, WGDEVICE_A_PRIVATE_KEY, &PRIVATE),
            nested(o, WGDEVICE_A_PEERS, &[peer(o, 0, KEY_A, &[attr(o, WGPEER_A_PRESHARED_KEY, &[0; 32])]), peer(o, 1, KEY_B, &[attr(o, WGPEER_A_PRESHARED_KEY, &PSK)])]),
        ]);
        let all = parse_keys(&[first, device(o, &[peer(o, 0, KEY_B, &[])]), done(o)].concat(), o).ok().unwrap();
        assert!(all.private == Some(PRIVATE), "{o:?}");
        let peers: Vec<_> = all.peers.iter().map(|p| (p.public_key, p.preshared)).collect();
        assert!(peers == [(KEY_A, None), (KEY_B, Some(PSK))], "{o:?}");

        let blank = genl(o, FAMILY, &[attr(o, WGDEVICE_A_PRIVATE_KEY, &[0; 32])]);
        assert!(parse_keys(&[blank.clone(), done(o)].concat(), o).ok().unwrap().private.is_none(), "{o:?}");
        // Дамп оборван: ключи могли быть дальше.
        assert!(parse_keys(&blank, o).is_err());
    }
}
