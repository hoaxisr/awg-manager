package signature

import (
	"bytes"
	"testing"
)

// Initial захвата обязан лезть в один пакет (#1432: с ключом X25519MLKEM768
// он раздувался до ~1.5 КБ, превышал MTU, сервер молчал) и нести
// quic_transport_parameters с SCID из заголовка: без них сервер по RFC 9001
// §8.2 вместо рукопожатия закрывает соединение.
func TestCaptureInitial_FitsDatagramAndCarriesTransportParams(t *testing.T) {
	pkt, err := buildQUICInitialPacket(newCryptoSeededRand(), "ya.ru")
	if err != nil {
		t.Fatal(err)
	}
	if len(pkt) != 1200 {
		t.Fatalf("QUIC Initial = %d байт, want 1200", len(pkt))
	}
	_, scid, payload := decryptInitial(t, pkt)
	if !bytes.Contains(payload, append([]byte{0x0f, byte(len(scid))}, scid...)) {
		t.Fatalf("в ClientHello нет initial_source_connection_id = SCID заголовка %x", scid)
	}
}

// Ответ сервера кладётся в I2–I5, только пока сумма строк влезает в
// MaxSignatureChars: иначе туннель с захваченной сигнатурой не сохранится
// (SIGNATURE_TOO_LARGE). Первый не влезший пакет обрывает цепочку — слоты
// без дыр.
func TestFillPackets_KeepsWithinSignatureBudget(t *testing.T) {
	big, small := make([]byte, 1200), make([]byte, 100)
	cases := []struct {
		name    string
		packets [][]byte
		want    int // сколько слотов заполнено
	}{
		{"рукопожатие не влезает", [][]byte{big, big, big, big}, 1},
		{"мелкий ответ влезает", [][]byte{big, small, small}, 3},
		{"после переполнения не добираем", [][]byte{big, big, small}, 1},
	}
	for _, c := range cases {
		t.Run(c.name, func(t *testing.T) {
			var r CaptureResult
			fillPackets(&r, c.packets)
			p := GeneratedPackets{I1: r.Packets.I1, I2: r.Packets.I2, I3: r.Packets.I3, I4: r.Packets.I4, I5: r.Packets.I5}
			got := 0
			for _, s := range []string{p.I1, p.I2, p.I3, p.I4, p.I5} {
				if s != "" {
					got++
				}
			}
			if got != c.want || CheckSize(p) != nil {
				t.Fatalf("заполнено %d слотов (%d символов), want %d в пределах %d", got, TotalChars(p), c.want, MaxSignatureChars)
			}
		})
	}
}
